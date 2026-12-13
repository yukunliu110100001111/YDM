#!/usr/bin/env bash
# Print the GitHub Release notes for a version: download table, install steps
# for the unsigned build, then that version's section of CHANGELOG.md.
#
#   ./scripts/release-notes.sh 0.1.0 > notes.md
#
# The file names match what .github/workflows/release.yml uploads.
set -euo pipefail
cd "$(dirname "$0")/.."

v="${1:?usage: release-notes.sh X.Y.Z}"
repo="https://github.com/yukunliu110100001111/YDM"
docs="$repo/blob/v$v"

# Everything under "## [X.Y.Z]" up to the next version heading or link list.
changes="$(awk -v head="## [$v]" '
  index($0, head) == 1 { on = 1; next }
  on && (/^## \[/ || /^\[[^]]+\]: /) { exit }
  on { print }
' CHANGELOG.md)"
if [[ -z "${changes//[[:space:]]/}" ]]; then
  echo "release-notes.sh: CHANGELOG.md has no '## [$v]' section" >&2
  exit 1
fi

cat <<EOF
> **Early preview, not signed.** This build is not signed with an Apple Developer ID or notarized, so macOS blocks the first launch until you allow it (see below). It does not update itself: new versions appear on this Releases page. 中文安装说明见 [README_zh-CN.md]($docs/README_zh-CN.md#安装)。

## Downloads

| File | What it is |
|------|------------|
| \`YDM_${v}_universal.dmg\` | The app, for Apple Silicon and Intel Macs with macOS 13 or later. Open it and drag YDM to Applications. |
| \`ydm-${v}-macos-universal.tar.gz\` | The \`ydm\` command line tool. |
| \`ydm-chrome-${v}.zip\` | Browser extension for Chrome, Edge, Brave, Chromium and Vivaldi. |
| \`ydm-firefox-${v}.zip\` | Browser extension for Firefox. |
| \`YDM-for-Safari-${v}.zip\` | The *YDM for Safari* app, which carries the Safari extension. |
| \`SHA256SUMS.txt\` | SHA-256 checksums of the files above. |

## Open the unsigned app the first time

- **macOS 15 Sequoia and later:** open YDM once and dismiss the warning. Then go to **System Settings → Privacy & Security**, scroll down to the message about YDM, click **Open Anyway** and confirm with your password.
- **macOS 13 and 14:** Control-click (or right-click) YDM in Applications, choose **Open**, then click **Open** in the dialog.
- If macOS says the app "is damaged and can't be opened", remove the quarantine flag and open it again: \`xattr -dr com.apple.quarantine /Applications/YDM.app\`

## Install the browser extension

The extension is not in the browser stores yet. Install YDM and open it once first, then:

- **Chrome, Edge, Brave, Chromium, Vivaldi:** unzip \`ydm-chrome-${v}.zip\` into a folder you keep, because the browser loads the extension from there. Open \`chrome://extensions\` (\`edge://extensions\` in Edge), turn on **Developer mode**, click **Load unpacked** and choose that folder.
- **Firefox:** open \`about:debugging#/runtime/this-firefox\`, click **Load Temporary Add-on…** and choose \`ydm-firefox-${v}.zip\`. Then, in \`about:addons\`, allow YDM to access your data for all websites. Firefox removes temporary add-ons when it quits, until the extension is signed by Mozilla.
- **Safari:** unzip \`YDM-for-Safari-${v}.zip\`, move *YDM for Safari* to Applications and open it once (the same way as YDM above). In Safari, turn on **Settings → Advanced → Show features for web developers**, tick **Settings → Developer → Allow unsigned extensions** (Safari clears it every time it quits), then turn on YDM in **Settings → Extensions**.

More help: [browser extension guide]($docs/docs/browser-extension.md).

## Command line tool

\`\`\`sh
tar -xzf ydm-${v}-macos-universal.tar.gz
xattr -d com.apple.quarantine ydm 2>/dev/null   # if a browser downloaded the archive
sudo mv ydm /usr/local/bin/
ydm --version
\`\`\`

See the [CLI reference]($docs/docs/cli.md).

## What's in this release
$changes

Documentation: [README]($docs/README.md) · [user guide]($docs/docs/user-guide.md) · [changelog]($docs/CHANGELOG.md)
EOF
