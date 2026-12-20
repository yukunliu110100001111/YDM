#!/usr/bin/env bash
# Linux only. Start a private bus and a disposable keyring. Never unlock
# the desktop keyring or use a user's YDM data, downloads or browser profile.
set -euo pipefail
[[ $(uname -s) == Linux ]] || { echo "Requires Linux" >&2; exit 2; }
cd "$(dirname "$0")/.."
bin=$(cd "${1:-target/debug}" && pwd)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export HOME=$scratch XDG_RUNTIME_DIR=$scratch/run XDG_DATA_HOME=$scratch/data
export XDG_CONFIG_HOME=$scratch/config XDG_CACHE_HOME=$scratch/cache
export YDM_DATA_DIR=$scratch/YDM
unset DBUS_SESSION_BUS_ADDRESS GNOME_KEYRING_CONTROL YDM_DB YDM_PASSWORD
mkdir -m 700 "$XDG_RUNTIME_DIR"
dbus-run-session -- bash -s -- "$bin" <<'GUEST'
set -eu
printf '%s' disposable | gnome-keyring-daemon --unlock --components=secrets > /dev/null
YDM_DISPOSABLE_BUS=1 python3 -I scripts/vault-smoke.py "$1"
GUEST
