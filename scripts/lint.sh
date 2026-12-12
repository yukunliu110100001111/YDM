#!/usr/bin/env bash
# Run clippy on every crate and target; any warning fails.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo clippy --workspace --all-targets --locked -- -D warnings
