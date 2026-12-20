"""Fixture-only tests. No host interfaces or network access required."""

import ctypes as C
from dataclasses import replace
from pathlib import Path
import runpy
import socket
import struct
import unittest
from unittest.mock import Mock, patch


network = runpy.run_path(str(Path(__file__).with_name("network_interfaces.py")))
Adapter = network["Adapter"]
open_bound = network["open_bound"]
link = Adapter(17, "test0", "192.0.2.1", 2**40, "uid0")
target = ("198.51.100.1", 443)


class InterfaceTests(unittest.TestCase):
    def test_aliases_are_not_paths_and_shared_subnet_is_not_deduplicated(self):
        second = Adapter(18, "test1", "192.0.2.2", 7, "uid1")
        rows = [second, link, replace(link, address="192.0.2.3")]
        for i, address in enumerate(["127.0.0.1", "169.254.1.1", "0.0.0.0", "224.1.2.3"]):
            rows.append(replace(link, index=20 + i, address=address))
        with patch("sys.platform", "linux"), patch.dict(open_bound.__globals__,
                {"_unix_adapters": lambda: rows}):
            self.assertEqual(network["adapters"](), [link, second])

    def test_darwin_interface_counter_is_64_bit(self):
        libc = Mock()

        def sysctl(mib, length, data, size, *_):
            self.assertEqual(tuple(mib), (4, 18, 0, 2, 17, 1))
            data[:5] = b"test0"
            struct.pack_into("=Q", data, 116, 2**50 + 123)
            size._obj.value = 180
            return 0

        libc.sysctl.side_effect = sysctl
        self.assertEqual(network["_darwin_rx"](libc, 17, "test0"), 2**50 + 123)
        with self.assertRaises(OSError):
            network["_darwin_rx"](libc, 17, "stale")

    def test_windows_ip_helper_layout_and_filter(self):
        addr, row = network["_AddressRow"], network["_InterfaceRow"]
        self.assertEqual((C.sizeof(addr), C.sizeof(row), row.rx.offset), (80, 1352, 1208))
        table = network["_AddressTable"]()
        table.count = 1
        table.first.luid = 91
        table.first.index = 17
        table.first.dad_state = 4
        table.first.address[4:8] = socket.inet_aton(link.address)
        api = Mock()

        def addresses(family, output):
            self.assertEqual(family, socket.AF_INET)
            output._obj.value = C.addressof(table)
            return 0

        def interface(output):
            value = output._obj
            self.assertEqual(value.luid, 91)
            value.kind, value.flags, value.status, value.index = 6, 1, 1, 17
            value.alias[:5] = [ord(c) for c in link.name]
            value.rx = link.rx
            return 0

        api.GetUnicastIpAddressTable.side_effect = addresses
        api.GetIfEntry2.side_effect = interface
        with patch.object(C, "WinDLL", return_value=api, create=True):
            self.assertEqual(network["_windows_adapters"](), [replace(link, uid=f"{91:016x}")])
            table.first.skip_source = 1
            self.assertEqual(network["_windows_adapters"](), [])
            self.assertEqual(api.FreeMibTable.call_count, 2)

    def exercise(self, platform, sock, snapshots=None):
        rows = Mock(side_effect=snapshots or [[link], [replace(link, rx=link.rx + 1)]])
        with patch("sys.platform", platform), patch.dict(open_bound.__globals__, {"adapters": rows}), \
                patch.object(socket, "socket", return_value=sock), \
                patch.object(socket, "SO_BINDTODEVICE", 25, create=True), \
                patch.object(socket, "if_nametoindex", return_value=17):
            return open_bound(link, target, 4)

    def test_strict_bind_before_connect(self):
        for platform, level, opt, value in [
            ("darwin", socket.IPPROTO_IP, 25, 17),
            ("win32", socket.IPPROTO_IP, 31, b"\x00\x00\x00\x11"),
            ("linux", socket.SOL_SOCKET, 25, b"test0\0"),
        ]:
            sock = Mock()
            sock.getsockopt.return_value = value
            sock.getsockname.return_value = (link.address, 1234)
            self.assertIs(self.exercise(platform, sock), sock)
            sock.setsockopt.assert_called_once_with(level, opt, value)
            sock.bind.assert_called_once_with((link.address, 0))
            sock.connect.assert_called_once_with(target)
            self.assertEqual([call[0] for call in sock.method_calls],
                             ["settimeout", "setsockopt", "bind", "getsockopt",
                              "getsockname", "connect", "getsockopt", "getsockname"])
            sock.close.assert_not_called()

    def test_failed_checks_close_without_a_default_route_retry(self):
        for case in ["permission", "index", "source", "timeout", "detached"]:
            sock = Mock()
            sock.getsockopt.return_value = 18 if case == "index" else 17
            sock.getsockname.return_value = ("192.0.2.5" if case == "source" else link.address, 1)
            if case == "permission":
                sock.setsockopt.side_effect = PermissionError()
            if case == "timeout":
                sock.connect.side_effect = TimeoutError()
            with self.assertRaises(OSError):
                self.exercise("darwin", sock, [[link], []] if case == "detached" else None)
            sock.close.assert_called_once()
            self.assertEqual(sock.connect.call_count, int(case in ("timeout", "detached")))

    def test_stale_snapshot_and_invalid_targets_do_not_connect(self):
        with patch.object(socket, "socket") as create, patch.dict(
                open_bound.__globals__, {"adapters": lambda: [replace(link, uid="new")]}):
            with self.assertRaises(OSError):
                open_bound(link, target, 1)
            for value in ["example.test", "127.1", "::1", "010.0.0.1"]:
                with self.assertRaises(ValueError):
                    open_bound(link, (value, 443), 1)
            create.assert_not_called()


if __name__ == "__main__":
    unittest.main()
