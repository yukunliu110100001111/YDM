#!/usr/bin/env python3
"""Measure YDM's single-interface and aggregated HTTPS download throughput.

Select one or more physical adapters by repeated --interface. Use a public
static file and a trusted SHA-256. Open OUTPUT/index.html while running.
The payload budget excludes DNS, TLS, headers, probes and other wire overhead.
"""
import argparse
import datetime
import hashlib
import http.client
import ipaddress
import json
import os
from pathlib import Path
import platform
import queue
import re
import socket
import ssl
import statistics
import subprocess
import tempfile
import threading
import time
from urllib.parse import urlsplit

from network_interfaces import adapters, open_bound
from network_report import render


MIB = 1024**2
# NIC counters include framing, TLS and unrelated traffic. A low count on
# an active path is never excused by the allowance for background traffic.
RX_NOISE = 64 * 1024
RX_MIN = 0.90
RX_MAX = 1.30


class Failure(Exception):
    """Safe to show in the report. Never include a URL, IP or server text."""


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ydm", required=True, type=Path, help="path to the YDM CLI")
    parser.add_argument("--interface", required=True, action="append", dest="names")
    parser.add_argument("--url", required=True, help="public HTTPS direct link without query")
    parser.add_argument("--size", required=True, type=int, help="exact size in bytes")
    parser.add_argument("--sha256", required=True, type=str.lower)
    parser.add_argument("--connections", type=int, default=4,
                        help="total connections per trial (2-32, at least one per card)")
    parser.add_argument("--runs", type=int, default=2, help="rounds of alternating order")
    parser.add_argument("--timeout", type=int, default=120, help="seconds per download")
    parser.add_argument("--budget-mib", type=int, default=256, help="max planned payload")
    parser.add_argument("--output", required=True, type=Path, help="new directory for HTML and JSON")
    args = parser.parse_args(argv)
    if not re.fullmatch(r"https://(?:[A-Za-z0-9-]{1,63}\.)+[A-Za-z]{2,63}/[!-~]+", args.url) or any(
            c in args.url for c in "?#\\"):
        parser.error("use a direct public HTTPS file without credentials, query or fragment")
    if not re.fullmatch("[0-9a-f]{64}", args.sha256):
        parser.error("expected a SHA-256 digest in hexadecimal")
    if len(set(args.names)) != len(args.names) or any(not name.strip() for name in args.names):
        parser.error("specify each interface name once")
    if not (1 <= args.runs <= 10 and max(2, len(args.names)) <= args.connections <= 32
            and 1 <= args.timeout <= 1800 and 0 < args.size < 2**63):
        parser.error("invalid runs, total connections, timeout or size")
    args.planned = args.size * args.runs * (len(args.names) + int(len(args.names) > 1))
    if args.planned > args.budget_mib * MIB:
        parser.error("planned downloads exceed --budget-mib")
    args.ydm = args.ydm.resolve()
    return args


def resolve(url):
    rows = socket.getaddrinfo(urlsplit(url).hostname, 443, type=socket.SOCK_STREAM)
    ips = [ipaddress.ip_address(row[4][0]) for row in rows]
    if not all(ip.is_global and not ip.is_multicast for ip in ips):
        raise Failure("测试源必须仅解析为公网地址。")
    for ip in ips:
        if ip.version == 4:
            return str(ip)
    raise Failure("测试源没有可用的 IPv4 地址。")


def probe(args, card, ip):
    source = urlsplit(args.url)
    request = (f"GET {source.path} HTTP/1.1\r\nHost: {source.hostname}\r\n"
               "Range: bytes=0-0\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n")
    context = ssl.create_default_context()
    with open_bound(card, (ip, 443), 5.0) as sock:
        with context.wrap_socket(sock, server_hostname=source.hostname) as tls:
            tls.sendall(request.encode("ascii"))
            with http.client.HTTPResponse(tls) as response:
                response.begin()
                tag = response.getheader("ETag", "")
                if (response.status != 206
                        or response.getheader("Content-Range", "").lower() != f"bytes 0-0/{args.size}"
                        or response.getheader("Content-Encoding", "identity").lower() != "identity"
                        or response.getheader("Content-Length", "1") != "1"
                        or len(response.read(2)) != 1):
                    raise Failure("测试源未正确返回 206、首字节或预期长度。")
                if not re.fullmatch(r'"[\x21\x23-\x7e]*"', tag):
                    raise Failure("测试源缺少有效的强 ETag。")
                return tag


def snapshot(names, expected=None):
    available = adapters()
    cards = []
    for name in names:
        matches = [card for card in available if card.name == name]
        if len(matches) != 1:
            raise Failure("所选物理网卡不可用或名称有歧义。")
        cards.append(matches[0])
    for key in ("index", "uid", "address"):
        values = [getattr(card, key) for card in cards]
        if len(set(values)) != len(cards):
            raise Failure("所选网卡的设备或 IPv4 地址重复。")
        if expected and values != [getattr(card, key) for card in expected]:
            raise Failure("测试期间网卡身份或 IPv4 地址发生变化，停止测速。")
    return cards


def environment(work):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("YDM_")}
    env["YDM_DATA_DIR"] = str(work)
    env["RUST_LOG"] = "off"
    return env


def check_routes(ydm, cards):
    # Do not send even the one-byte probe if YDM would refuse this route
    # (e.g. a VPN default route), or if it would pick another source.
    with tempfile.TemporaryDirectory(prefix="ydm-interfaces-") as work:
        command = subprocess.run([ydm, "interfaces", "--json"], env=environment(work), cwd=work,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.DEVNULL, timeout=15, check=True)
    rows = json.loads(command.stdout)
    if not isinstance(rows, list) or not all(isinstance(row, dict) for row in rows):
        raise Failure("YDM 路由检查未返回有效网卡列表。")
    for card in cards:
        addresses = [row.get("address") for row in rows if row.get("name") == card.name]
        if addresses != [card.address]:
            raise Failure("所选网卡未通过 YDM 默认路由或源地址检查，未发起下载。")


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(MIB), b""):
            checksum.update(chunk)
    return checksum.hexdigest()


def publish(args, report):
    # Atomic replacement keeps the browser's one-second refresh consistent.
    for name, body in (("report.json", json.dumps(report, ensure_ascii=False, indent=2)),
                       ("index.html", render(report))):
        path = args.output / name
        temp = path.with_suffix(".tmp")
        temp.write_text(body + "\n", encoding="utf-8")
        temp.replace(path)


def observe(args, trial, line, elapsed):
    try:
        rows = json.loads(line)
    except (ValueError, RecursionError):
        raise Failure("YDM 的网卡采样不是有效 JSON。") from None
    if rows == [] and not trial.get("links"):
        return
    if not isinstance(rows, list) or len(rows) != len(trial["selected"]):
        raise Failure("YDM 未完整报告所选网卡。")
    links = {}
    for row in rows:
        if (not isinstance(row, dict) or row.get("name") not in trial["selected"]
                or row["name"] in links or type(row.get("cooling")) is not bool
                or any(type(row.get(k)) is not int or row[k] < 0 for k in ("bytes", "active", "failures"))):
            raise Failure("YDM 的网卡统计无效。")
        links[row["name"]] = {k: row[k] for k in ("bytes", "active", "failures", "cooling")}
    active = sum(row["active"] for row in links.values())
    counts = [links.get(name, {}).get("bytes", 0) for name in args.names]
    previous = trial["bytes"]
    if (active > args.connections or sum(counts) > args.size
            or any(n < old for n, old in zip(counts, previous))):
        raise Failure("网卡字节计数倒退、超出文件大小或连接数超出上限。")
    trial.update(links=links, peak_active=max(trial["peak_active"], active))
    samples = trial["samples"]
    dt = elapsed - samples[-1][0] if samples else elapsed
    if dt > 0 and (counts != previous or active):
        speeds = [(n - old) * 8 / dt / 1e6 for n, old in zip(counts, previous)]
        samples.append([elapsed, *speeds])
        trial["bytes"] = counts


def stream_events(args, report, process, start):
    # Windows anonymous pipes cannot be polled with select(). Timestamp in
    # the reader so writing an HTML snapshot doesn't skew adjacent samples.
    lines = queue.Queue()

    def read():
        try:
            while line := process.stdout.readline(65537):
                lines.put((time.perf_counter(), line))
        finally:
            lines.put((time.perf_counter(), None))

    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    updated = start
    try:
        while True:
            remaining = start + args.timeout - time.perf_counter()
            if remaining <= 0:
                raise queue.Empty
            when, line = lines.get(timeout=remaining)
            if line is None:
                return process.wait(timeout=max(0, start + args.timeout - time.perf_counter()))
            if len(line) > 65536:
                raise Failure("YDM 的网卡采样过长。")
            observe(args, report["current"], line, when - start)
            if when - updated >= 0.75:
                publish(args, report)
                updated = when
    except (queue.Empty, subprocess.TimeoutExpired):
        raise Failure("下载超时，已停止当前测试。") from None
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        reader.join()
        process.stdout.close()


def traffic_issue(args, trial):
    if any(link["active"] or link["failures"] or link["cooling"] for link in trial["links"].values()):
        return "测试结束时网卡有失败、冷却或活动请求。"
    for name, payload, rx in zip(args.names, trial["bytes"], trial["rx"]):
        if name in trial["selected"] and payload == 0:
            return "有选定网卡未参与文件下载。"
        if rx < payload * RX_MIN or rx > payload * RX_MAX + RX_NOISE:
            return "网卡系统接收量与下载写入量偏差过大。"
    return ""


def measure(args, report, cards):
    trial = report["current"]
    with tempfile.TemporaryDirectory(prefix="ydm-multipath-") as folder:
        work = Path(folder).resolve()
        target = work / "result.bin"
        cmd = [args.ydm, "download", args.url, "-n", str(args.connections), "--proxy", "none",
               "--link-events", "-q", "--retries", "0", "--checksum", args.sha256, "-o", target]
        for name in trial["selected"]:
            cmd.extend(["--interface", name])
        env = environment(work)
        before = snapshot(args.names, cards)
        start = time.perf_counter()
        process = subprocess.Popen(cmd, cwd=work, env=env, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        try:
            trial["exit_code"] = stream_events(args, report, process, start)
        finally:
            trial["seconds"] = time.perf_counter() - start
            after = snapshot(args.names, cards)
            trial["rx"] = [end.rx - begin.rx for begin, end in zip(before, after)]
        if trial["exit_code"] != 0:
            raise Failure("YDM 下载或校验失败，停止后续下载。")
        if not target.is_file() or target.is_symlink() or target.stat().st_size != args.size:
            raise Failure("下载未生成预期长度的完整文件。")
        trial["sha256"] = digest(target)
        if trial["sha256"] != args.sha256:
            raise Failure("文件 SHA-256 校验失败，停止后续下载。")
        # File integrity and evidence of traffic distribution are separate.
        trial.update(valid=True, mbps=args.size * 8 / trial["seconds"] / 1e6)
        if sum(trial["bytes"]) != args.size:
            raise Failure("网卡写入统计与已校验的文件长度不符。")
        issue = traffic_issue(args, trial)
        trial.update(traffic_ok=not issue, reason=issue)


def summarize(args, report):
    runs = report["runs"]
    issues = list(dict.fromkeys(t["reason"] for t in runs if t["reason"]))
    if issues:
        report["reason"] = "".join(issues) + "不计算聚合收益。"
        return
    medians = [statistics.median(t["mbps"] for t in runs if t["selected"] == [name])
               for name in args.names]
    report["single_median_mbps"] = medians
    if len(args.names) == 1:
        report["reason"] = "仅测试一张网卡，不计算聚合收益。"
        return
    combined = statistics.median(t["mbps"] for t in runs if len(t["selected"]) > 1)
    report.update(aggregate_median_mbps=combined, gain_percent=100 * (combined / max(medians) - 1))


def run(args):
    args.output.mkdir(mode=0o700)
    report = dict(status="running", mode="benchmark", interfaces=args.names,
                  connections=args.connections, total_bytes=args.size, planned_bytes=args.planned,
                  expected_sha256=args.sha256, budget_mib=args.budget_mib, rounds=args.runs,
                  platform=platform.system(), utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                  protocol=dict(transport="direct HTTPS, IPv4, bound probe GET bytes=0-0, same strong ETag",
                                validation="YDM If-Range, SHA-256 by CLI and independent post-check",
                                timing="CLI launch through exit including CLI hash, no retries",
                                order="single interfaces and aggregate, reversed every other round",
                                gain="aggregate median / fastest single median - 1",
                                budget="planned file payload only, excludes probes and wire overhead",
                                timeout_seconds=args.timeout, rx_min_ratio=RX_MIN,
                                rx_max_ratio=RX_MAX, rx_extra_bytes=RX_NOISE),
                  probes=[], current=None, runs=[], gain_percent=None, reason="")
    publish(args, report)
    try:
        report["ydm_sha256"] = digest(args.ydm)
        cards = snapshot(args.names)
        check_routes(args.ydm, cards)
        ip = resolve(args.url)
        tag = None
        for card in cards:
            if tag is not None:
                check_routes(args.ydm, cards)
            value = probe(args, card, ip)
            report["probes"].append(dict(name=card.name, status=206, bytes=args.size,
                                         etag_sha256=hashlib.sha256(value.encode()).hexdigest()))
            if tag is not None and tag != value:
                raise Failure("各网卡返回的强 ETag 不一致。")
            tag = value
        trials = [[name] for name in args.names]
        if len(cards) > 1:
            trials.append(args.names)
        for number in range(1, args.runs + 1):
            for selected in (trials if number % 2 else reversed(trials)):
                label = "聚合" if len(selected) > 1 else selected[0]
                report["current"] = dict(label=label, selected=selected, round=number,
                                         samples=[], bytes=[0] * len(cards), peak_active=0, rx=None,
                                         valid=False, traffic_ok=False)
                publish(args, report)
                try:
                    measure(args, report, cards)
                finally:
                    report["runs"].append(report["current"])
                    report["current"] = None
        summarize(args, report)
        report["status"] = "complete"
    except Failure as error:
        report.update(status="failed", reason=str(error))
    except (OSError, ValueError, http.client.HTTPException, subprocess.SubprocessError) as error:
        report.update(status="failed", reason=f"无法完成网络或文件操作（{type(error).__name__}）。")
    except KeyboardInterrupt:
        report.update(status="failed", reason="测试已取消。")
    finally:
        publish(args, report)
    return report["status"] == "complete"


if __name__ == "__main__":
    options = parse_args()
    try:
        raise SystemExit(0 if run(options) else 1)
    except FileExistsError:
        raise SystemExit("use a new directory for --output")
    except OSError:
        raise SystemExit("cannot write the report directory")
