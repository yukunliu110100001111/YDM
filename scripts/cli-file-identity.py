"""Exercise the actual CLI and local HTTP test server in a disposable profile."""

import argparse
from contextlib import closing, contextmanager
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import sqlite3
import subprocess
import tempfile
import threading
import time
import urllib.request


SIZE = 2 << 20
WINDOWS = os.name == "nt"


def binaries(vault=False):
    if not __debug__:
        raise RuntimeError("Run without -O to enable verification")
    parser = argparse.ArgumentParser()
    parser.add_argument("bin_dir", nargs="?", type=Path)
    parser.add_argument("--ydm", type=Path)
    parser.add_argument("--server", type=Path)
    if vault:
        parser.add_argument("--windows-local", action="store_true",
                            help="Create and remove disposable Windows test credentials")
    args = parser.parse_args()
    if args.bin_dir and not (args.ydm or args.server):
        suffix = ".exe" if WINDOWS else ""
        args.ydm = args.bin_dir / ("ydm" + suffix)
        args.server = args.bin_dir / ("testserver" + suffix)
    elif args.bin_dir or not (args.ydm and args.server):
        parser.error("Pass either BIN_DIR or both --ydm and --server")
    for path in (args.ydm, args.server):
        if not path.is_file() or (WINDOWS and path.suffix.lower() != ".exe"):
            parser.error("Expected executable file: " + str(path))
    args.ydm = args.ydm.resolve(strict=True)
    args.server = args.server.resolve(strict=True)
    return args


def profile(root):
    env = {k: v for k, v in os.environ.items()
           if not k.upper().startswith("YDM_") and not k.upper().endswith("_PROXY")}
    for key in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "YDM_DATA_DIR",
                "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "TEMP", "TMP", "TMPDIR"]:
        env[key] = str(root)
    env.update(YDM_DB=str(root / "task.db"), NO_PROXY="127.0.0.1", no_proxy="127.0.0.1",
               RUST_LOG="warn")
    return env


@contextmanager
def local_server(server, env, root):
    # Drain output even for verbose builds and never block forever on startup.
    ready = queue.Queue()
    with subprocess.Popen([server, "--host", "127.0.0.1", "--port", "0"],
                          env=env, cwd=root, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as host:
        def monitor():
            for line in host.stdout:
                match = re.fullmatch(rb"testserver listening on (http://127\.0\.0\.1:\d+)", line.strip())
                if match:
                    ready.put(match[1].decode("ascii"))
            ready.put(None)

        thread = threading.Thread(target=monitor, daemon=True)
        try:
            thread.start()
            base = ready.get(timeout=15)
            if not base:
                raise RuntimeError("No loopback address from testserver")
            yield base
        finally:
            if host.poll() is None:
                host.terminate()
            try:
                host.wait(timeout=5)
            except subprocess.TimeoutExpired:
                host.kill()
            thread.join(timeout=5)


def ntfs_serial(root):
    import ctypes
    from ctypes import wintypes

    api = ctypes.WinDLL("kernel32", use_last_error=True)
    volume = ctypes.create_unicode_buffer(32768)
    name = ctypes.create_unicode_buffer(64)
    serial = wintypes.DWORD()
    if not api.GetVolumePathNameW(str(root), volume, len(volume)):
        raise ctypes.WinError(ctypes.get_last_error())
    if not api.GetVolumeInformationW(volume.value, None, 0, ctypes.byref(serial),
                                     None, None, name, len(name)):
        raise ctypes.WinError(ctypes.get_last_error())
    if name.value != "NTFS" or api.GetDriveTypeW(volume.value) not in (2, 3):
        raise RuntimeError("Select a local NTFS volume for temporary files")
    print("PASS temporary directory resides on a local NTFS volume", flush=True)
    return serial.value


def check(args, root):
    cli = args.ydm
    db = root / "task.db"
    env = profile(root)
    serial = ntfs_serial(root) if WINDOWS else None

    def verify_stamp(stamp, file):
        assert stamp
        if WINDOWS:
            stat = file.stat()
            assert stat.st_nlink == 1 and stat.st_ino and stat.st_size == SIZE
            assert stamp == f"win1:{serial:08x}:{stat.st_ino:016x}:{SIZE}:0"
            print("PASS volume serial, file index and unique link match the checkpoint")

    def run(*args, success=True):
        result = subprocess.run([cli, *args], env=env, cwd=root,
                                capture_output=True, timeout=30)
        if (result.returncode == 0) != success:
            raise RuntimeError(f"{args} returned {result.returncode}: "
                               f"{result.stdout!r} {result.stderr!r}")
        return result.stderr

    def crash_after_save(args, progress):
        proc = subprocess.Popen([cli, *args], env=env, cwd=root,
                                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    raise RuntimeError(f"exited before checkpoint: {proc.stderr.read()!r}")
                try:
                    count, stamp = progress() or (0, None)
                except (FileNotFoundError, PermissionError, sqlite3.OperationalError):
                    count, stamp = 0, None
                if count and 0 < count < SIZE:
                    print(f"Saved {count} bytes with file identity", flush=True)
                    return stamp
                time.sleep(0.05)
            raise RuntimeError("no partial checkpoint")
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=10)
            proc.stderr.close()

    with local_server(args.server, env, root) as base:
        url = f"{base}/file?size={SIZE}&seed=218"
        direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with direct.open(url, timeout=10) as response:
            expected = hashlib.sha256(response.read()).hexdigest()
        url += "&rate=512K"
        direct_args = ["download", url, "-o", "direct.bin", "-n", "1",
                "--proxy", "none", "--checksum", "sha256:" + expected]
        sidecar = root / "direct.bin.ydm"
        part = root / "direct.bin.part"

        def progress():
            state = json.loads(sidecar.read_bytes())
            return (sum(s["pos"] - s["start"] for s in state["segments"]),
                    state.get("file_stamp"))

        stamp = crash_after_save(direct_args, progress)
        verify_stamp(stamp, part)
        saved = sidecar.read_bytes()
        before = part.read_bytes()
        if WINDOWS:
            legacy = json.loads(saved)
            legacy.pop("file_stamp")
            sidecar.write_text(json.dumps(legacy), encoding="utf-8")
            for flags in [[], ["--restart"]]:
                run(*direct_args, *flags, success=False)
                assert part.read_bytes() == before and not (root / "direct.bin").exists()
            sidecar.write_bytes(saved)
        alias = root / "hardlink"
        os.link(part, alias)
        for flags in [[], ["--restart"]]:
            run(*direct_args, *flags, success=False)
            assert alias.read_bytes() == before and sidecar.read_bytes() == saved
        alias.unlink()
        assert b"resumed from" in run(*direct_args)
        assert hashlib.sha256((root / "direct.bin").read_bytes()).hexdigest() == expected
        assert not part.exists() and not sidecar.exists()
        print("PASS direct hardlink and restart protection, resume, SHA-256", expected)

        def task_progress():
            with closing(sqlite3.connect(db, timeout=1)) as conn:
                return conn.execute(
                    "SELECT downloaded, file_stamp FROM tasks WHERE id=1"
                ).fetchone()

        run("task", "add", url, "-d", root, "-o", "task.bin", "-n", "1",
            "--checksum", "sha256:" + expected)
        run_args = ["task", "run", "--proxy", "none"]
        stamp = crash_after_save(run_args, task_progress)
        part = root / "task.bin.part"
        verify_stamp(stamp, part)
        output = root / "task.bin"
        original = root / "original"
        if WINDOWS:
            # Old Windows databases may have no proof of ownership or
            # a creation timestamp. Neither may authorize a resumed write.
            checkpoint = part.read_bytes()
            _, stamp = task_progress()
            for legacy in [None, "SystemTime { intervals: 1 }:2097152:0"]:
                with closing(sqlite3.connect(db)) as conn:
                    conn.execute("UPDATE tasks SET file_stamp=? WHERE id=1", (legacy,))
                    conn.commit()
                run(*run_args, success=False)
                assert part.read_bytes() == checkpoint and not output.exists()
                run("task", "resume", "1")
            with closing(sqlite3.connect(db)) as conn:
                conn.execute("UPDATE tasks SET file_stamp=? WHERE id=1", (stamp,))
                conn.commit()
            print("PASS unknown legacy Windows state left untouched")
        info = part.stat()
        part.rename(original)
        if WINDOWS:
            try:
                os.symlink(original, part)
            except OSError as error:
                if error.winerror != 1314:
                    raise
                print("SKIP file symlink: Windows symlink privilege unavailable")
            else:
                run(*run_args, success=False)
                assert part.is_symlink() and original.read_bytes() == checkpoint
                assert not output.exists()
                part.unlink()
                run("task", "resume", "1")
                print("PASS NTFS file reparse point rejected")
        replacement = b"Z" * SIZE
        part.write_bytes(replacement)
        os.utime(part, ns=(info.st_atime_ns, info.st_mtime_ns))
        assert not part.samefile(original) and part.stat().st_size == info.st_size
        assert part.stat().st_mtime_ns == info.st_mtime_ns
        run(*run_args, success=False)
        assert part.read_bytes() == replacement and not output.exists()
        part.unlink()
        original.rename(part)
        run("task", "resume", "1")
        run(*run_args)
        assert hashlib.sha256(output.read_bytes()).hexdigest() == expected
        assert not part.exists()
        os.link(output, alias)
        run("task", "remove", "1", "--delete-file", success=False)
        assert output.exists() and alias.exists()
        alias.unlink()
        run("task", "remove", "1", "--delete-file")
        assert not output.exists()
        print("PASS SQLite recovery, same-size replacement refusal, safe deletion, SHA-256", expected)


if __name__ == "__main__":
    options = binaries()
    with tempfile.TemporaryDirectory(prefix="ydm-identity-") as directory:
        check(options, Path(directory).resolve())
    print("PASS NTFS test profile removed" if WINDOWS else "PASS test profile removed")
