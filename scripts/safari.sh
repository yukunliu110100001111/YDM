#!/usr/bin/env bash
# Build "YDM for Safari" (macOS, needs Xcode): converts extension/dist/safari
# into a Safari Web Extension Xcode project, puts in our native handler
# (safari/SafariWebExtensionHandler.swift) and sandbox entitlement, builds it.
#
#   ./scripts/safari.sh            # unsigned build (enable "Allow unsigned
#                                  # extensions" in Safari's Develop menu)
#   TEAM_ID=XXXXXXXXXX ./scripts/safari.sh   # signed with your team
#
# Output: target/safari/build/Build/Products/Release/YDM for Safari.app
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname)" != "Darwin" ]]; then
  echo "safari.sh: needs macOS with Xcode" >&2
  exit 1
fi

./scripts/extension.sh
out=target/safari
rm -rf "$out"
mkdir -p "$out"
xcrun safari-web-extension-converter extension/dist/safari \
  --project-location "$out" \
  --app-name "YDM for Safari" \
  --bundle-identifier app.ydm.desktop.safari \
  --swift --macos-only --copy-resources --no-open --no-prompt --force

proj_dir="$out/YDM for Safari"
handler=$(find "$proj_dir" -name SafariWebExtensionHandler.swift | head -1)
[[ -n "$handler" ]] || { echo "converter output not found" >&2; exit 1; }
cp safari/SafariWebExtensionHandler.swift "$handler"

# The extension's entitlements (the app's file has no "Extension" in its path).
ent=$(find "$proj_dir" -name '*.entitlements' -path '*Extension*' | head -1)
[[ -n "$ent" ]] || { echo "extension entitlements not found" >&2; exit 1; }
pb=/usr/libexec/PlistBuddy
key=com.apple.security.temporary-exception.files.home-relative-path.read-write
$pb -c "Delete :$key" "$ent" 2>/dev/null || true
$pb -c "Add :$key array" "$ent"
$pb -c "Add :$key:0 string /Library/Application Support/YDM/" "$ent"
echo "entitlements: $ent"; $pb -c Print "$ent"

project=$(find "$proj_dir" -maxdepth 1 -name '*.xcodeproj' | head -1)
scheme=$(xcodebuild -list -project "$project" | awk '/Schemes:/{f=1;next} f&&NF{gsub(/^ +/,"");print;exit}')
sign=(CODE_SIGNING_ALLOWED=NO)
if [[ -n "${TEAM_ID:-}" ]]; then
  sign=(DEVELOPMENT_TEAM="$TEAM_ID" CODE_SIGN_STYLE=Automatic)
fi
xcodebuild -project "$project" -scheme "$scheme" -configuration Release \
  -derivedDataPath "$out/build" "${sign[@]}" build
find "$out/build/Build/Products/Release" -maxdepth 1 -name '*.app' -print
