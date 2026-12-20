"""Offline install/rollback fixtures. No registry, real app or signing key."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import local_install as installer
import package


class Packages(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.prefix = self.root / "install"
        self.package = self.root / ("YDM" + installer.suffix())
        self.package.write_bytes(b"version 1")
        self.key = self.root / "trusted.pub"
        self.sig = self.root / "ydm.sig"
        self.key.write_bytes(b"not a public key")
        self.sig.write_bytes(b"not a signature")
        self.library = self.root / "data"
        self.library.mkdir()
        (self.library / "ydm.db").write_bytes(b"user library")
        (self.library / "settings.json").write_bytes(b"preferences")

    def tearDown(self):
        self.assertEqual((self.library / "ydm.db").read_bytes(), b"user library")
        self.assertEqual((self.library / "settings.json").read_bytes(), b"preferences")

    def install(self, apply=True, digest=None):
        return installer.install(self.package, digest or installer.sha256(self.package),
                                 self.prefix, self.key, self.sig, apply)

    @staticmethod
    def unpack(archive, dest):
        dest.mkdir()
        for filename in ("app", "host"):
            (dest / filename).write_bytes(archive.read_bytes())

    def test_platform_targets_and_host(self):
        for platform, target in [("windows", "nsis"), ("linux", "deb")]:
            p = package.TAURI / f"tauri.{platform}.conf.json"
            conf = json.loads(p.read_text())
            self.assertTrue(conf["bundle"]["active"])
            self.assertEqual(conf["bundle"]["targets"], [target])
            if platform == "windows":
                self.assertNotEqual(conf["productName"].casefold(), "ydm")
                nsis = conf["bundle"]["windows"]["nsis"]
                self.assertEqual(nsis["installMode"], "currentUser")
                hooks = (package.TAURI / nsis["installerHooks"]).read_text()
                self.assertIn("$UpdateMode <> 1", hooks)
                self.assertIn("--uninstall", hooks)
                self.assertNotIn("RMDir", hooks)
        self.assertEqual(json.loads((package.TAURI / "tauri.bundle.json").read_text())
                         ["bundle"]["externalBin"], ["binaries/ydm-native-host"])

    def test_missing_host_cannot_pass_package_checks(self):
        app = self.root / "ydm-app"
        app.write_bytes(b"a")
        with self.assertRaises(ValueError):
            installer.binaries(self.root, ".deb")
        app.unlink()
        (self.root / "ydm-native-host").write_bytes(b"h")
        with self.assertRaises(ValueError):
            installer.binaries(self.root, ".deb")

    def test_only_the_expected_bundle_marker_can_differ(self):
        source = self.root / "ydm-app.exe"
        unpacked = self.root / "packaged.exe"
        source.write_bytes(b"prefix__TAURI_BUNDLE_TYPE_VAR_UNKsuffix")
        for suffix, marker in [(".exe", b"NSS"), (".deb", b"DEB")]:
            unpacked.write_bytes(source.read_bytes().replace(b"UNK", marker))
            package.verify_main(source, suffix, installer.sha256(unpacked))
            unpacked.write_bytes(unpacked.read_bytes() + b"unexpected")
            with self.assertRaises(ValueError):
                package.verify_main(source, suffix, installer.sha256(unpacked))

    def test_no_apply_invalid_signature_or_wrong_hash_cannot_install(self):
        with patch.object(installer, "extract", self.unpack):
            self.install(apply=False)
            self.assertFalse(self.prefix.exists())
            with self.assertRaises(ValueError):
                self.install(digest="0" * 64)
            with self.assertRaises(ValueError):
                self.install()
            self.assertFalse(self.prefix.exists())

    @patch.object(installer, "verify_signature", lambda *_: None)
    def test_upgrade_preserves_old_package_and_rollback_rechecks_bytes(self):
        with patch.object(installer, "extract", self.unpack):
            self.install()
            old_digest = installer.sha256(self.package)
            self.package.write_bytes(b"version 2")
            prior = self.install()
            current = self.prefix / "current" / "program"
            self.assertEqual((current / "app").read_bytes(), b"version 2")
            self.assertEqual((prior / "program" / "host").read_bytes(), b"version 1")
            old = prior / ("installer" + installer.suffix())
            installer.install(old, old_digest, self.prefix, self.key, prior / "installer.sig", True)
            self.assertEqual((current / "app").read_bytes(), b"version 1")
            old.write_bytes(b"tampered")
            with self.assertRaises(ValueError):
                installer.install(old, old_digest, self.prefix, self.key, prior / "installer.sig", True)
            self.assertEqual((current / "host").read_bytes(), b"version 1")

    @patch.object(installer, "verify_signature", lambda *_: None)
    def test_refuse_library_or_unowned_prefix(self):
        with patch.object(installer, "extract", self.unpack):
            self.prefix = self.library
            with self.assertRaises(ValueError):
                self.install()
            self.prefix = self.root / "unrelated"
            (self.prefix / "current").mkdir(parents=True)
            with self.assertRaises(ValueError):
                self.install()

    @patch.object(installer, "verify_signature", lambda *_: None)
    def test_failed_post_install_hash_check_restores_previous_version(self):
        with patch.object(installer, "extract", self.unpack):
            self.install()
            self.package.write_bytes(b"version 2")
            original = installer.verify_tree

            def damage(path, expected):
                if path == self.prefix / "current" and (path / "program" / "app").read_bytes() == b"version 2":
                    (path / "program" / "app").write_bytes(b"bad")
                return original(path, expected)

            with patch.object(installer, "verify_tree", damage), self.assertRaises(ValueError):
                self.install()
            self.assertEqual((self.prefix / "current" / "program" / "app").read_bytes(), b"version 1")


if __name__ == "__main__":
    unittest.main()
