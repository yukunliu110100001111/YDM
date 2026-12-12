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
pbxproj=$(find "$proj_dir" -maxdepth 2 -name project.pbxproj | head -1)
[[ -n "$pbxproj" ]] || { echo "converter output not found" >&2; exit 1; }
# The converter treats --bundle-identifier as a prefix for the extension
# only and derives the app's id from its name; Xcode then refuses the build
# because the extension id must start with the app id. Pin both.
python3 - "$pbxproj" <<'PY'
import re, sys
path = sys.argv[1]
text = open(path).read()
def fix(m):
    value = m.group(2).strip('"')
    new = "app.ydm.desktop.safari.Extension" if value.endswith(".Extension") else "app.ydm.desktop.safari"
    return f'{m.group(1)}"{new}";'
text, n = re.subn(r'(PRODUCT_BUNDLE_IDENTIFIER = )("?[^;\n]*"?);', fix, text)
open(path, "w").write(text)
print(f"bundle identifiers pinned in {n} configurations")
PY
handler=$(find "$proj_dir" -name SafariWebExtensionHandler.swift | head -1)
[[ -n "$handler" ]] || { echo "converter output not found" >&2; exit 1; }
cp safari/SafariWebExtensionHandler.swift "$handler"

# The extension's entitlements. Older Xcode templates ship a
# "<name> Extension.entitlements" next to the handler; newer ones use the
# ENABLE_APP_SANDBOX build setting and no file, so then we create one and
# point the extension target's CODE_SIGN_ENTITLEMENTS at it.
ext_dir=$(dirname "$handler")
ent=$(find "$ext_dir" -maxdepth 1 -name '*.entitlements' | head -1)
if [[ -z "$ent" ]]; then
  ent="$ext_dir/Extension.entitlements"
  cat >"$ent" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.security.app-sandbox</key>
	<true/>
</dict>
</plist>
PLIST
  rel="${ent#"$proj_dir"/}"
  python3 - "$pbxproj" "$rel" <<'PY'
import re, sys
path, rel = sys.argv[1], sys.argv[2]
text = open(path).read()
# Extension build configurations carry the ".Extension" bundle id.
pat = re.compile(r'(\n(\s*)PRODUCT_BUNDLE_IDENTIFIER = "?[^;\n]*\.Extension"?;)')
text, n = pat.subn(lambda m: f'{m.group(1)}\n{m.group(2)}CODE_SIGN_ENTITLEMENTS = "{rel}";', text)
if n == 0:
    sys.exit("extension target not found in project.pbxproj")
open(path, "w").write(text)
print(f"CODE_SIGN_ENTITLEMENTS set in {n} configurations")
PY
fi
pb=/usr/libexec/PlistBuddy
key=com.apple.security.temporary-exception.files.home-relative-path.read-write
$pb -c "Delete :$key" "$ent" 2>/dev/null || true
$pb -c "Add :$key array" "$ent"
$pb -c "Add :$key:0 string /Library/Application Support/YDM/" "$ent"
echo "entitlements: $ent"; $pb -c Print "$ent"

project=$(find "$proj_dir" -maxdepth 1 -name '*.xcodeproj' | head -1)
# The converter's template targets an old macOS; the handler uses
# NSWorkspace.OpenConfiguration (10.15+) and the extension needs Safari 16.4,
# which runs on macOS 12 and later.
sed -i '' -E 's/MACOSX_DEPLOYMENT_TARGET = [0-9.]+;/MACOSX_DEPLOYMENT_TARGET = 12.0;/' "$project/project.pbxproj"
scheme=$(xcodebuild -list -project "$project" | awk '/Schemes:/{f=1;next} f&&NF{gsub(/^ +/,"");print;exit}')
sign=(CODE_SIGNING_ALLOWED=NO)
if [[ -n "${TEAM_ID:-}" ]]; then
  sign=(DEVELOPMENT_TEAM="$TEAM_ID" CODE_SIGN_STYLE=Automatic)
fi
xcodebuild -project "$project" -scheme "$scheme" -configuration Release \
  -derivedDataPath "$out/build" MACOSX_DEPLOYMENT_TARGET=12.0 "${sign[@]}" build
find "$out/build/Build/Products/Release" -maxdepth 1 -name '*.app' -print
