#!/usr/bin/env bash
# Format all Rust code. Pass --check to verify without modifying files.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "${1:-}" == "--check" ]]; then
  cargo fmt --all -- --check
else
  cargo fmt --all
fi
