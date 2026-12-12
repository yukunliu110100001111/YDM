#!/usr/bin/env bash
# Build YDM.app and a DMG (macOS only). The browser native-messaging host is
# bundled next to the app executable (YDM.app/Contents/MacOS/ydm-native-host).
#
#   ./scripts/bundle.sh               # this Mac's architecture
#   ./scripts/bundle.sh --universal   # Apple Silicon + Intel in one binary
#
# Unsigned unless signing variables are set (see docs/release.md):
# APPLE_SIGNING_IDENTITY, and for notarization APPLE_ID + APPLE_PASSWORD +
# APPLE_TEAM_ID (or APPLE_API_KEY + APPLE_API_ISSUER + APPLE_API_KEY_PATH).
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname)" != "Darwin" ]]; then
  echo "bundle.sh: DMG packaging needs macOS" >&2
  exit 1
fi

universal=0
[[ "${1:-}" == "--universal" ]] && universal=1

bin=app/src-tauri/binaries
mkdir -p "$bin"
args=(--config src-tauri/tauri.bundle.json)
# Updater artifacts (.app.tar.gz + .sig, latest.json) need the signing key.
if [[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
  args+=(--config src-tauri/tauri.updater.json)
fi
if [[ $universal == 1 ]]; then
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  for t in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release -p ydm-native-host --target "$t"
    # tauri-build checks the per-architecture name while compiling each slice.
    cp "target/$t/release/ydm-native-host" "$bin/ydm-native-host-$t"
  done
  lipo -create -output "$bin/ydm-native-host-universal-apple-darwin" \
    target/aarch64-apple-darwin/release/ydm-native-host \
    target/x86_64-apple-darwin/release/ydm-native-host
  args+=(--target universal-apple-darwin)
else
  triple="$(rustc -vV | sed -n 's/^host: //p')"
  cargo build --release -p ydm-native-host
  cp target/release/ydm-native-host "$bin/ydm-native-host-$triple"
fi

./scripts/extension.sh
cd app
[[ -d node_modules ]] || npm ci
npx tauri build "${args[@]}"
echo
echo "Bundles:"
find ../target -maxdepth 6 -path '*/release/bundle/*' \( -name '*.dmg' -o -name '*.app' \) -print
