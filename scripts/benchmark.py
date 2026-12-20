#!/usr/bin/env python3
"""Measure CLI downloads on loopback. Write one JSON record per run and median."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import threading
import time
import urllib.request


def digest(stream):
    h = hashlib.sha256()
    for chunk in iter(lambda: stream.read(1024 * 1024), b""):
        h.update(chunk)
    return h.hexdigest()


def measure(args, url, work, env):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(url, timeout=60) as source:
        expected = digest(source)
    if args.rate:
        url += f"&rate={args.rate}M"
    clients = []
    for name in ("baseline", "ydm"):
        binary = getattr(args, name)
        if binary:
            for n in args.connections:
                clients.append((name, n, [binary.resolve(), "download", url, "--proxy", "none",
                                          "-q", "-n", str(n), "-o", "result.bin"]))
    if not args.only_ydm:
        if shutil.which("curl"):
            clients.append(("curl", 1, ["curl", "-q", "-fsS", "--http1.1", "--noproxy", "*",
                                        "-o", "result.bin", url]))
        if shutil.which("aria2c"):
            for n in args.connections:
                if n <= 16:
                    clients.append(("aria2c", n, ["aria2c", "--no-conf", "--quiet=true",
                                                  "--file-allocation=none", "-k1M", f"-x{n}",
                                                  f"-s{n}", "-o", "result.bin", url]))
    samples = {}
    out = work / "result.bin"
    for trial in range(args.runs + args.warmups):
        # Reverse the complete order between trials to reduce ordering bias.
        for name, n, cmd in (clients if trial % 2 == 0 else reversed(clients)):
            # A timed wait polls on some Python versions, adding up to 50 ms
            # to short transfers. Use a blocking wait and a separate watchdog.
            started = time.perf_counter()
            with subprocess.Popen(cmd, env=env, cwd=work, stdout=subprocess.DEVNULL) as child:
                watchdog = threading.Timer(max(120, args.size * 3), child.kill)
                watchdog.start()
                try:
                    code = child.wait()
                    elapsed = time.perf_counter() - started
                finally:
                    watchdog.cancel()
                    watchdog.join()
                if code:
                    raise subprocess.CalledProcessError(code, cmd)
            with out.open("rb") as stream:
                if out.stat().st_size != args.size * 1024**2 or digest(stream) != expected:
                    raise RuntimeError(f"Incorrect bytes from {name} with {n} connections")
            out.unlink()
            if trial < args.warmups:
                continue
            samples.setdefault((name, n), []).append(elapsed)
            print(json.dumps(dict(tool=name, connections=n, run=trial - args.warmups + 1,
                                  size_mib=args.size, rate_mib_s=args.rate, elapsed=elapsed,
                                  mib_s=args.size / elapsed, sha256=expected)), flush=True)
    for (name, n), values in samples.items():
        median = statistics.median(values)
        print(json.dumps(dict(tool=name, connections=n, runs=len(values), size_mib=args.size,
                              rate_mib_s=args.rate, median_seconds=round(median, 4),
                              median_mib_s=round(args.size / median, 2),
                              min_mib_s=round(args.size / max(values), 2),
                              max_mib_s=round(args.size / min(values), 2), sha256=expected)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    root = Path(__file__).resolve().parents[1] / "target/release"
    ext = ".exe" if os.name == "nt" else ""
    parser.add_argument("--ydm", type=Path, default=root / ("ydm" + ext))
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--server", type=Path, default=root / ("testserver" + ext))
    parser.add_argument("--size", type=int, default=128, help="MiB")
    parser.add_argument("--rate", type=int, default=0, help="MiB/s per connection, 0 for unlimited")
    parser.add_argument("--connections", type=int, nargs="+", default=[1, 8, 16])
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--warmups", type=int, default=0)
    parser.add_argument("--only-ydm", action="store_true")
    args = parser.parse_args()
    if (args.runs < 1 or args.warmups < 0 or args.size < 1 or args.rate < 0
            or any(n < 1 or n > 32 for n in args.connections)):
        parser.error("invalid size, rate, connections or run count")
    with tempfile.TemporaryDirectory(prefix="ydm-bench-") as directory:
        work = Path(directory)
        env = {k: v for k, v in os.environ.items()
               if not k.lower().endswith("_proxy") and not k.startswith("YDM_")}
        env.update(HOME=directory, YDM_DATA_DIR=directory, NO_PROXY="*", no_proxy="*")
        server = subprocess.Popen([args.server.resolve(), "--port", "0"], env=env, cwd=work,
                                  stdout=subprocess.PIPE, text=True)
        try:
            base = next(line for line in server.stdout if "listening on http" in line).split()[-1]
            if not base.startswith("http://127.0.0.1:"):
                raise RuntimeError("expected a loopback server")
            measure(args, f"{base}/file?size={args.size}M&seed=3", work, env)
        finally:
            server.terminate()
            server.wait(timeout=10)


if __name__ == "__main__":
    main()
