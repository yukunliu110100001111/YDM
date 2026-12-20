"""Offline checks for the self-contained network report."""
import unittest

from network_report import render


class NetworkReport(unittest.TestCase):
    def setUp(self):
        self.run = dict(label="聚合", round=1, valid=True, seconds=3.12, mbps=101.2,
                        bytes=[600000, 400000], rx=[605000, 412000],
                        samples=[[0.5, 10.1, 21.3], [1.0, 0, 12.6]])
        self.report = dict(status="complete", mode="benchmark", interfaces=["Wi-Fi", "有线"],
                           connections=4, total_bytes=30000000, runs=[self.run], current=None,
                           gain_percent=None, reason="")

    def test_running_uses_live_data_and_refreshes(self):
        self.report.update(status="running", current=dict(label="有线", round=2, bytes=[1, 3],
                                                          samples=[[0.5, 17.2, 19.5]]))
        page = render(self.report)
        self.assertIn('http-equiv="refresh" content="1"', page)
        for text in ("17.2", "19.5", "36.7", "25.0%", "75.0%", "第 2 轮", "实时", "101.2"):
            self.assertIn(text, page)

    def test_completed_uses_latest_trace_and_checked_results(self):
        self.report.update(gain_percent=28.2, runs=[dict(self.run, label="Wi-Fi", mbps=78.94), self.run])
        page = render(self.report)
        self.assertNotIn('http-equiv="refresh"', page)
        for text in ("最近采样", "实测", "60.0%", "40.0%", "+28.2%", "101.2", "系统接收"):
            self.assertIn(text, page)
        self.assertEqual(page.count("<polyline"), 3)

    def test_reverse_round_finishes_with_aggregate_chart_and_medians(self):
        aggregate = dict(self.run, label="聚合", mbps=90)
        single = dict(self.run, label="有线", mbps=60, bytes=[0, 1000000])
        self.report.update(gain_percent=50, runs=[aggregate, single])
        page = render(self.report)
        for text in ("最快单卡", "聚合中位数", "+50.0%", "40.0%", "60.0%"):
            self.assertIn(text, page)

    def test_failed_or_unverified_data_has_no_speed_claim(self):
        self.report.update(status="failed", mode="loopback", reason="摘要不一致")
        self.run.update(valid=False, samples=[], rx=None, bytes=[0, 0])
        page = render(self.report)
        for text in ("回环模拟", "摘要不一致", "失败", "SHA-256", "—"):
            self.assertIn(text, page)
        for text in ('http-equiv="refresh"', "101.2", "0.0%", "系统接收"):
            self.assertNotIn(text, page)

    def test_no_gain_without_traffic_verified_single_network_comparison(self):
        self.report["gain_percent"] = 20
        self.assertNotIn("+20.0%", render(self.report))
        self.report["runs"].append(dict(self.run, label="Wi-Fi", traffic_ok=False))
        page = render(self.report)
        self.assertNotIn("+20.0%", page)
        self.assertIn("网卡流量核对", page)
        self.assertIn("未确认", page)

    def test_failed_telemetry_does_not_imply_a_bad_digest(self):
        self.report.update(status="failed", expected_sha256="ab" * 32)
        self.run.update(valid=False, traffic_ok=False, sha256="ab" * 32)
        page = render(self.report)
        self.assertIn("1 / 1", page)
        self.assertNotIn("101.2", page)
        self.run["sha256"] = "cd" * 32
        self.assertIn("摘要不符", render(self.report))
        del self.run["sha256"]
        self.assertIn("未验证", render(self.report))

    def test_names_and_diagnostics_are_data_only(self):
        attack = '"><script>alert(1)</script>&'
        self.report.update(reason=attack, interfaces=[attack, "B"])
        self.run["label"] = attack
        page = render(self.report)
        self.assertIn("&lt;script&gt;", page)
        for raw in ("<script", "src=", "href=", "url("):
            self.assertNotIn(raw, page.lower())

    def test_no_samples_or_three_interfaces_with_incomplete_counters(self):
        self.report.update(status="running", interfaces=["a", "b", "c"], runs=[])
        self.assertIn("暂无", render(self.report))
        self.report["current"] = dict(label="聚合", round=1, bytes=[10, 4, None],
                                      samples=[[0, 0, 0, 0], [1, float("nan"), 1, 2]])
        page = render(self.report)
        self.assertNotIn("nan", page.lower())
        self.assertNotIn("71.4%", page)


if __name__ == "__main__":
    unittest.main()
