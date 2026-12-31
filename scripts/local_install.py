#!/usr/bin/env python3
"""Verify a native package or deploy it to a dedicated user-owned directory.

Without --apply this checks SHA256 only. Applying requires an independently
trusted Tauri public key and detached signature (base64 minisign format), plus
minisign on PATH. It never runs the installer, registers a browser, escalates
privileges or migrates user data. Close YDM first. For rollback, run the same
command with the retained installer, signature and previous trusted digest.
"""
import argparse
import base64
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import uuid

OWNER = "app.ydm.desktop"
PENDING = re.compile(r"\.ydm-switch-([0-9a-f]{32})-([0-9a-f]{64})")


def suffix():
    return {"darwin": ".dmg", "win32": ".exe", "linux": ".deb"}[sys.platform]


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify_signature(archive, key, signature):
    if not key or not signature:
        raise ValueError("--apply requires --public-key and --signature")
    with tempfile.TemporaryDirectory() as work:
        pub = Path(work) / "key.pub"
        sig = Path(work) / "package.minisig"
        for source, target in [(key, pub), (signature, sig)]:
            decoded = base64.b64decode(source.read_bytes().strip(), validate=True)
            if not decoded.startswith(b"untrusted comment:") or b"\n" not in decoded:
                raise ValueError("invalid Tauri public key or signature")
            target.write_bytes(decoded)
        subprocess.run(["minisign", "-V", "-p", pub, "-x", sig, "-m", archive], check=True)


def binaries(root, kind):
    """The host is discovered beside the desktop executable on every platform."""
    folder = root / "Contents/MacOS" if kind == ".dmg" else root
    ext = ".exe" if kind == ".exe" else ""
    files = [folder / (name + ext) for name in ("ydm-app", "ydm-native-host")]
    for path in files:
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise ValueError(f"missing or invalid packaged binary: {path}")
        if kind != ".exe" and not os.access(path, os.X_OK):
            raise ValueError(f"not executable: {path}")
    return files


def extract(archive, dest):
    """Extract only the YDM program into a new staging directory."""
    kind = archive.suffix.lower()
    dest.mkdir()
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)
        if kind == ".dmg":
            mount = tmp / "mount"
            subprocess.run(["hdiutil", "attach", "-readonly", "-nobrowse",
                            "-mountpoint", mount, archive], check=True)
            try:
                app = dest / "YDM.app"
                subprocess.run(["ditto", mount / "YDM.app", app], check=True)
                binaries(app, kind)
            finally:
                subprocess.run(["hdiutil", "detach", mount], check=True)
            return
        if kind == ".deb":
            subprocess.run(["dpkg-deb", "--extract", archive, tmp], check=True)
            folder = tmp / "usr/bin"
        elif kind == ".exe":
            tool = shutil.which("7z") or shutil.which("7zz")
            if not tool:
                raise ValueError("7-Zip is required to inspect NSIS installers")
            subprocess.run([tool, "x", "-y", "-o" + str(tmp), archive,
                            "ydm-app.exe", "ydm-native-host.exe", "WebView2Loader.dll"], check=True)
            folder = tmp
            # GNU builds import the loader dynamically. MSVC may link it statically.
            if (folder / "WebView2Loader.dll").is_file():
                shutil.copy2(folder / "WebView2Loader.dll", dest / "WebView2Loader.dll")
        else:
            raise ValueError("unsupported installer")
        for binary in binaries(folder, kind):
            shutil.copy2(binary, dest / binary.name)
        binaries(dest, kind)


def linked(path):
    if path.is_symlink():
        return True
    if os.name == "nt" and path.exists():
        return bool(path.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)
    return False


def hashes(root):
    result = {}
    for path in root.rglob("*"):
        if linked(path) or not (path.is_dir() or path.is_file()):
            raise ValueError(f"unexpected link in program: {path}")
        if path.is_file() and path != root / "receipt.json":
            result[path.relative_to(root).as_posix()] = sha256(path)
    return result


def verify_tree(root, expected):
    if hashes(root) != expected:
        raise ValueError("installed SHA256 hashes do not match the verified package")


def check_install(root, key=None, receipt_digest=None):
    """A pending tree is eligible for recovery only after a fresh signed extraction."""
    package = root / ("installer" + suffix())
    receipt = root / "receipt.json"
    required = {package.name, "installer.sig", "program", receipt.name}
    if (linked(root) or not root.is_dir() or {p.name for p in root.iterdir()} != required
            or any(linked(p) for p in root.iterdir())
            or not all(p.is_file() for p in (receipt, package, root / "installer.sig"))
            or not (root / "program").is_dir()):
        raise ValueError("unrecognized installation layout")
    raw = receipt.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    if receipt_digest and digest != receipt_digest:
        raise ValueError("changed switch record")
    info = json.loads(raw)
    if not isinstance(info, dict) or info.get("owner") != OWNER or not info.get("hashes"):
        raise ValueError("unrecognized installation")
    verify_tree(root, info["hashes"])
    if key is not None:
        verify_signature(package, key, root / "installer.sig")
        with tempfile.TemporaryDirectory() as tmp:
            program = Path(tmp) / "program"
            extract(package, program)
            # Include a possible program/receipt.json in the comparison.
            actual = {name: value for name, value in info["hashes"].items()
                      if name.startswith("program/")}
            if not actual or hashes(Path(tmp)) != actual:
                raise ValueError("program does not match the signed installer")
    return digest


def move_tree(source, target, identity):
    """Do not replace an existing directory or move a substituted source."""
    if (not os.path.samestat(identity, source.lstat()) or linked(source)
            or os.path.lexists(target)):
        raise ValueError("installation directory changed during switch")
    source.rename(target)


def layout(prefix):
    """Never guess which archived version or abandoned work directory to adopt."""
    if linked(prefix) or not prefix.name or prefix.name == "..":
        raise ValueError("choose a dedicated installation directory without links")
    pending = None
    if not prefix.exists():
        return None
    for path in prefix.iterdir():
        if linked(path) or not path.is_dir():
            raise ValueError("unexpected file or link in installation directory")
        if path.name == "current" or re.fullmatch(r"previous-[0-9a-f]{32}", path.name):
            continue
        if pending is not None or not PENDING.fullmatch(path.name):
            raise ValueError("unrecognized or ambiguous installation directory")
        pending = path
    if not pending and not (prefix / "current").exists() and any(prefix.iterdir()):
        raise ValueError("missing current version with no verified switch record")
    return pending


def existing_install(prefix):
    if layout(prefix):
        raise ValueError("interrupted switch requires signature verification with --apply")
    current = prefix / "current"
    if not current.exists():
        return False
    check_install(current)
    return True


@contextmanager
def writer(prefix):
    """Keep the lock inode stable across crashes, renames and competing writers."""
    lock = prefix.with_name("." + prefix.name + ".ydm-install.lock")
    if linked(lock) or (lock.exists() and not lock.is_file()):
        raise ValueError("invalid installation lock")
    fd = os.open(lock, os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0), 0o600)
    try:
        info = os.fstat(fd)
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size != 0
                or not os.path.samestat(info, lock.lstat())):
            raise ValueError("invalid installation lock")
        try:
            if os.name == "nt":
                import msvcrt
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as exc:
            raise ValueError("another installation is running or locking is unavailable") from exc
        yield
    finally:
        os.close(fd)


def recover(prefix, pending, key):
    """The atomic current -> pending rename doubles as the switch record."""
    uid, digest = PENDING.fullmatch(pending.name).groups()
    previous = prefix / ("previous-" + uid)
    if previous.exists():
        raise ValueError("conflicting switch record")
    prior = pending.lstat()
    check_install(pending, key, digest)
    current = prefix / "current"
    if not current.exists():
        move_tree(pending, current, prior)
        return None
    # Both renames completed but the final check or archival was interrupted.
    check_install(current, key)
    move_tree(pending, previous, prior)
    return previous


def install(archive, digest, prefix=None, key=None, signature=None, apply=False):
    if archive.suffix.lower() != suffix() or sha256(archive) != digest.lower():
        raise ValueError("wrong platform or SHA256 mismatch")
    if not apply:
        return None
    if not (prefix and key and signature):
        raise ValueError("--apply requires --prefix, --public-key and --signature")
    verify_signature(archive, key, signature)
    layout(prefix)
    prefix.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with writer(prefix):
        prefix.mkdir(mode=0o700, exist_ok=True)
        pending = layout(prefix)
        if pending:
            previous = recover(prefix, pending, key)
            if previous and sha256(prefix / "current" / ("installer" + suffix())) == digest.lower():
                return previous
        return deploy(archive, digest.lower(), prefix, key, signature)


def deploy(archive, digest, prefix, key, signature):
    current = prefix / "current"
    directory = prefix.lstat()
    uid = uuid.uuid4().hex
    previous = pending = None
    if current.exists():
        prior = current.lstat()
        receipt_digest = check_install(current, key)
        previous = prefix / ("previous-" + uid)
        pending = prefix / (".ydm-switch-" + uid + "-" + receipt_digest)
        if previous.exists() or pending.exists():
            raise ValueError("installation archive already exists")
    # A killed extractor must not leave an unowned directory inside prefix.
    with tempfile.TemporaryDirectory(dir=prefix.parent, prefix=".ydm-stage-") as work:
        if Path(work).stat().st_dev != prefix.stat().st_dev:
            raise ValueError("installation and staging must be on the same filesystem")
        stage = Path(work) / "stage"
        stage.mkdir()
        package = stage / ("installer" + suffix())
        sig = stage / "installer.sig"
        shutil.copyfile(archive, package)
        shutil.copyfile(signature, sig)
        if sha256(package) != digest:
            raise ValueError("package changed during staging")
        verify_signature(package, key, sig)
        extract(package, stage / "program")
        expected = hashes(stage)
        if expected[package.name] != digest:
            raise ValueError("package changed during extraction")
        receipt = {"owner": OWNER, "hashes": expected}
        (stage / "receipt.json").write_text(json.dumps(receipt, indent=2), encoding="utf-8")
        staged = stage.stat()
        if not os.path.samestat(directory, prefix.lstat()) or layout(prefix):
            raise ValueError("installation directory changed during staging")
        if pending:
            move_tree(current, pending, prior)
        try:
            move_tree(stage, current, staged)
            verify_tree(current, expected)
        except Exception:
            if (current.exists() and not stage.exists()
                    and os.path.samestat(staged, current.lstat())):
                move_tree(current, stage, staged)
            if pending and not current.exists():
                move_tree(pending, current, prior)
            raise
        if pending:
            move_tree(pending, previous, prior)
    return previous


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--sha256", required=True, help="independently trusted SHA256")
    parser.add_argument("--prefix", type=Path)
    parser.add_argument("--public-key", type=Path)
    parser.add_argument("--signature", type=Path)
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    prior = install(args.archive, args.sha256, args.prefix, args.public_key, args.signature, args.apply)
    if not args.apply:
        print("SHA256 verified. No installation requested.")
    else:
        print("Verified local installation:", args.prefix / "current/program")
        if prior:
            print("Previous package and installer.sig retained in:", prior)
            print("Previous SHA256:", sha256(prior / ("installer" + suffix())))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))
