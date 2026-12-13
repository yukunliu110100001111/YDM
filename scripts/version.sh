#!/usr/bin/env bash
# YDM's version number lives in several files. This script prints it, checks
# that every file agrees, or sets a new one everywhere.
#
#   ./scripts/version.sh                 # print the version (from Cargo.toml)
#   ./scripts/version.sh --check [X.Y.Z] # every file has the same version (and it is X.Y.Z)
#   ./scripts/version.sh X.Y.Z           # set X.Y.Z everywhere
set -euo pipefail
cd "$(dirname "$0")/.."

json_files=(
  app/src-tauri/tauri.conf.json
  app/package.json
  extension/manifest.json
  extension/manifest.firefox.json
  extension/manifest.safari.json
)
crates=(ydm-engine ydm-cli ydm-native-host ydm-app testserver)

cargo_version() { perl -ne 'if (/^version = "([^"]*)"/) { print "$1\n"; exit }' Cargo.toml; }
# The first "version" key of a JSON file (the package's own version).
json_version() { perl -0ne 'print "$1\n" if /"version": "([^"]*)"/' "$1"; }
lock_version() { perl -0ne 'print "$1\n" if /\nname = "\Q'"$1"'\E"\nversion = "([^"]*)"/' Cargo.lock; }
# package-lock.json repeats the app's version for the root package.
npm_lock_versions() {
  perl -0ne 'while (/"name": "ydm-app",\s*"version": "([^"]*)"/g) { print "$1\n" }' app/package-lock.json
}

check() {
  local want="${1:-$(cargo_version)}" bad=0 f v c
  report() { # file found
    if [[ "$2" != "$want" ]]; then
      echo "version.sh: $1 has '${2:-<none>}', expected '$want'" >&2
      bad=1
    fi
  }
  report Cargo.toml "$(cargo_version)"
  for f in "${json_files[@]}"; do report "$f" "$(json_version "$f")"; done
  for c in "${crates[@]}"; do report "Cargo.lock ($c)" "$(lock_version "$c")"; done
  while read -r v; do report app/package-lock.json "$v"; done < <(npm_lock_versions)
  [[ $bad == 0 ]] && echo "version $want"
  return $bad
}

set_version() {
  local new="$1" f c
  # Browser extension manifests only take plain numbers, so no "-beta.1".
  [[ "$new" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
    echo "version.sh: '$new' is not a version like 1.2.3" >&2
    exit 1
  }
  NEW="$new" perl -pi -e 's/^version = "[^"]*"/version = "$ENV{NEW}"/ if !$done && /^version = / && ($done = 1)' Cargo.toml
  for f in "${json_files[@]}"; do
    NEW="$new" perl -0pi -e 's/"version": "[^"]*"/"version": "$ENV{NEW}"/' "$f"
  done
  for c in "${crates[@]}"; do
    NEW="$new" C="$c" perl -0pi -e 's/(\nname = "\Q$ENV{C}\E"\nversion = ")[^"]*"/$1$ENV{NEW}"/' Cargo.lock
  done
  NEW="$new" perl -0pi -e 's/("name": "ydm-app",\s*"version": ")[^"]*"/$1$ENV{NEW}"/g' app/package-lock.json
  check "$new"
}

case "${1:-}" in
  "") cargo_version ;;
  --check) check "${2:-}" ;;
  -h | --help) sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//' ;;
  *) set_version "$1" ;;
esac
