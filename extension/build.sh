#!/usr/bin/env bash
# Build unpacked extensions into dist/chrome (Chrome, Edge, Brave, Chromium)
# dist/firefox and dist/safari (input for scripts/safari.sh), plus .zip
# files if `zip` is installed.
set -euo pipefail
cd "$(dirname "$0")"
rm -rf dist
for target in chrome firefox safari; do
  out="dist/$target"
  mkdir -p "$out"
  cp -R src icons _locales "$out/"
  if [ "$target" = firefox ]; then
    cp manifest.firefox.json "$out/manifest.json"
  elif [ "$target" = safari ]; then
    cp manifest.safari.json "$out/manifest.json"
  else
    cp manifest.json "$out/manifest.json"
  fi
  if command -v zip >/dev/null; then
    (cd "$out" && zip -qr "../ydm-$target.zip" .)
  fi
done
echo "built: $(ls -d dist/*)"
