#!/usr/bin/env bash
# Run the whole test suite. Extra args go to `cargo test`.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test --workspace --locked "$@"
