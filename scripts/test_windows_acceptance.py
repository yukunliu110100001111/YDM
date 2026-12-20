"""Offline Windows acceptance builder and runner policy checks."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import windows_acceptance as nsis


class WindowsAcceptance(unittest.TestCase):
    def test_isolated_configuration(self):
        token = "02af" * 4
        config = nsis.test_config(token, "0.1.1")
        self.assertIn(token, config["productName"])
        self.assertEqual(config["identifier"], "app.ydm.acceptance." + token)
        self.assertIn(token, config["bundle"]["publisher"])
        windows = config["bundle"]["windows"]
        self.assertEqual(windows["nsis"]["installMode"], "currentUser")
        self.assertEqual(windows["webviewInstallMode"]["type"], "skip")
        self.assertTrue(windows["nsis"]["installerHooks"].endswith("windows-acceptance.nsh"))
        for bad in ["", "app.ydm.desktop", "../YDM", "0" * 15 + "/"]:
            with self.assertRaises(ValueError):
                nsis.test_config(bad, "0.1.0")

    def test_migration_and_repair_are_not_interchangeable(self):
        self.assertEqual(nsis.plan("0.1.0", None, False), ("repair", "0.1.0", "0.1.0"))
        self.assertEqual(nsis.plan("0.1.0", "0.1.0", True),
                         ("test-version-upgrade", "0.1.0", "0.1.1"))
        self.assertEqual(nsis.plan("0.2.0", "0.1.9", True),
                         ("previous-version-upgrade", "0.1.9", "0.2.0"))
        with self.assertRaises(ValueError):
            nsis.plan("0.1.0", "0.3.0", True)

    def test_unknown_or_modified_payloads_are_rejected(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            (folder / "ydm-app.exe").write_bytes(b"bad")
            with self.assertRaises(ValueError):
                nsis.verify_files(folder, {"ydm-app.exe": "0" * 64})
            with self.assertRaises(ValueError):
                nsis.verify_files(folder, {"../../x.exe": "0" * 64})
            (folder / nsis.HOST).write_bytes(b"fixture")
            files = nsis.hashes(folder)
            nsis.verify_files(folder, files)
            (folder / nsis.HOST).write_bytes(b"tampered")
            with self.assertRaisesRegex(ValueError, "failed verification"):
                nsis.verify_files(folder, files)

    def test_powershell_preflight_rejects_bad_hash_without_writing(self):
        shell = shutil.which("pwsh") or shutil.which("powershell.exe")
        if not shell:
            self.skipTest("PowerShell unavailable")
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            runner = root / nsis.RUNNER
            shutil.copyfile(Path(__file__).with_name(nsis.RUNNER), runner)
            (root / "current.exe").write_bytes(b"inert fixture")
            manifest = root / "manifest.json"
            manifest.write_text(json.dumps({
                "schema": 1, "token": "abcd" * 4, "mode": "repair", "previous": None,
                "current": {"name": "current.exe", "installer_version": "0.1.0",
                            "installer_sha256": "0" * 64},
            }), encoding="utf-8")
            before = nsis.hashes(root)
            for pin, message in [("0" * 64, "pinned manifest SHA256"),
                                 (nsis.sha256(manifest), "installer SHA256")]:
                result = subprocess.run([shell, "-NoProfile", "-NonInteractive", "-File", runner,
                                         "-ManifestSha256", pin], cwd=root,
                                        capture_output=True, timeout=15)
                self.assertEqual(result.returncode, 1)
                report = json.loads(result.stdout)
                self.assertFalse(report["ok"] or report["apply"])
                self.assertFalse(report["exitCodes"])
                self.assertIn(message, report["error"])
                self.assertEqual(before, nsis.hashes(root))


if __name__ == "__main__":
    unittest.main()
