#!/usr/bin/env bash
# Everything CI runs: frontend and extension test+build, format check, clippy, tests.
set -euo pipefail
cd "$(dirname "$0")"
./frontend.sh
./extension.sh
./fmt.sh --check
./lint.sh
./test.sh
echo "All checks passed."
