#!/usr/bin/env python3
"""Build a native unsigned package, inspect its contents and emit SHA256 sidecars.

Run on the target OS: python3 scripts/package.py [--debug]
macOS universal DMG: python3 scripts/package.py --universal
"""
import argparse
import hashlib
import json
import mmap
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
import local_install as installer

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "app"
TAURI = APP / "src-tauri"


def verify_main(source, suffix, packaged_hash):
    # Tauri temporarily labels its executable with the specific bundle type
    # and restores the original file after packaging. No other changes are expected.
    if installer.sha256(source) == packaged_hash:
        return
    label = b"__TAURI_BUNDLE_TYPE_VAR_"
    marker = {".exe": b"NSS", ".deb": b"DEB"}[suffix]
    with source.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
        index = data.find(label + b"UNK")
        if index != -1:
            with memoryview(data) as view:
                digest = hashlib.sha256(view[:index])
                digest.update(label + marker)
                digest.update(view[index + len(label) + 3:])
            if digest.hexdigest() == packaged_hash:
                return
    raise ValueError("the packaged application differs from the built executable")


def inspect(archive, host=None):
    """For trusted, locally built packages. Never execute an extracted installer."""
    digest = installer.sha256(archive)
    with tempfile.TemporaryDirectory() as work:
        program = Path(work) / "program"
        installer.extract(archive.resolve(), program)
        files = installer.hashes(program)
        if host is not None and archive.suffix != ".dmg":
            if files.get(host.name) != installer.sha256(host):
                raise ValueError("the host in the package differs from the built host")
            main = host.with_name("ydm-app" + host.suffix)
            verify_main(main, archive.suffix, files[main.name])
            loader = host.with_name("WebView2Loader.dll")
            if archive.suffix == ".exe" and loader.exists() and files.get(loader.name) != installer.sha256(loader):
                raise ValueError("missing or changed WebView2 loader")
    if installer.sha256(archive) != digest:
        raise ValueError("package changed during inspection")
    archive.with_name(archive.name + ".sha256").write_text(
        f"{digest}  {archive.name}\n", encoding="utf-8")
    archive.with_name(archive.name + ".contents.json").write_text(
        json.dumps({"installer_sha256": digest, "files": files}, indent=2) + "\n", encoding="utf-8")
    print(f"{digest}  {archive}")


def build(debug=False, universal=False):
    if universal and (sys.platform != "darwin" or debug):
        raise ValueError("--universal requires a macOS release build")
    env = os.environ.copy()
    for name in ("TAURI_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
                 "APPLE_SIGNING_IDENTITY", "APPLE_CERTIFICATE", "YDM_UPDATER_PUBKEY"):
        env.pop(name, None)
    if universal:
        env.pop("CARGO_TARGET_DIR", None)  # bundle.sh uses the workspace target
    target = (ROOT / env.get("CARGO_TARGET_DIR", "target")).resolve()
    env["CARGO_TARGET_DIR"] = str(target)
    profile = "debug" if debug else "release"
    kind = {"linux": "deb", "win32": "nsis", "darwin": "dmg"}[sys.platform]
    out = (target / "universal-apple-darwin" if universal else target) / profile
    folder = out / "bundle" / kind
    pattern = "*" + installer.suffix()
    before = {p: p.stat().st_mtime_ns for p in folder.glob(pattern)}
    if universal:
        subprocess.run(["bash", "scripts/bundle.sh", "--universal"], cwd=ROOT, env=env, check=True)
        host = None
    else:
        info = subprocess.check_output(["rustc", "-vV"], text=True)
        triple = next(line.split()[1] for line in info.splitlines() if line.startswith("host: "))
        ext = ".exe" if sys.platform == "win32" else ""
        subprocess.run(["cargo", "build", "--locked", "-p", "ydm-native-host"]
                       + ([] if debug else ["--release"]), cwd=ROOT, env=env, check=True)
        host = out / ("ydm-native-host" + ext)
        sidecars = TAURI / "binaries"
        sidecars.mkdir(exist_ok=True)
        shutil.copy2(host, sidecars / ("ydm-native-host-" + triple + ext))
        npm = "npm.cmd" if sys.platform == "win32" else "npm"
        if not (APP / "node_modules/@tauri-apps/cli").is_dir():
            subprocess.run([npm, "ci"], cwd=APP, env=env, check=True)
        subprocess.run([npm, "run", "tauri", "--", "build", "--ci", "--no-sign",
                        "--config", "src-tauri/tauri.bundle.json"] +
                       (["--debug"] if debug else []) + ["--", "--locked"],
                       cwd=APP, env=env, check=True)
    produced = [p for p in folder.glob(pattern) if before.get(p) != p.stat().st_mtime_ns]
    if len(produced) != 1:
        raise ValueError(f"expected a newly built {kind} package in {folder}, got {produced}")
    inspect(produced[0], host)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--debug", action="store_true")
    parser.add_argument("--universal", action="store_true")
    parser.add_argument("--inspect", type=Path, help="inspect a trusted local build without rebuilding")
    options = parser.parse_args()
    try:
        if options.inspect:
            inspect(options.inspect)
        else:
            build(options.debug, options.universal)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
