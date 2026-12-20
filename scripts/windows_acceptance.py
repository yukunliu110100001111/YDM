#!/usr/bin/env python3
"""Rebundle verified x64 artifacts for the Windows-only NSIS acceptance run.

Requires an existing YDM build, Tauri CLI and 7-Zip. --previous accepts a
previous installer with its own sidecars or an older GNU preview directory
with SHA256SUMS.txt and --previous-version. No source tree or PE is modified.
"""
import argparse
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from local_install import extract, hashes, sha256
from package import ROOT, inspect

TRIPLE = "x86_64-pc-windows-gnu"
APP = "ydm-app.exe"
HOST = "ydm-native-host.exe"
LOADER = "WebView2Loader.dll"
RUNNER = "windows-nsis-acceptance.ps1"


def version(value):
    if not isinstance(value, str) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", value):
        raise ValueError(f"invalid installer version: {value}")
    return tuple(map(int, value.split(".")))


def plan(current, previous, different):
    now = version(current)
    if previous is not None and version(previous) > now:
        raise ValueError("the baseline cannot be newer than the candidate")
    if not previous or not different:
        return "repair", current, current
    if version(previous) < now:
        return "previous-version-upgrade", previous, current
    # Different builds of the same application version. Only the disposable
    # installer version is advanced. Never call this a released upgrade.
    major, minor, patch = now
    return "test-version-upgrade", previous, f"{major}.{minor}.{patch+1}"


def test_config(token, number):
    if not re.fullmatch(r"[0-9a-f]{16}", token):
        raise ValueError("invalid test identity")
    version(number)
    return {
        "productName": f"YDM Acceptance {token}",
        "identifier": f"app.ydm.acceptance.{token}",
        "version": number,
        "bundle": {
            "active": True, "targets": ["nsis"],
            "externalBin": ["binaries/ydm-native-host"],
            "publisher": f"YDM Tests {token}",
            "windows": {
                "webviewInstallMode": {"type": "skip"},
                "nsis": {"installMode": "currentUser", "compression": "zlib",
                         "installerHooks": "../../scripts/windows-acceptance.nsh"},
            },
        },
    }


def verify_files(root, files):
    if not {APP, HOST} <= files.keys() <= {APP, HOST, LOADER}:
        raise ValueError("invalid payload manifest")
    for name, digest in files.items():
        path = root / name
        if not path.is_file() or path.is_symlink() or sha256(path) != digest:
            raise ValueError(f"failed verification: {name}")


def payload(source, dest, preview_version=None):
    if source.is_dir():
        version(preview_version)
        entries = [line.split(None, 1) for line in (source / "SHA256SUMS.txt").read_text().splitlines()]
        files = {name: digest for digest, name in entries if name in (APP, HOST, LOADER)}
        verify_files(source, files)
        dest.mkdir()
        triple = next(line.split()[1] for line in subprocess.check_output(
            ["rustc", "-vV"], text=True).splitlines() if line.startswith("host: "))
        sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
        objcopy = Path(sysroot) / "lib/rustlib" / triple / "bin/rust-objcopy"
        for name in files:
            if name == LOADER:
                shutil.copyfile(source / name, dest / name)
            else:
                subprocess.run([objcopy, "--strip-debug", source / name, dest / name], check=True)
        return preview_version, hashes(dest)
    match = re.fullmatch(r"YDM(?: Desktop)?_([0-9.]+)_x64-setup\.exe", source.name)
    if not match:
        raise ValueError("expected an x64 YDM NSIS installer")
    metadata = json.loads(Path(str(source) + ".contents.json").read_text(encoding="utf-8"))
    digest = Path(str(source) + ".sha256").read_text(encoding="utf-8").split()[0]
    if digest != sha256(source) or digest != metadata["installer_sha256"]:
        raise ValueError("installer checksum mismatch")
    extract(source.resolve(), dest)
    verify_files(dest, metadata["files"])
    if hashes(dest) != metadata["files"]:
        raise ValueError("unexpected installer payload")
    return match[1], metadata["files"]


def stage(work):
    # Tauri generates temporary files, so only run it against a disposable copy.
    src = work / "src"
    names = subprocess.check_output(
        ["git", "ls-files", "-co", "--exclude-standard", "-z", "--",
         "Cargo.toml", "Cargo.lock", "app/package.json", "app/src-tauri", "cli", "engine",
         "native-host", "testserver", "scripts/windows-installer.nsh",
         "scripts/windows-acceptance.nsh"], cwd=ROOT).decode().split("\0")
    for name in names:
        if not name or not (ROOT / name).is_file():
            continue
        if (ROOT / name).is_symlink():
            raise ValueError("unexpected source link during staging")
        dest = src / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, dest)
    return src / "app"


def bundle(work, app, out, token, label, number, expected):
    config = test_config(token, number)
    tauri = app / "src-tauri"
    target = work / ("target-" + label)
    dest = target / TRIPLE / "debug"
    dest.mkdir(parents=True)
    for name in expected:
        shutil.copyfile(work / label / name, dest / name)
    (tauri / "binaries").mkdir(exist_ok=True)
    shutil.copyfile(dest / HOST, tauri / "binaries" / f"ydm-native-host-{TRIPLE}.exe")
    (tauri / "acceptance.json").write_text(json.dumps(config), encoding="utf-8")
    cli = ROOT / "app/node_modules/@tauri-apps/cli/tauri.js"
    env = dict(os.environ, CI="true", CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(target))
    for key in ("TAURI_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD", "TAURI_CONFIG"):
        env.pop(key, None)
    subprocess.run(["node", cli, "bundle", "--ci", "--debug", "--target", TRIPLE,
                    "--no-sign", "--no-binary-patching", "--config", "src-tauri/acceptance.json"],
                   cwd=app, env=env, check=True)
    script = (dest / "nsis/x64/installer.nsi").read_text(encoding="utf-8-sig")
    for name, value in (("PRODUCTNAME", config["productName"]), ("BUNDLEID", config["identifier"]),
                        ("MANUFACTURER", config["bundle"]["publisher"]), ("VERSION", number),
                        ("INSTALLMODE", "currentUser"), ("INSTALLWEBVIEW2MODE", "")):
        if f'!define {name} "{value}"' not in script:
            raise ValueError(f"unexpected NSIS definition {name}")
    if "windows-acceptance.nsh" not in script:
        raise ValueError("missing isolation hooks")
    archive, = (dest / "bundle/nsis").glob("*.exe")
    inspect(archive)
    content = json.loads(Path(str(archive) + ".contents.json").read_text(encoding="utf-8"))
    if content["files"] != expected:
        raise ValueError("test package payload changed")
    result = out / (label + ".exe")
    shutil.copyfile(archive, result)
    if sha256(result) != content["installer_sha256"]:
        raise ValueError("installer changed during copy")
    return {"name": result.name, "installer_version": number, **content}


def build(current, previous, previous_version, output):
    if output.exists():
        raise ValueError("choose a new output directory")
    token = secrets.token_hex(8)
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp).resolve()
        app = stage(work)
        candidate_version, candidate = payload(current, work / "current")
        prior_version, prior = (payload(previous, work / "previous", previous_version)
                                if previous else (None, None))
        mode, first_version, last_version = plan(
            candidate_version, prior_version, prior is not None and candidate[APP] != prior[APP])
        out = work / "out"
        out.mkdir()
        first = None
        if mode != "repair":
            first = bundle(work, app, out, token, "previous", first_version, prior)
        last = bundle(work, app, out, token, "current", last_version, candidate)
        manifest = {
            "schema": 1, "token": token, "mode": mode,
            "source_version": candidate_version, "prior_source_version": prior_version,
            "previous": first, "current": last,
        }
        (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        shutil.copyfile(ROOT / "scripts" / RUNNER, out / RUNNER)
        shutil.copytree(out, output)
        print("Manifest SHA256:", sha256(output / "manifest.json"))
        print("PowerShell SHA256:", sha256(output / RUNNER))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--current", required=True, type=Path)
    p.add_argument("--previous", type=Path)
    p.add_argument("--previous-version", help="source version of a previous preview directory")
    p.add_argument("--output", required=True, type=Path)
    args = p.parse_args()
    build(args.current, args.previous, args.previous_version, args.output)
