#!/usr/bin/env bash
# Everything CI runs: format check, clippy, tests.
set -euo pipefail
cd "$(dirname "$0")"
./fmt.sh --check
./lint.sh
./test.sh
echo "All checks passed."
