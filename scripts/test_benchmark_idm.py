"""Offline and synthetic fixtures. Never start a download manager or use the network."""
import hashlib
import json
import os
import socket
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import Mock, patch

import benchmark_idm as bench


PAYLOAD = b"public archive"
URL = "https://downloads.example.org/release.tar.gz"
DIGEST = hashlib.sha256(PAYLOAD).hexdigest()


class Benchmark(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.report = self.root / "sample.json"
        self.idm = self.root / "IDMan.exe"
        self.ydm = self.root / "ydm.exe"
        for binary in (self.idm, self.ydm):
            binary.write_bytes(binary.name.encode())
        self.argv = ["--ydm", str(self.ydm), "--idm", str(self.idm), "--url", URL,
                     "--sha256", DIGEST, "--size", str(len(PAYLOAD)), "--output",
                     str(self.report), "--dedicated-test-account"]
        self.args = bench.parse_args(self.argv)
        platform = patch("platform.platform", return_value="simulated")
        platform.start()
        self.addCleanup(platform.stop)

    def test_denies_unsafe_requests_before_io(self):
        with patch("sys.stderr"):
            with self.assertRaises(SystemExit):
                bench.parse_args(self.argv[:-1])
            for bad in ["http://example.org/a", "https://example.org/a?token=secret",
                        "https://example.org/a#token", "https://user:pass@example.org/file",
                        "https://127.0.0.1/a", "https://intranet/a", "https://example.org\\@evil/a"]:
                with self.subTest(bad=bad), self.assertRaises(SystemExit):
                    bench.parse_args(self.argv + ["--url", bad])
            for flag, value in [("--sha256", "00"), ("--size", "0"), ("--connections", "33"),
                                ("--runs", "0"), ("--size", str(80 * 1024**2))]:
                with self.subTest(flag=flag), self.assertRaises(SystemExit):
                    bench.parse_args(self.argv + [flag, value])

    @patch("socket.getaddrinfo", return_value=[(2, 1, 6, "", ("10.0.0.1", 443))])
    def test_private_address_is_rejected(self, _resolve):
        with self.assertRaisesRegex(bench.Failure, "public"):
            bench.check_source(URL)

    def test_tcp_counts_only_established_connections_of_client(self):
        for row in (lambda state, pid: struct.pack("<I16xI", state, pid),
                    lambda state, pid: struct.pack("<48xII", state, pid)):
            raw = struct.pack("<I", 4) + row(5, 7) + row(5, 8) + row(4, 7) + row(5, 7)
            self.assertEqual(bench.count_established(raw, len(row(0, 0)) == 56, 7), 2)

    @unittest.skipUnless(os.name == "nt", "Windows native handle and TCP APIs")
    def test_native_sampling_on_local_fixtures(self):
        path = self.root / "writer.bin"
        with path.open("wb") as stream:
            stream.write(PAYLOAD)
            self.assertFalse(bench.closed_for_writing(path))
        self.assertTrue(bench.closed_for_writing(path))
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            with socket.create_connection(listener.getsockname(), timeout=3):
                with listener.accept()[0]:
                    self.assertGreaterEqual(bench.connections(os.getpid()), 2)

    @patch.dict("os.environ", {"SystemRoot": "Windows"})
    @patch("benchmark_idm.subprocess.run")
    def test_process_guard_detects_a_busy_account_and_fails_closed(self, tasklist):
        tasklist.return_value = Mock(stdout=b'"IDMan.exe","800"\n', stderr=b"")
        self.assertTrue(bench.idm_running())
        tasklist.return_value = Mock(stdout=b"INFO: no matches", stderr=b"")
        self.assertFalse(bench.idm_running())
        tasklist.return_value = Mock(stdout=b"", stderr=b"")
        with self.assertRaises(bench.Failure):
            bench.idm_running()

    @patch("benchmark_idm.check_source")
    @patch("benchmark_idm.subprocess.Popen")
    @patch("benchmark_idm.idm_running", return_value=True)
    def test_running_idm_blocks_all_launches(self, _busy, launch, _source):
        self.assertFalse(bench.run(self.args))
        launch.assert_not_called()
        report = json.loads(self.report.read_text())
        self.assertIn("already running", report["error"])
        self.assertFalse(report["samples"])
        with self.assertRaises(FileExistsError):
            bench.run(self.args)
        self.assertEqual(json.loads(self.report.read_text()), report)

    def simulate(self, content=PAYLOAD, sockets=3):
        launched = []
        # The IDM launcher exits before the writer publishes its file.
        def launch(cmd, cwd, **_kwargs):
            cmd = list(map(str, cmd))
            launched.append(cmd)
            child = Mock(pid=42)
            child.poll.return_value = 0
            child.wait.return_value = 0
            if cmd[0] == str(self.idm):
                self.assertEqual(cmd[1:5], ["/d", URL, "/p", str(cwd)])
                self.assertEqual(cmd[5:], ["/f", "result.bin", "/n", "/q"])
                output = Path(cwd, "result.bin")

                def delayed():
                    if not output.exists():
                        output.write_bytes(PAYLOAD[:1])
                    else:
                        output.write_bytes(content)
                    return 0
                child.poll.side_effect = delayed
            else:
                self.assertEqual(cmd[1:3], ["download", URL])
                self.assertEqual(cmd[cmd.index("-n") + 1], "8")
                Path(cmd[cmd.index("-o") + 1]).write_bytes(PAYLOAD)
            return child

        with (patch.object(bench, "check_source"), patch.object(bench, "idm_running", return_value=False),
              patch.object(bench, "closed_for_writing", return_value=True),
              patch.object(bench, "connections", return_value=sockets),
              patch("benchmark_idm.subprocess.Popen", side_effect=launch),
              patch("tempfile.tempdir", str(self.root))):
            ok = bench.run(self.args)
        return ok, launched, json.loads(self.report.read_text())

    def test_paired_runs_wait_for_final_bytes_and_verify_each_file(self):
        ok, calls, report = self.simulate()
        self.assertTrue(ok)
        self.assertEqual([s["tool"] for s in report["samples"]], ["ydm", "idm", "idm", "ydm"])
        self.assertEqual(len(calls), 4)
        dirs = [Path(c[4]) if "/p" in c else Path(c[c.index("-o") + 1]).parent for c in calls]
        self.assertEqual(len(set(dirs)), 4)
        self.assertFalse(any(d.exists() for d in dirs))
        for sample in report["samples"]:
            self.assertEqual(sample["sha256"], DIGEST)
            self.assertEqual(sample["bytes"], len(PAYLOAD))
            self.assertGreater(sample["seconds"], 0)
        self.assertGreater(report["summary"]["ydm_over_idm"], 0)

    def test_same_size_corruption_stops_further_traffic(self):
        ok, calls, report = self.simulate(b"X" * len(PAYLOAD))
        self.assertFalse(ok)
        self.assertEqual(len(calls), 2)
        self.assertNotEqual(report["samples"][-1]["sha256"], DIGEST)
        self.assertIn("SHA-256", report["error"])
        self.assertNotIn("summary", report)

    def test_no_connection_evidence_cannot_be_ranked(self):
        ok, calls, report = self.simulate(sockets=0)
        self.assertFalse(ok)
        self.assertEqual(len(calls), 1)
        self.assertIn("TCP", report["error"])
        self.assertNotIn("summary", report)

    def test_timeout_does_not_kill_idm(self):
        child = Mock(pid=42)
        child.poll.return_value = None
        self.args.timeout = 0
        with (patch.object(bench, "idm_running", return_value=False),
              patch("benchmark_idm.subprocess.Popen", return_value=child),
              patch("tempfile.tempdir", str(self.root))):
            with self.assertRaisesRegex(bench.Failure, "timeout"):
                bench.measure(self.args, {"tool": "idm"})
        child.kill.assert_not_called()
        child.terminate.assert_not_called()


if __name__ == "__main__":
    unittest.main()
