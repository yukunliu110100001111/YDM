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
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import uuid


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


def hashes(root):
    result = {}
    for path in root.rglob("*"):
        if path.is_symlink() or getattr(path, "is_junction", lambda: False)():
            raise ValueError(f"unexpected link in program: {path}")
        if path.is_file() and path != root / "receipt.json":
            result[path.relative_to(root).as_posix()] = sha256(path)
    return result


def verify_tree(root, expected):
    if hashes(root) != expected:
        raise ValueError("installed SHA256 hashes do not match the verified package")


def existing_install(prefix):
    current = prefix / "current"
    if prefix.is_symlink() or current.is_symlink():
        raise ValueError("installation path may not be a symlink")
    if not prefix.exists() or not any(prefix.iterdir()):
        return False
    if not (current / "receipt.json").is_file() or any(
        p.name != "current" and not p.name.startswith("previous-") for p in prefix.iterdir()
    ):
        raise ValueError("choose a new directory separate from the YDM data library")
    receipt = json.loads((current / "receipt.json").read_text(encoding="utf-8"))
    if receipt.get("owner") != "app.ydm.desktop" or not receipt.get("hashes"):
        raise ValueError("unrecognized installation")
    verify_tree(current, receipt["hashes"])
    return True


def install(archive, digest, prefix=None, key=None, signature=None, apply=False):
    if archive.suffix.lower() != suffix() or sha256(archive) != digest.lower():
        raise ValueError("wrong platform or SHA256 mismatch")
    if not apply:
        return None
    if not (prefix and key and signature):
        raise ValueError("--apply requires --prefix, --public-key and --signature")
    upgrade = existing_install(prefix)
    verify_signature(archive, key, signature)
    prefix.mkdir(mode=0o700, parents=True, exist_ok=True)
    current = prefix / "current"
    previous = prefix / ("previous-" + uuid.uuid4().hex) if upgrade else None
    with tempfile.TemporaryDirectory(dir=prefix) as work:
        stage = Path(work) / "stage"
        stage.mkdir()
        package = stage / ("installer" + suffix())
        sig = stage / "installer.sig"
        shutil.copyfile(archive, package)
        shutil.copyfile(signature, sig)
        if sha256(package) != digest.lower():
            raise ValueError("package changed during staging")
        verify_signature(package, key, sig)
        extract(package, stage / "program")
        expected = hashes(stage)
        if expected[package.name] != digest.lower():
            raise ValueError("package changed during extraction")
        receipt = {"owner": "app.ydm.desktop", "hashes": expected}
        (stage / "receipt.json").write_text(json.dumps(receipt, indent=2), encoding="utf-8")
        if previous:
            current.rename(previous)
        try:
            stage.rename(current)
            verify_tree(current, expected)
        except Exception:
            if current.exists() and not stage.exists():
                current.rename(stage)
            if previous:
                previous.rename(current)
            raise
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
