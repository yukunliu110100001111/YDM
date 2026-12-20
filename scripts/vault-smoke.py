"""Native credential integration. Use only a temporary Linux session or Windows CI."""
from contextlib import closing
from tempfile import TemporaryDirectory
import hashlib, os, sqlite3, subprocess, sys
from pathlib import Path
from urllib.request import build_opener, ProxyHandler


def check(root, bin_dir):
    os.environ["YDM_DATA_DIR"] = str(root / "YDM")
    os.environ.pop("YDM_DB", None)
    os.environ.pop("YDM_PASSWORD", None)
    extension = ".exe" if os.name == "nt" else ""
    server = subprocess.Popen([bin_dir / ("testserver" + extension), "--port", "0"], stdout=subprocess.PIPE, text=True)
    def task(*args, env=None, ok=True):
        p = subprocess.run([bin_dir / ("ydm" + extension), "task", *args], env=env, cwd=root,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
        assert (p.returncode == 0) == ok, (p.returncode, p.stderr)
        return p

    try:
        base = next(line for line in server.stdout if "listening on http" in line).split()[-1]
        assert base.startswith("http://127.0.0.1:")
        url = base + "/file?size=2M&seed=21"
        expected = hashlib.sha256(build_opener(ProxyHandler({})).open(url, timeout=10).read()).digest()
        marker = "ydm-private-test-"
        task("add", url + "&auth=basic", "--user", "ydm", "--name", "private.bin",
             "-H", "Cookie: demo=" + marker + "x" * 5000, env=dict(os.environ, YDM_PASSWORD="secret"))
        db = root / "YDM" / "ydm.db"
        with closing(sqlite3.connect(db)) as conn:
            key, headers, auth = conn.execute("select credential_ref,headers,auth from tasks where id=1").fetchone()
            assert key.startswith("task-v2-") and headers == "[]" and "secret" not in auth
        for p in db.parent.glob("ydm.db*"):
            assert marker.encode() not in p.read_bytes()
        task("run", "--proxy", "none")
        assert hashlib.sha256((root / "private.bin").read_bytes()).digest() == expected
        task("remove", "1")
        assert (root / "private.bin").is_file()
        offline = os.environ.copy()
        if sys.platform == "linux":
            offline = dict(os.environ, DBUS_SESSION_BUS_ADDRESS="unix:path=" + str(root / "absent"))
            failed = task("add", url, "-H", "Cookie: test=" + marker, env=offline, ok=False)
            assert b"credential_store_unavailable" in failed.stderr and marker.encode() not in failed.stderr
        task("add", url, "--name", "public.bin", env=offline)
        task("run", "--proxy", "none", env=offline)
        assert hashlib.sha256((root / "public.bin").read_bytes()).digest() == expected
        print("PASS system store, CLI restart, Basic auth, large cookie, public task and SHA-256")
    finally:
        server.terminate()
        server.wait(timeout=5)


if __name__ == "__main__":
    if os.name == "nt":
        if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
            sys.exit("Windows credential smoke requires a disposable hosted CI runner")
    elif sys.platform != "linux" or os.environ.get("YDM_DISPOSABLE_BUS") != "1":
        sys.exit("Use scripts/secret-service-smoke.sh on Linux")
    with TemporaryDirectory(prefix="ydm-credentials-") as work:
        check(Path(work), Path(sys.argv[1]).resolve())
