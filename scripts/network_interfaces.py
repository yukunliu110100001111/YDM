"""IPv4 interface snapshots and per-socket routing for the HTTPS experiment.

RX counts are cumulative bytes for all traffic on the interface. An adapter's
uid is for matching snapshots on this machine, not a persistent device ID.
"""

import ctypes as C
from dataclasses import dataclass
import ipaddress
import math
import os
from pathlib import Path
import socket
import struct
import sys


@dataclass(frozen=True)
class Adapter:
    index: int
    name: str
    address: str
    rx: int
    uid: str


# getifaddrs has the same leading fields on Darwin and Linux. The two
# platforms encode sockaddr.sa_family differently but sin_addr at offset 4.
class _IfAddr(C.Structure):
    pass


_IfAddr._fields_ = [
    ("next", C.POINTER(_IfAddr)), ("name", C.c_char_p),
    ("flags", C.c_uint), ("address", C.c_void_p),
    ("netmask", C.c_void_p), ("peer", C.c_void_p), ("data", C.c_void_p),
]


def _darwin_rx(libc, index, name):
    # CTL_NET, PF_LINK, NETLINK_GENERIC, IFMIB_IFDATA, index, IFDATA_GENERAL.
    # Darwin's route socket snapshot can truncate bytes to 32 bits even in
    # if_data64. The per-interface MIB provides the full counter.
    mib = (C.c_int * 6)(4, 18, 0, 2, index, 1)
    data = C.create_string_buffer(512)
    size = C.c_size_t(len(data))
    if libc.sysctl(mib, 6, data, C.byref(size), None, 0):
        raise OSError(C.get_errno(), "Cannot read interface statistics")
    # <net/if_mib.h> ifmibdata.ifmd_data at 52 and if_data64.ifi_ibytes at 64.
    if size.value < 124 or data.raw[:16].split(b"\0", 1)[0] != os.fsencode(name):
        raise OSError("Incomplete or stale interface statistics")
    return struct.unpack_from("=Q", data.raw, 116)[0]


def _unix_adapters():
    libc = C.CDLL(None, use_errno=True)
    darwin = sys.platform == "darwin"
    counters = {}
    first = C.POINTER(_IfAddr)()
    if libc.getifaddrs(C.byref(first)) != 0:
        raise OSError(C.get_errno(), "Cannot enumerate network interfaces")
    rows = []
    try:
        current = first
        while current:
            item = current.contents
            current = item.next
            # IFF_UP and IFF_RUNNING, excluding IFF_LOOPBACK.
            if not item.address or (item.flags & 0x49) != 0x41:
                continue
            prefix = C.string_at(item.address, 2)
            family = prefix[1] if darwin else int.from_bytes(prefix, sys.byteorder)
            if family != socket.AF_INET:
                continue
            name = os.fsdecode(item.name)
            if darwin:
                # Built-in, USB and wireless Ethernet ports are enN. In
                # particular, a VM's feth pair is not an independent uplink.
                if not name.startswith("en") or not name[2:].isdigit():
                    continue
            elif not Path("/sys/class/net", name, "device").exists():
                continue
            try:
                index = socket.if_nametoindex(name)
                if darwin and index not in counters:
                    counters[index] = _darwin_rx(libc, index, name)
                elif index not in counters:
                    path = Path("/sys/class/net", name, "statistics", "rx_bytes")
                    counters[index] = int(path.read_text(encoding="ascii"))
            except OSError:
                continue  # Detached interface or unavailable counters.
            if index in counters:
                address = socket.inet_ntoa(C.string_at(item.address + 4, 4))
                rows.append(Adapter(index, name, address, counters[index], f"{index}:{name}"))
    finally:
        libc.freeifaddrs(first)
    return rows


# IP Helper API. Use fixed-width Windows types, including 16-bit WCHAR,
# to keep the layouts testable on all hosts. SOCKADDR_INET is a 28-byte union.
_U32, _U64 = C.c_uint32, C.c_uint64


class _AddressRow(C.Structure):  # MIB_UNICASTIPADDRESS_ROW
    _fields_ = [
        ("address", C.c_ubyte * 28), ("luid", _U64), ("index", _U32),
        ("origins", _U32 * 2), ("lifetimes", _U32 * 2),
        ("prefix", C.c_ubyte), ("skip_source", C.c_ubyte),
        ("dad_state", _U32), ("scope", _U32), ("created", _U64),
    ]


class _AddressTable(C.Structure):
    _fields_ = [("count", _U32), ("first", _AddressRow)]


class _InterfaceRow(C.Structure):  # MIB_IF_ROW2
    _fields_ = [
        ("luid", _U64), ("index", _U32), ("guid", C.c_ubyte * 16),
        ("alias", C.c_uint16 * 257), ("description", C.c_uint16 * 257),
        ("physical_length", _U32), ("physical_addresses", C.c_ubyte * 64),
        ("mtu", _U32), ("kind", _U32), ("media_fields", _U32 * 5),
        ("flags", C.c_ubyte), ("status", _U32), ("admin", _U32),
        ("media_state", _U32), ("network_guid", C.c_ubyte * 16),
        ("connection", _U32), ("link_speeds", _U64 * 2),
        ("rx", _U64), ("other_counters", _U64 * 17),
    ]


def _windows_adapters():
    api = C.WinDLL("iphlpapi", use_last_error=True)
    api.GetUnicastIpAddressTable.argtypes = [C.c_ushort, C.POINTER(C.c_void_p)]
    api.GetIfEntry2.argtypes = [C.POINTER(_InterfaceRow)]
    api.FreeMibTable.argtypes = [C.c_void_p]
    api.FreeMibTable.restype = None
    ptr = C.c_void_p()
    error = api.GetUnicastIpAddressTable(socket.AF_INET, C.byref(ptr))
    if error:
        raise OSError(error, "Cannot enumerate IPv4 addresses")
    rows = []
    try:
        count = _U32.from_address(ptr.value).value
        addresses = (_AddressRow * count).from_address(ptr.value + _AddressTable.first.offset)
        for addr in addresses:
            if addr.skip_source or addr.dad_state != 4:  # IpDadStatePreferred
                continue
            row = _InterfaceRow(luid=addr.luid)
            if api.GetIfEntry2(C.byref(row)) or row.index != addr.index:
                continue
            if row.status != 1 or row.kind == 24:  # IfOperStatusUp, IF_TYPE_SOFTWARE_LOOPBACK
                continue
            if not (row.flags & 1) or row.kind == 131:  # HardwareInterface, IF_TYPE_TUNNEL
                continue
            name = bytes(row.alias).decode("utf-16-le").split("\0", 1)[0]
            address = socket.inet_ntoa(bytes(addr.address[4:8]))
            rows.append(Adapter(row.index, name, address, row.rx, f"{row.luid:016x}"))
    finally:
        api.FreeMibTable(ptr)
    return rows


def adapters() -> list[Adapter]:
    """One usable IPv4 source per up interface, even on a shared subnet."""
    if sys.platform == "win32":
        rows = _windows_adapters()
    elif sys.platform in ("darwin", "linux"):
        rows = _unix_adapters()
    else:
        raise OSError("Unsupported network interface API")
    selected = {}
    for row in rows:
        ip = ipaddress.IPv4Address(row.address)
        if (row.index <= 0 or not row.name or ip.is_loopback or ip.is_link_local
                or ip.is_unspecified or ip.is_multicast or ip.is_reserved):
            continue
        selected.setdefault(row.index, row)
    return [selected[index] for index in sorted(selected)]


def _require_current(adapter):
    if not any((row.index, row.uid, row.name, row.address) ==
               (adapter.index, adapter.uid, adapter.name, adapter.address)
               for row in adapters()):
        raise OSError("Selected network interface or address is no longer available")


def _bind(sock, adapter):
    if sys.platform == "win32":
        # Winsock expects the IP_UNICAST_IF index in network order on set.
        sock.setsockopt(socket.IPPROTO_IP, 31, struct.pack("!I", adapter.index))
    elif sys.platform == "darwin":
        sock.setsockopt(socket.IPPROTO_IP, 25, adapter.index)  # IP_BOUND_IF
    elif sys.platform == "linux":
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_BINDTODEVICE,
                        os.fsencode(adapter.name) + b"\0")
    else:
        raise OSError("Unsupported network interface binding")
    sock.bind((adapter.address, 0))


def _verify(sock, adapter):
    if sys.platform == "win32":
        # Winsock returns the same index in host order on get.
        index, = struct.unpack("=I", sock.getsockopt(socket.IPPROTO_IP, 31, 4))
    elif sys.platform == "darwin":
        index = sock.getsockopt(socket.IPPROTO_IP, 25)
    elif sys.platform == "linux":
        device = sock.getsockopt(socket.SOL_SOCKET, socket.SO_BINDTODEVICE, 16)
        name = os.fsdecode(device.rstrip(b"\0"))
        if name != adapter.name:
            raise OSError("Selected network device changed")
        index = socket.if_nametoindex(name)
    else:
        raise OSError("Unsupported network interface binding")
    if index != adapter.index or sock.getsockname()[0] != adapter.address:
        raise OSError("Network interface or source address mismatch")


def open_bound(adapter: Adapter, destination: tuple[str, int], timeout: float) -> socket.socket:
    """Connect to a numeric IPv4 endpoint on exactly the selected interface.

    On success the caller owns the socket. Permission errors, routing failures
    and interface changes never cause a retry over the default route.
    """
    host, port = destination
    if not isinstance(host, str) or str(ipaddress.IPv4Address(host)) != host:
        raise ValueError("A numeric IPv4 address is required")
    if type(port) is not int or not 1 <= port <= 65535:
        raise ValueError("Invalid TCP port")
    if not math.isfinite(timeout) or timeout <= 0:
        raise ValueError("A positive finite timeout is required")
    _require_current(adapter)
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        sock.settimeout(timeout)
        _bind(sock, adapter)
        _verify(sock, adapter)
        sock.connect((host, port))
        _verify(sock, adapter)
        _require_current(adapter)
        return sock
    except BaseException:
        sock.close()
        raise
