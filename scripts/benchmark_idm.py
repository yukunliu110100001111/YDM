#!/usr/bin/env python3
"""Compare YDM CLI and installed IDM on Windows under a disposable test account.

Use a public static HTTPS file with a known length and SHA-256. IDM must already
be licensed/configured and closed. IDM can keep history in that account. The
script never changes its settings, starts its queue or forcibly terminates IDM.
"""
import argparse
import ctypes
import datetime
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import platform
import re
import shutil
import socket
import statistics
import struct
import subprocess
import tempfile
import time
from urllib.parse import urlsplit


MIB = 1024**2
POLL_SECONDS = 0.02


class Failure(Exception):
    """Reportable error containing no credentials, local paths or server response."""


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ydm", required=True, type=Path, help="release ydm.exe")
    parser.add_argument("--idm", required=True, type=Path, help="installed IDMan.exe")
    parser.add_argument("--url", required=True, help="public HTTPS direct link without query")
    parser.add_argument("--size", required=True, type=int, help="exact size in bytes")
    parser.add_argument("--sha256", required=True, type=str.lower)
    parser.add_argument("--connections", type=int, default=8, help="YDM connections only")
    parser.add_argument("--runs", type=int, default=2, help="number of pairs, alternating order")
    parser.add_argument("--timeout", type=int, default=120, help="seconds per transfer")
    parser.add_argument("--budget-mib", type=int, default=256,
                        help="max planned payload across both tools, excludes overhead and retries")
    parser.add_argument("--output", required=True, type=Path, help="new JSON report")
    parser.add_argument("--dedicated-test-account", action="store_true", required=True,
                        help="confirm a disposable Windows profile where IDM may retain history")
    args = parser.parse_args(argv)
    if not re.fullmatch(r"https://[A-Za-z0-9.-]+\.[A-Za-z]{2,}/[^?#\\\s\x00-\x1f]+", args.url):
        parser.error("use a direct public HTTPS file without credentials, query or fragment")
    if not re.fullmatch("[0-9a-f]{64}", args.sha256):
        parser.error("expected a SHA-256 digest in hexadecimal")
    if not (1 <= args.runs <= 10 and 1 <= args.connections <= 32
            and 1 <= args.timeout <= 1800 and args.size > 0):
        parser.error("invalid run count, connections, timeout or size")
    if 2 * args.runs * args.size > args.budget_mib * MIB:
        parser.error("planned downloads exceed --budget-mib")
    args.ydm = args.ydm.resolve()
    args.idm = args.idm.resolve()
    if args.idm.name.lower() != "idman.exe" or args.ydm.suffix.lower() != ".exe":
        parser.error("expected IDMan.exe and a Windows YDM binary")
    return args


def check_source(url):
    addresses = socket.getaddrinfo(urlsplit(url).hostname, 443, type=socket.SOCK_STREAM)
    if not addresses or any(not ipaddress.ip_address(row[4][0]).is_global for row in addresses):
        raise Failure("source must resolve to public addresses")


def idm_running():
    tasklist = Path(os.environ["SystemRoot"], "System32", "tasklist.exe")
    result = subprocess.run([tasklist, "/FI", "IMAGENAME eq IDMan.exe", "/FO", "CSV", "/NH"],
                            capture_output=True, timeout=15, check=True)
    if not result.stdout.strip() or result.stderr.strip():
        raise Failure("could not establish whether IDM is running")
    return b"idman.exe" in result.stdout.replace(b"\0", b"").lower()


def count_established(raw, ipv6, pid):
    # MIB_TCP[6]ROW_OWNER_PID. Read only dwState and dwOwningPid, no endpoints.
    row = struct.Struct("<48xII" if ipv6 else "<I16xI")
    length, = struct.unpack_from("<I", raw)
    return sum(row.unpack_from(raw, 4 + row.size * i) == (5, pid) for i in range(length))


def connections(pid):
    # GetExtendedTcpTable(TCP_TABLE_OWNER_PID_ALL), both IP families.
    total = 0
    for family in (socket.AF_INET, socket.AF_INET6):
        size = ctypes.c_uint32(65536)
        for _ in range(3):
            buf = ctypes.create_string_buffer(size.value)
            status = ctypes.windll.iphlpapi.GetExtendedTcpTable(
                buf, ctypes.byref(size), False, family, 5, 0)
            if status == 0:
                total += count_established(buf, family == socket.AF_INET6, pid)
                break
            if status != 122:  # ERROR_INSUFFICIENT_BUFFER updates size for the retry.
                raise Failure(f"TCP sampling failed with status {status}")
        else:
            raise Failure("TCP table changed too quickly")
    return total


def closed_for_writing(path):
    # Share reads only. A writer with an open handle prevents this open from succeeding.
    kernel = ctypes.windll.kernel32
    create = kernel.CreateFileW
    create.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p,
                       ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p]
    create.restype = ctypes.c_void_p
    handle = create(str(path), 0x80000000, 1, None, 3, 0, None)  # GENERIC_READ, OPEN_EXISTING
    if handle == ctypes.c_void_p(-1).value:
        return False
    kernel.CloseHandle(ctypes.c_void_p(handle))
    return True


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(MIB), b""):
            h.update(chunk)
    return h.hexdigest()


def measure(args, sample):
    idm = sample["tool"] == "idm"
    if idm_running():
        raise Failure("IDM already running, close it on the test account before benchmarking")
    work = Path(tempfile.mkdtemp(prefix="ydm-idm-")).resolve()
    out = work / "result.bin"
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("YDM_")}
    env["YDM_DATA_DIR"] = str(work)
    if idm:
        # /q exits after success only for a first instance. Never use /s or /h.
        # https://support.internetdownloadmanager.com/support/command_line.html
        cmd = [args.idm, "/d", args.url, "/p", work, "/f", out.name, "/n", "/q"]
    else:
        cmd = [args.ydm, "download", args.url, "-q", "-n", str(args.connections), "-o", out]
    sample.update(utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                  peak_established_tcp=0, tcp_samples=0)
    child = None
    idle = False
    try:
        started = time.perf_counter()
        child = subprocess.Popen(cmd, cwd=work, env=env, stdin=subprocess.DEVNULL,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        while time.perf_counter() - started < args.timeout:
            peak = max(sample["peak_established_tcp"], connections(child.pid))
            sample.update(peak_established_tcp=peak, tcp_samples=sample["tcp_samples"] + 1)
            code = child.poll()
            if code:
                raise Failure(f"client exited with status {code}")
            # A launcher can exit before the file appears. Preallocation alone is
            # not completion either. Confirm publication and lack of an open writer.
            if out.is_file():
                sample["bytes"] = out.stat().st_size
            if sample.get("bytes") == args.size and closed_for_writing(out):
                sample["seconds"] = time.perf_counter() - started
                break
            time.sleep(POLL_SECONDS)
        else:
            raise Failure("timeout waiting for the complete file")
        modified = out.stat().st_mtime_ns
        # Exclude shutdown, socket/process checks and hashing from both timings.
        try:
            code = child.wait(timeout=15)
        except subprocess.TimeoutExpired as error:
            raise Failure("client did not exit after publishing the file") from error
        if code:
            raise Failure(f"client exited with status {code}")
        if idm_running():
            raise Failure("IDM still running, stopped without terminating it")
        idle = True
        sample.update(bytes=out.stat().st_size, sha256=digest(out))
        if (sample["bytes"] != args.size or out.stat().st_mtime_ns != modified
                or sample["sha256"] != args.sha256):
            raise Failure("file changed or failed length/SHA-256 verification")
        if not sample["peak_established_tcp"]:
            raise Failure("no established TCP socket observed for this PID, cannot rank")
        sample["mib_s"] = args.size / MIB / sample["seconds"]
    finally:
        if child is not None and not idm and child.poll() is None:
            child.kill()
            child.wait()
        if not idm or idle or child is None:
            shutil.rmtree(work)
        else:
            # IDM can keep writing after a launcher exits. Do not remove its data.
            sample["retained_temp_directory"] = work.name


def run(args):
    with args.output.open("x", encoding="utf-8") as output:
        samples = []
        report = dict(utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                      platform=platform.platform(), url=args.url, expected_bytes=args.size,
                      expected_sha256=args.sha256, runs=args.runs, ydm_connections=args.connections,
                      idm_connections="existing settings", planned_bytes=2 * args.runs * args.size,
                      timing="launch to complete file with no open writer, excluding SHA-256",
                      tcp="peak established sockets for launched PID, not segment count",
                      poll_seconds=POLL_SECONDS, samples=samples)
        try:
            if idm_running():
                raise Failure("IDM already running, close it on the test account before benchmarking")
            if args.ydm.samefile(args.idm):
                raise Failure("expected different clients")
            report.update(ydm_sha256=digest(args.ydm), idm_sha256=digest(args.idm))
            check_source(args.url)
            for pair in range(1, args.runs + 1):
                for tool in (("ydm", "idm") if pair % 2 else ("idm", "ydm")):
                    sample = dict(pair=pair, tool=tool)
                    samples.append(sample)
                    measure(args, sample)
            speeds = {tool: statistics.median(s["mib_s"] for s in samples if s["tool"] == tool)
                      for tool in ("idm", "ydm")}
            report["summary"] = dict(median_mib_s=speeds, ydm_over_idm=speeds["ydm"] / speeds["idm"])
        except Failure as error:
            report["error"] = str(error)
        except (OSError, subprocess.SubprocessError) as error:
            report["error"] = type(error).__name__
        finally:
            json.dump(report, output, indent=2)
            output.write("\n")
    return "summary" in report


if __name__ == "__main__":
    parsed = parse_args()
    if os.name != "nt":
        raise SystemExit("use a dedicated Windows test account")
    try:
        raise SystemExit(0 if run(parsed) else 1)
    except FileExistsError:
        raise SystemExit("use a new path for --output")
