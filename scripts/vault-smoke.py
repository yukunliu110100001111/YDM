"""Verify CLI credential persistence with an isolated, loopback-only fixture."""

import base64
from contextlib import closing, contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import re
import runpy
import secrets
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import threading
from urllib.request import build_opener, ProxyHandler


# Both standalone acceptance scripts work with python -I, without a checkout.
common = runpy.run_path(str(Path(__file__).with_name("cli-file-identity.py")))


@contextmanager
def protected_file(body, authorization, cookie):
    """Require both secrets, without putting either in the URL or server logs."""
    accepted = threading.Event()
    path = "/private-" + secrets.token_hex(16)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path != path:
                self.send_error(404)
                return
            if self.headers.get("Authorization") != authorization:
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="temporary"')
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            if self.headers.get("Cookie") != cookie:
                self.send_error(403)
                return
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if self.command == "GET":
                try:
                    self.wfile.write(body)
                    accepted.set()
                except ConnectionError:
                    # The range probe closes its stream after reading headers.
                    pass

        do_HEAD = do_GET

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}{path}", accepted
        finally:
            server.shutdown()
            thread.join(timeout=5)


class WindowsEntries:
    """Only address the exact random key from our new task and its YDM parts.

    keyring's Windows backend uses <account>.YDM for generic credentials.
    Never enumerate the vault, parse credential blobs or print their contents.
    """
    def __init__(self, key):
        import ctypes
        from ctypes import wintypes

        if not re.fullmatch(r"task-v2-[0-9a-f]{32}", key):
            raise ValueError("Invalid test credential reference")
        self.names = [key + ".YDM"] + [f"{key}-{i}.YDM" for i in range(256)]
        self.api = ctypes.WinDLL("advapi32", use_last_error=True)
        self.api.CredReadW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD,
                                        ctypes.POINTER(ctypes.c_void_p)]
        self.api.CredDeleteW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD]
        self.api.CredFree.argtypes = [ctypes.c_void_p]
        self.api.CredFree.restype = None

    def present(self, name):
        import ctypes
        result = ctypes.c_void_p()
        if self.api.CredReadW(name, 1, 0, ctypes.byref(result)):  # CRED_TYPE_GENERIC
            self.api.CredFree(result)
            return True
        error = ctypes.get_last_error()
        if error != 1168:  # ERROR_NOT_FOUND
            raise ctypes.WinError(error)
        return False

    def verify(self):
        found = [i for i, name in enumerate(self.names) if self.present(name)]
        if len(found) < 3 or found != list(range(len(found))):
            raise RuntimeError("Missing or incomplete Windows credential parts")
        print("PASS Windows Credential Manager manifest and", len(found) - 1, "parts")

    def verify_removed(self):
        # The CLI must do this itself. On failure clean only this exact test
        # key, report the failure even if fallback cleanup succeeded.
        remaining = [name for name in self.names if self.present(name)]
        if remaining:
            for name in remaining:
                self.api.CredDeleteW(name, 1, 0)
            if any(self.present(name) for name in remaining):
                raise RuntimeError("Temporary Windows credential cleanup failed")
            raise RuntimeError("CLI left test credentials; fallback cleanup removed them")
        print("PASS Windows credential manifest and all parts removed")


def private_row(db, url):
    if not db.exists():
        return None
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        return conn.execute(
            "SELECT credential_ref, headers, auth FROM tasks "
            "WHERE id=1 AND url=? AND file_name='private.bin'", (url,)
        ).fetchone()


@contextmanager
def temporary_task(task, db, url, add, windows):
    # Recover the exact test reference even when add exits abnormally after
    # committing. A different URL, file, task id or key cannot select a row.
    row = None
    entries = None
    try:
        try:
            add()
        finally:
            row = private_row(db, url)
            if row and windows:
                entries = WindowsEntries(row[0])
        if not row or not re.fullmatch(r"task-v2-[0-9a-f]{32}", row[0] or ""):
            raise RuntimeError("No disposable task reference")
        if entries:
            entries.verify()
        yield row
    finally:
        if row:
            try:
                task("remove", "1")
                assert private_row(db, url) is None
            finally:
                if entries:
                    entries.verify_removed()


def check(root, args):
    env = common["profile"](root)
    db = Path(env["YDM_DB"])
    password = secrets.token_hex(24)
    marker = secrets.token_hex(24)
    cookie = "demo=" + marker + "x" * 5000
    basic = base64.b64encode(("ydm:" + password).encode()).decode("ascii")
    markers = [value.encode() for value in (marker, password, basic)]

    def clean(blob):
        if any(value in blob for value in markers):
            raise RuntimeError("A test secret was found in the database or CLI output")

    def task(*args_, extra=None, ok=True):
        try:
            result = subprocess.run([args.ydm, "task", *args_], env={**env, **(extra or {})},
                                    cwd=root, capture_output=True, timeout=30)
        except subprocess.TimeoutExpired:
            raise RuntimeError("CLI task timed out") from None
        clean(result.stdout)
        clean(result.stderr)
        if (result.returncode == 0) != ok:
            reason = " (credential store unavailable)" if b"credential_store_unavailable" in result.stderr else ""
            raise RuntimeError(f"task {args_[0]} returned {result.returncode}{reason}")
        return result

    with common["local_server"](args.server, env, root) as base:
        url = base + "/file?size=2M&seed=21"
        with build_opener(ProxyHandler({})).open(url, timeout=10) as response:
            body = response.read()
        assert len(body) == 2 << 20
        expected = hashlib.sha256(body).hexdigest()
        with protected_file(body, "Basic " + basic, cookie) as (private_url, accepted):
            def add():
                task("add", private_url, "--user", "ydm", "--name", "private.bin",
                     "-H", "Cookie: " + cookie, "--checksum", "sha256:" + expected,
                     extra={"YDM_PASSWORD": password})

            with temporary_task(task, db, private_url, add, os.name == "nt") as row:
                assert row[1] == "[]" and password not in row[2]
                for path in db.parent.glob(db.name + "*"):
                    clean(path.read_bytes())
                print("PASS no test secrets in SQLite and associated files")
                task("run", "--proxy", "none")
                assert accepted.is_set()
                assert hashlib.sha256((root / "private.bin").read_bytes()).hexdigest() == expected
                print("PASS CLI restart, Basic, full large cookie, SHA-256", expected)
            assert (root / "private.bin").is_file()
        offline = {}
        if sys.platform == "linux":
            offline["DBUS_SESSION_BUS_ADDRESS"] = "unix:path=" + str(root / "absent")
            failed = task("add", url, "-H", "Cookie: demo=" + marker, extra=offline, ok=False)
            assert b"credential_store_unavailable" in failed.stderr
            print("PASS unavailable Secret Service fails closed")
        task("add", url, "--name", "public.bin", extra=offline)
        task("run", "--proxy", "none", extra=offline)
        assert hashlib.sha256((root / "public.bin").read_bytes()).hexdigest() == expected
        print("PASS public task, SHA-256", expected)


if __name__ == "__main__":
    options = common["binaries"](vault=True)
    if os.name == "nt":
        if not options.windows_local and os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
            sys.exit("Pass --windows-local to create and remove disposable Windows test credentials")
    elif sys.platform != "linux" or os.environ.get("YDM_DISPOSABLE_BUS") != "1":
        sys.exit("Use scripts/secret-service-smoke.sh on Linux")
    with TemporaryDirectory(prefix="ydm-credentials-") as work:
        check(Path(work).resolve(), options)
    print("PASS temporary credential profile removed")
