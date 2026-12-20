"""Exercise the actual CLI and local HTTP test server in a disposable profile."""

import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request
from contextlib import closing


SIZE = 2 << 20
WINDOWS = os.name == "nt"


def check(bin_dir, root):
    suffix = ".exe" if WINDOWS else ""
    cli = bin_dir / ("ydm" + suffix)
    server = bin_dir / ("testserver" + suffix)
    db = root / "task.db"
    env = os.environ.copy()
    for key in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "YDM_DATA_DIR",
                "XDG_DATA_HOME", "XDG_CONFIG_HOME", "TEMP", "TMP", "TMPDIR"]:
        env[key] = str(root)
    env.update(YDM_DB=str(db), NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")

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
                    count, stamp = progress()
                except (FileNotFoundError, PermissionError, sqlite3.OperationalError):
                    count, stamp = 0, None
                if count and 0 < count < SIZE:
                    assert stamp and (not WINDOWS or stamp.startswith("win1:")), stamp
                    print(f"saved {count} bytes with file identity {stamp}", flush=True)
                    return
                time.sleep(0.05)
            raise RuntimeError("no partial checkpoint")
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=10)
            proc.stderr.close()

    with subprocess.Popen([server, "--port", "0"], env=env, cwd=root,
                          stdout=subprocess.PIPE, text=True) as host:
        try:
            line = next(line for line in host.stdout if "listening on http" in line)
            base = line.split()[-1]
            assert base.startswith("http://127.0.0.1:")
            url = f"{base}/file?size={SIZE}&seed=218"
            direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            with direct.open(url, timeout=10) as response:
                expected = hashlib.sha256(response.read()).hexdigest()
            url += "&rate=512K"
            args = ["download", url, "-o", "direct.bin", "-n", "1",
                    "--checksum", "sha256:" + expected]
            sidecar = root / "direct.bin.ydm"
            part = root / "direct.bin.part"

            def progress():
                state = json.loads(sidecar.read_bytes())
                return (sum(s["pos"] - s["start"] for s in state["segments"]),
                        state.get("file_stamp"))

            crash_after_save(args, progress)
            saved = sidecar.read_bytes()
            before = part.read_bytes()
            if WINDOWS:
                legacy = json.loads(saved)
                legacy.pop("file_stamp")
                sidecar.write_text(json.dumps(legacy), encoding="utf-8")
                for flags in [[], ["--restart"]]:
                    run(*args, *flags, success=False)
                    assert part.read_bytes() == before and not (root / "direct.bin").exists()
                sidecar.write_bytes(saved)
            alias = root / "hardlink"
            os.link(part, alias)
            for flags in [[], ["--restart"]]:
                run(*args, *flags, success=False)
                assert alias.read_bytes() == before and sidecar.read_bytes() == saved
            alias.unlink()
            assert b"resumed from" in run(*args)
            assert hashlib.sha256((root / "direct.bin").read_bytes()).hexdigest() == expected
            assert not part.exists() and not sidecar.exists()
            print("PASS direct restart protection, resume and SHA-256")

            def task_progress():
                with closing(sqlite3.connect(db, timeout=1)) as conn:
                    return conn.execute(
                        "SELECT downloaded, file_stamp FROM tasks WHERE id=1"
                    ).fetchone()

            run("task", "add", url, "-d", root, "-o", "task.bin", "-n", "1",
                "--checksum", "sha256:" + expected)
            crash_after_save(["task", "run"], task_progress)
            part = root / "task.bin.part"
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
                    run("task", "run", success=False)
                    assert part.read_bytes() == checkpoint and not output.exists()
                    run("task", "resume", "1")
                with closing(sqlite3.connect(db)) as conn:
                    conn.execute("UPDATE tasks SET file_stamp=? WHERE id=1", (stamp,))
                    conn.commit()
                print("PASS unknown legacy Windows state left untouched")
            info = part.stat()
            part.rename(original)
            replacement = b"Z" * SIZE
            part.write_bytes(replacement)
            os.utime(part, ns=(info.st_atime_ns, info.st_mtime_ns))
            run("task", "run", success=False)
            assert part.read_bytes() == replacement and not output.exists()
            part.unlink()
            original.rename(part)
            run("task", "resume", "1")
            run("task", "run")
            assert hashlib.sha256(output.read_bytes()).hexdigest() == expected
            assert not part.exists()
            os.link(output, alias)
            run("task", "remove", "1", "--delete-file", success=False)
            assert output.exists() and alias.exists()
            alias.unlink()
            run("task", "remove", "1", "--delete-file")
            assert not output.exists()
            print("PASS SQLite crash recovery, replacement refusal, SHA-256 and safe deletion")
        finally:
            host.terminate()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ydm-identity-") as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory))
