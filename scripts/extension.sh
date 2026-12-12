#!/usr/bin/env bash
# Browser extension: unit/static tests, then build dist/chrome and
# dist/firefox. Pass --e2e to also run the Chromium end-to-end test
# (Linux + Playwright; builds the native host first).
set -euo pipefail
cd "$(dirname "$0")/../extension"
node --test test/*.test.js
./build.sh
if [[ "${1:-}" == "--e2e" ]]; then
  cargo build -p ydm-native-host
  node e2e/chromium.cjs
fi
