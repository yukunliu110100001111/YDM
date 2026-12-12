#!/usr/bin/env bash
# Install, test and build the desktop app's frontend (app/dist is needed to
# compile the Tauri crate).
set -euo pipefail
cd "$(dirname "$0")/../app"
if [[ ! -d node_modules ]]; then
  npm ci
fi
npm test
npm run build
