"""Offline fixtures only. No device discovery, live servers or real CLI launches."""
from dataclasses import replace
import hashlib
import io
import json
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

import benchmark_multipath as bench
from network_interfaces import Adapter


FILE = b"example-data" * 100000
SHA = hashlib.sha256(FILE).hexdigest()
URL = "https://downloads.example.org/sample.bin"
CARDS = [Adapter(1, "wifi", "192.0.2.1", 2**40, "uid1"),
         Adapter(2, "cable", "192.0.2.2", 7, "uid2")]


def event(name, size, active=0):
    return dict(name=name, bytes=size, active=active, failures=0, cooling=False)


class MultipathBenchmark(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.ydm = self.root / "ydm"
        self.ydm.write_bytes(b"fixture")
        self.output = self.root / "result"
        self.argv = ["--ydm", str(self.ydm), "--url", URL, "--size", str(len(FILE)),
                     "--sha256", SHA, "--output", str(self.output), "--interface", "wifi"]
        self.args = bench.parse_args(self.argv + ["--interface", "cable"])
        available = [dict(name=c.name, address=c.address) for c in CARDS]
        result = Mock(stdout=json.dumps(available).encode(), returncode=0)
        discovery = patch("subprocess.run", return_value=result)
        self.discover = discovery.start()
        self.addCleanup(discovery.stop)

    def test_denies_unsafe_requests_and_budget_before_network(self):
        with patch("sys.stderr"):
            for pair in [["--url", u] for u in ["http://example.org/a", URL + "?auth=token",
                         "https://user:pass@example.org/file", "https://localhost/a",
                         "https://127.0.0.1/a", URL + "\nHost: example.org"]] + [
                             ["--interface", "wifi"], ["--connections", "33"], ["--size", "0"],
                             ["--runs", "11"], ["--sha256", "short"], ["--budget-mib", "5"]]:
                with self.subTest(pair=pair), self.assertRaises(SystemExit):
                    bench.parse_args(self.argv + ["--interface", "cable"] + pair)
        with patch("socket.getaddrinfo", return_value=[(2, 1, 6, "", ("127.0.0.1", 443))]):
            with self.assertRaises(bench.Failure):
                bench.resolve(URL)

    def test_bound_tls_range_and_strong_validator(self):
        for status, interval, tag, body, valid in [
            (206, f"0-0/{len(FILE)}", '"v1"', "x", True),
            (302, f"0-0/{len(FILE)}", '"v1"', "x", False),
            (206, "1-1/5", '"v1"', "x", False),
            (206, f"0-0/{len(FILE)}", 'W/"v1"', "x", False),
            (206, f"0-0/{len(FILE)}", '"v1"', "", False),
        ]:
            response = (f"HTTP/1.1 {status} Status\r\nContent-Range: bytes {interval}\r\n"
                        f"ETag: {tag}\r\nContent-Length: 1\r\n\r\n{body}").encode()
            with (patch.object(bench, "open_bound") as bind,
                  patch("ssl.create_default_context") as context):
                wrap = context.return_value.wrap_socket
                sock = wrap.return_value.__enter__.return_value
                sock.makefile.return_value = io.BytesIO(response)
                if valid:
                    self.assertEqual(bench.probe(self.args, CARDS[0], "192.0.2.9"), tag)
                else:
                    with self.assertRaises(bench.Failure):
                        bench.probe(self.args, CARDS[0], "192.0.2.9")
                bind.assert_called_once_with(CARDS[0], ("192.0.2.9", 443), 5.0)
                self.assertEqual(wrap.call_args.kwargs["server_hostname"], "downloads.example.org")
                self.assertIn(b"Range: bytes=0-0\r\n", sock.sendall.call_args.args[0])
                self.assertTrue(bind.return_value.__exit__.called)
                self.assertTrue(wrap.return_value.__exit__.called)

    def test_conflicting_preflight_skips_all_full_downloads(self):
        with (patch.object(bench, "adapters", return_value=CARDS),
              patch.object(bench, "resolve", return_value="192.0.2.9"),
              patch.object(bench, "probe", side_effect=['"secret1"', '"secret2"']),
              patch("subprocess.Popen") as launch):
            self.assertFalse(bench.run(self.args))
            launch.assert_not_called()
        report = (self.output / "report.json").read_text(encoding="utf-8")
        self.assertIn("ETag", json.loads(report)["reason"])
        self.assertNotIn("secret", report)

    def test_ineligible_interface_blocks_probes_before_dns(self):
        self.discover.return_value.stdout = b'[]'
        with (patch.object(bench, "adapters", return_value=CARDS),
              patch.object(bench, "resolve") as resolve,
              patch.object(bench, "probe") as probe, patch("subprocess.Popen") as launch):
            self.assertFalse(bench.run(self.args))
            resolve.assert_not_called()
            probe.assert_not_called()
            launch.assert_not_called()
        self.assertEqual(self.discover.call_args.args[0], [self.ydm, "interfaces", "--json"])

    def test_cli_source_and_name_must_both_match_each_selected_card(self):
        linked = replace(CARDS[0], name="以太网")
        for selected in [replace(linked, address="192.0.2.3"), replace(linked, name="other"),
                         linked]:
            content = [dict(name=selected.name, address=selected.address)]
            self.discover.return_value.stdout = json.dumps(content, ensure_ascii=False).encode()
            if selected != linked:
                with self.assertRaises(bench.Failure):
                    bench.check_routes(self.ydm, [linked])
            else:
                bench.check_routes(self.ydm, [linked])

    def simulate(self, problem=None):
        calls = []
        cards = CARDS.copy()

        def launch(cmd, cwd, env, **kwargs):
            cmd = list(map(str, cmd))
            paths = [cmd[i + 1] for i, x in enumerate(cmd) if x == "--interface"]
            calls.append((paths, cwd))
            self.assertEqual(cmd[1:3], ["download", URL])
            self.assertEqual(cmd[cmd.index("-n") + 1], "4")
            self.assertEqual(cmd[cmd.index("--proxy") + 1], "none")
            self.assertEqual(cmd[cmd.index("--retries") + 1], "0")
            self.assertIn("--link-events", cmd)
            self.assertNotIn("-H", cmd)
            self.assertNotIn("--header", cmd)
            self.assertIn(SHA, cmd[cmd.index("--checksum") + 1])
            self.assertNotIn("YDM_PASSWORD", env)
            self.assertEqual(str(cwd), env["YDM_DATA_DIR"])
            output = Path(cmd[cmd.index("-o") + 1])
            self.assertFalse(output.exists())
            output.write_bytes(FILE if problem != "digest" else b"X" * len(FILE))
            counts = [len(FILE) // len(paths)] * len(paths)
            if problem == "fallback" and len(paths) > 1:
                counts = [len(FILE), 0]
            for i, card in enumerate(cards):
                received = counts[paths.index(card.name)] if card.name in paths else 0
                if problem == "wrong-route" and len(paths) > 1:
                    received = len(FILE) if i == 0 else 0
                cards[i] = replace(card, rx=card.rx + received + 2048)
            if problem == "changed":
                cards[0] = replace(cards[0], uid="replacement")
            final = [event(name, n) for name, n in zip(paths, counts)]
            if problem == "telemetry":
                final[0]["bytes"] = -1
            if problem == "incomplete":
                final[0]["bytes"] -= 1
            first = [event(name, max(0, n // 2), 1) for name, n in zip(paths, counts)]
            log = [[], first, final[::-1]]
            child = Mock()
            child.stdout = io.BytesIO(b"".join(json.dumps(line).encode() + b"\n" for line in log))
            child.poll.return_value = child.wait.return_value = 0
            return child

        with (patch.object(bench, "adapters", side_effect=lambda: cards.copy()),
              patch.object(bench, "resolve", return_value="192.0.2.9"),
              patch.object(bench, "probe", return_value='"opaque-secret"'),
              patch.dict("os.environ", {"YDM_PASSWORD": "fake-secret"}),
              patch("subprocess.Popen", side_effect=launch)):
            ok = bench.run(self.args)
        json_text = (self.output / "report.json").read_text(encoding="utf-8")
        html = (self.output / "index.html").read_text(encoding="utf-8")
        for private in [URL, "192.0.2.", "opaque-secret", "fake-secret", str(self.root)]:
            self.assertNotIn(private, json_text + html)
        self.assertNotIn('http-equiv="refresh"', html)
        return ok, calls, json.loads(json_text)

    def test_interleaved_trials_are_independent_and_verified(self):
        ok, calls, report = self.simulate()
        self.assertTrue(ok)
        self.assertEqual(len(calls), 6)
        self.assertEqual([x[0] for x in calls[:3]], [x[0] for x in calls[3:]][::-1])
        self.assertEqual(len(set(x[1] for x in calls)), 6)
        self.assertFalse(any(Path(x[1]).exists() for x in calls))
        self.assertEqual(report["planned_bytes"], 6 * len(FILE))
        self.assertIsNotNone(report["gain_percent"])
        for trial in report["runs"]:
            self.assertTrue(trial["valid"] and trial["traffic_ok"])
            self.assertEqual(sum(trial["bytes"]), len(FILE))
            self.assertEqual(len(trial["samples"][-1]), 3)
            self.assertEqual(trial["sha256"], SHA)
            self.assertGreater(sum(trial["rx"]), len(FILE))
        with self.assertRaises(FileExistsError):
            bench.run(self.args)

    def test_one_path_never_claims_an_improvement(self):
        self.args = bench.parse_args(self.argv)
        ok, calls, report = self.simulate()
        self.assertTrue(ok)
        self.assertEqual(len(calls), 2)
        self.assertIsNone(report["gain_percent"])

    def test_route_mismatch_disqualifies_gain(self):
        for case in ["fallback", "wrong-route"]:
            with self.subTest(case=case):
                self.args.output = self.output = self.root / case
                _, _, report = self.simulate(case)
                self.assertIsNone(report["gain_percent"])
                self.assertTrue(report["reason"])
                self.assertTrue(any(not t["traffic_ok"] for t in report["runs"]))

    def test_gain_uses_fastest_single_median_not_a_peak(self):
        runs = [dict(selected=selected, mbps=value, reason="")
                for selected, rates in [(["wifi"], [30, 30, 130]), (["cable"], [40, 50, 60]),
                                        (["wifi", "cable"], [60, 75, 120])]
                for value in rates]
        report = dict(runs=runs)
        bench.summarize(self.args, report)
        self.assertEqual(report["single_median_mbps"], [30, 50])
        self.assertAlmostEqual(report["gain_percent"], 50)

    def test_timeout_reaps_only_the_benchmark_process_and_closes_pipe(self):
        child = Mock(stdout=io.BytesIO(b""))
        child.poll.return_value = None
        child.wait.side_effect = [subprocess.TimeoutExpired("ydm", 1), -9]
        with self.assertRaises(bench.Failure):
            bench.stream_events(self.args, {}, child, time.perf_counter())
        child.kill.assert_called_once_with()
        self.assertTrue(child.stdout.closed)

    def test_integrity_telemetry_and_identity_failures_stop_transfers(self):
        for case in ["digest", "changed", "telemetry", "incomplete"]:
            with self.subTest(case=case):
                self.args.output = self.output = self.root / case
                ok, calls, report = self.simulate(case)
                self.assertFalse(ok)
                self.assertEqual(len(calls), 1)
                self.assertIsNone(report["gain_percent"])
                self.assertEqual(report["status"], "failed")
                self.assertTrue(report["reason"])


if __name__ == "__main__":
    unittest.main()
