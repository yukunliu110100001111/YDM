"""Local fixture tests. No installed YDM profile or native vault is opened."""

import base64
from contextlib import closing
import os
from pathlib import Path
import runpy
import secrets
import sqlite3
import tempfile
import unittest
from unittest.mock import Mock, patch
from urllib.error import HTTPError
from urllib.request import build_opener, ProxyHandler, Request


vault = runpy.run_path(str(Path(__file__).with_name("vault-smoke.py")))


class FixtureTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.db = self.root / "task.db"
        self.url = "http://127.0.0.1:1234/" + secrets.token_hex(16)
        self.key = "task-v2-" + secrets.token_hex(16)

    def execute(self, sql, *params):
        with closing(sqlite3.connect(self.db)) as conn:
            conn.execute(sql, params)
            conn.commit()

    def add(self):
        self.execute("CREATE TABLE tasks(id, url, file_name, credential_ref, headers, auth)")
        self.execute("INSERT INTO tasks VALUES(1, ?, 'private.bin', ?, '[]', '{}')",
                     self.url, self.key)

    def remove(self, *args):
        self.assertEqual(args, ("remove", "1"))
        self.execute("DELETE FROM tasks WHERE id=1")

    def test_isolated_profile(self):
        with patch.dict(os.environ, {"YDM_PASSWORD": "fake", "YDM_DB": "other",
                                     "HTTPS_PROXY": "unused", "YDM_DATA_DIR": "other"}):
            env = vault["common"]["profile"](self.root)
        self.assertNotIn("YDM_PASSWORD", env)
        self.assertNotIn("HTTPS_PROXY", env)
        self.assertEqual(Path(env["YDM_DB"]), self.db)
        for key in ["APPDATA", "HOME", "USERPROFILE", "TEMP", "YDM_DATA_DIR"]:
            self.assertEqual(Path(env[key]), self.root)

    def test_cleanup_after_add_failure_and_after_verification_failure(self):
        fixture = vault["temporary_task"]
        for after_commit in [True, False]:
            def add():
                self.add()
                if after_commit:
                    raise ValueError("simulated failure")

            entries = Mock()
            with patch.dict(fixture.__wrapped__.__globals__, {"WindowsEntries": entries}):
                with self.assertRaisesRegex(ValueError, "simulated failure"):
                    with fixture(self.remove, self.db, self.url, add, True):
                        raise ValueError("simulated failure")
            entries.assert_called_once_with(self.key)
            entries.return_value.verify_removed.assert_called_once_with()
            self.assertIsNone(vault["private_row"](self.db, self.url))
            self.db.unlink()

    def test_unrelated_row_does_not_authorize_lookup_or_removal(self):
        fixture = vault["temporary_task"]
        remove, entries = Mock(), Mock()
        with patch.dict(fixture.__wrapped__.__globals__, {"WindowsEntries": entries}):
            with self.assertRaisesRegex(RuntimeError, "No disposable"):
                with fixture(remove, self.db, self.url + "-other", self.add, True):
                    self.fail("unexpected task match")
        remove.assert_not_called()
        entries.assert_not_called()

    def test_cli_cleanup_failure_is_reported_after_fallback(self):
        cls = vault["WindowsEntries"]
        entries = object.__new__(cls)
        entries.names = [self.key + ".YDM", self.key + "-0.YDM"]
        present = {entries.names[1], "unrelated"}
        entries.present = present.__contains__
        entries.api = Mock()
        entries.api.CredDeleteW.side_effect = lambda name, *_: present.remove(name)
        with self.assertRaisesRegex(RuntimeError, "fallback cleanup"):
            entries.verify_removed()
        self.assertEqual(present, {"unrelated"})

    def test_requires_complete_cookie_and_basic(self):
        cookie = "test=" + secrets.token_hex(24) + "x" * 5000
        basic = "Basic " + base64.b64encode(secrets.token_bytes(32)).decode("ascii")
        direct = build_opener(ProxyHandler({}))
        with vault["protected_file"](b"fixture", basic, cookie) as (url, accepted):
            for auth, value, code in [("", cookie, 401), (basic, cookie[:-1], 403)]:
                req = Request(url, headers={"Authorization": auth, "Cookie": value})
                with self.assertRaises(HTTPError) as err:
                    direct.open(req, timeout=5)
                self.assertEqual(err.exception.code, code)
                err.exception.close()
                self.assertFalse(accepted.is_set())
            req = Request(url, headers={"Authorization": basic, "Cookie": cookie})
            with direct.open(req, timeout=5) as response:
                self.assertEqual(response.read(), b"fixture")
            self.assertTrue(accepted.wait(timeout=2))


if __name__ == "__main__":
    unittest.main()
