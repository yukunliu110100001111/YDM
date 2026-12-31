<div align="center">

<img src="app/src-tauri/icons/128x128@2x.png" width="128" height="128" alt="YDM icon">

# YDM

**A multi-connection download manager for macOS, Windows and Linux.**

Multi-connection downloads · resume after crashes, sleep and reboots · browser takeover · HLS/DASH video · queues and schedules

[![CI](https://github.com/yukunliu110100001111/YDM/actions/workflows/ci.yml/badge.svg)](https://github.com/yukunliu110100001111/YDM/actions/workflows/ci.yml)
![macOS 13+](https://img.shields.io/badge/macOS-13%2B-blue)
![Apple Silicon and Intel](https://img.shields.io/badge/arch-Apple%20Silicon%20%7C%20Intel-lightgrey)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)
![Status: early preview](https://img.shields.io/badge/status-early%20preview-orange)
[![Latest release](https://img.shields.io/github/v/release/yukunliu110100001111/YDM?include_prereleases&label=release)](https://github.com/yukunliu110100001111/YDM/releases)

**English** · [简体中文](README_zh-CN.md)

</div>

<p align="center">
  <img src="docs/images/workspace-en.png" alt="YDM main window: download list, queues and link recovery" width="860">
</p>

> [!WARNING]
> **The published 0.1.0 preview is an unsigned macOS build.** This branch includes an unreleased workspace and recovery flow. We tested the desktop app on Ubuntu ARM64 and cross-built the Windows x64 binaries. Windows runtime testing is still pending. See [source builds and platform coverage](docs/workspace.md).

## Why YDM?

YDM brings transfer progress, recovery and queue controls into one workspace.

- **Multiple network adapters.** On this branch, opt in under Settings → Network with direct connections. Eligible HTTP(S) downloads can use several available IPv4 networks. Check per-adapter speeds and traffic shares in the details panel. Metered data charges may apply. See [measurements and limitations](docs/multipath.md).
- **Faster downloads from throttled servers.** YDM opens several connections to one file and splits the work between them on the fly, like IDM and `aria2c -x16`. With a 1 MB/s per-connection limit, 8 connections reach about 8 MB/s ([benchmarks](docs/benchmarks.md)).
- **Recover interrupted downloads.** YDM saves progress about once a second. With range support and a matching version, it can continue after a crash or reboot. An expired link can be replaced after verification.
- **Works with your browser.** The YDM extension for Chrome, Edge, Brave, Firefox and Safari hands downloads to YDM, together with the cookies and headers the site expects.
- **Mac first.** A Rust engine and a small Tauri app (no Electron), with a unified toolbar, sidebar vibrancy, dark mode, the menu bar and notifications.

## Features

**Download engine**
- 1 to 32 connections per file (8 by default), written straight into one pre-allocated file. There are no chunk files to join afterwards.
- Dynamic segmentation: a connection that finishes early takes over half of the largest remaining piece. Slow connections are detected and reconnected.
- Per-server connection limits with automatic back-off on `429`/`503`, and retries with exponential back-off for timeouts, resets and `5xx` errors.
- HTTP resume requires byte ranges and a strong ETag or a valid Last-Modified date. Without a validator, YDM uses one response and keeps interrupted range data until you explicitly restart. A refreshed address must match the original origin, path, size and strong ETag to reuse partial data. If verification fails, the partial download stays on disk.
- Resume respects the original overwrite choice. Verification runs before replacement. Saving a new file without overwriting requires a filesystem with hard-link support.
- Global and per-download speed limits that you can change while a download runs.
- Proxies (system settings, HTTP, HTTPS, SOCKS5), HTTP Basic and Digest login, FTP, and MD5 or SHA-256 checks of the finished file.
- Finished files get the macOS quarantine flag with their source address, just like files downloaded by Safari, so Gatekeeper still checks them.

**Video**
- HLS (`.m3u8`) and DASH (`.mpd`): pick the quality and audio track, download segments in parallel, decrypt standard AES-128, resume by segment and merge with ffmpeg without re-encoding.
- Optional [yt-dlp](https://github.com/yt-dlp/yt-dlp) integration for video sites. YDM asks yt-dlp for the real addresses and downloads them itself.
- A "Download this video" button on web video players. DRM-protected video (Widevine, FairPlay, PlayReady) is never downloaded. See [the DRM policy](docs/video.md).

**Organizing**
- Categories by file type, each with its own folder (editable rules), and queues with independent concurrency, manual ordering and task moves.
- **Needs action** groups expired links and failures without pending retries. Verify a replacement link or save a separate download while keeping the original progress.
- Scheduled queues (start and stop times, days of the week), with quit on completion. Sleep and shutdown are available on macOS.
- Batch downloads from templates such as `https://example.com/img[001-120].jpg`.
- A site grabber that collects every `zip`, `pdf` and so on from a page, an optional clipboard watcher, and duplicate detection.

**Browser integration**
- Takes over downloads by file type, size and site rules. Hold **Option** while clicking to let the browser download instead.
- Context menu items: "Download link with YDM", "Download this media with YDM" and "Download all links on the page with YDM…" (opens a picker).
- The toolbar popup shows media found on the current page.

**App**
- English and Simplified Chinese, light and dark mode, the menu bar total speed with Pause All, notifications, and keyboard shortcuts for common actions.
- A per-connection progress bar that shows the segments splitting in real time.

<p align="center">
  <img src="docs/images/new-download.png" alt="New Download dialog with file size, resume support, category, connections and queue" width="420">
  &nbsp;
  <img src="docs/images/queue-en.png" alt="YDM in dark mode" width="420">
</p>

<sub>The workspace and queue screenshots show this branch with sample downloads.</sub>

## Install

Requirements: macOS 13 Ventura or later, on Apple Silicon or Intel.

### 1. Get the app

Download `YDM_<version>_universal.dmg` from the [Releases page](https://github.com/yukunliu110100001111/YDM/releases). It runs on Apple Silicon and Intel. Open the DMG and drag **YDM** to **Applications**.

Releases are marked *Pre-release* while they are unsigned. You can also [build YDM yourself](#build-from-source), or take a development build of the latest `main`: the **YDM-dmg** artifact of a [successful CI run](https://github.com/yukunliu110100001111/YDM/actions/workflows/ci.yml?query=branch%3Amain+is%3Asuccess) (you need to be signed in to GitHub; artifacts expire after 90 days).

### 2. Open the unsigned app the first time

The app is not signed with an Apple Developer ID or notarized yet, so macOS blocks the first launch.

- **macOS 15 Sequoia and later:** open YDM once and dismiss the warning. Then go to **System Settings → Privacy & Security**, scroll down to the message about YDM and click **Open Anyway**, then confirm with your password.
- **macOS 13 and 14:** Control-click (or right-click) YDM in Applications, choose **Open**, then click **Open** in the dialog.

If macOS says the app "is damaged and can't be opened", that is Gatekeeper reacting to the missing signature on a downloaded file. Remove the quarantine flag and open it again:

```sh
xattr -dr com.apple.quarantine /Applications/YDM.app
```

You only need to do this once per version. Only do it for a build you downloaded from this repository's Releases page or CI, or built yourself.

### 3. Install the browser extension (optional)

The extension is not in the browser stores yet, so it is installed by hand. Each [release](https://github.com/yukunliu110100001111/YDM/releases) has the extension files:

- **Chrome, Edge, Brave, Chromium, Vivaldi:** unzip `ydm-chrome-<version>.zip` into a folder you keep (the browser loads the extension from there). Open `chrome://extensions` (`edge://extensions` in Edge), turn on **Developer mode**, click **Load unpacked** and choose that folder.
- **Firefox:** open `about:debugging#/runtime/this-firefox`, click **Load Temporary Add-on** and choose `ydm-firefox-<version>.zip`. Then, in `about:addons`, allow YDM to **run on all sites** (otherwise it cannot pass cookies). Temporary add-ons are removed when Firefox quits, until the extension is signed by Mozilla.
- **Safari:** unzip `YDM-for-Safari-<version>.zip`, move *YDM for Safari* to Applications and open it once, then allow unsigned extensions in Safari. See [Browser extension → Safari](docs/browser-extension.md#safari).

You can also build the extension from the repository with `./extension/build.sh` (see [docs/browser-extension.md](docs/browser-extension.md#install)).

Start YDM once. It registers itself with every installed browser. If a browser cannot reach YDM, open **YDM → Settings → Browser → Repair browser integration**. All the details are in [docs/browser-extension.md](docs/browser-extension.md).

### Optional tools

- **ffmpeg** to save HLS/DASH video: `brew install ffmpeg`
- **yt-dlp** for video sites: `brew install yt-dlp`, then turn it on in **Settings → Video**

## Quick start

1. Press **⌘N** (or the **+** button), paste a link and click **Download**. You can also drag links onto the window, or copy a link and press **⌘V** in the list.
2. Select a download to see each connection's progress at the bottom. Use **Space** to pause or resume, **Return** to open a finished file and **⌘R** to show it in Finder.
3. With the extension installed, click download links as usual. YDM shows its New Download dialog instead of the browser's download bar.

The [user guide](docs/user-guide.md) covers queues, schedules, video, batch downloads, settings and shortcuts.

## Command line

The `ydm` command uses the same engine as the app. It is handy for scripts, servers and debugging.

Each release has a universal macOS binary (`ydm-<version>-macos-universal.tar.gz`); see the [CLI reference](docs/cli.md#install). Or build it from a clone:

```sh
cargo install --path cli          # installs `ydm` into ~/.cargo/bin

ydm download 'https://example.com/big.iso' -n 16 -d ~/Downloads   # Ctrl-C pauses; run it again to resume
ydm probe 'https://example.com/big.iso'                            # size, resume support, file name
ydm video 'https://example.com/master.m3u8' --list                 # list qualities, then -q <id>
ydm expand 'https://example.com/img[001-120].jpg'                  # print a batch template
ydm grab 'https://example.com/downloads/' -e zip,pdf --depth 1     # find files on a page
```

See the [CLI reference](docs/cli.md) for every command, including persistent tasks and queues (`ydm task …`).

## Build from source

You need:

- macOS 13+ with the Xcode Command Line Tools (`xcode-select --install`). Building the Safari extension needs the full Xcode.
- [Rust](https://rustup.rs) 1.94 or later
- [Node.js](https://nodejs.org) 22 (for the app's interface)

```sh
git clone https://github.com/yukunliu110100001111/YDM.git
cd YDM

./scripts/check.sh            # formatting, clippy and all Rust tests (what CI runs)
./scripts/frontend.sh         # install and test the React interface, then build it into app/dist
cd app && npx tauri dev       # run the app in development mode

./scripts/bundle.sh           # build YDM.app and a DMG for this Mac (--universal for both architectures)
```

See [Windows and Linux source builds](docs/workspace.md#source-builds) for the other desktop targets. The macOS signing and release process is in [docs/release.md](docs/release.md).

## How it works

```mermaid
flowchart LR
    ext["Browser extension<br/>(Chrome, Edge, Firefox)"] -- native messaging --> host["ydm-native-host"]
    safari["YDM for Safari"] -- Unix socket --> app
    host -- Unix socket --> app["YDM.app<br/>(Tauri 2 + React)"]
    cli["ydm CLI"] --> engine
    app --> engine["engine (Rust)<br/>downloads, tasks, video"]
    engine --> db[("SQLite")]
    engine --> disk["files on disk"]
    engine -. merge .-> ffmpeg["ffmpeg / yt-dlp"]
```

| Directory | What it is |
|-----------|------------|
| [`engine/`](engine) | The download engine (`ydm-engine`): probing, segmented downloads, resume, tasks and queues, video, proxies, FTP and more. No UI code. |
| [`cli/`](cli) | The `ydm` command line tool. |
| [`app/`](app) | The desktop app: Tauri 2 backend in `app/src-tauri`, React and TypeScript interface in `app/src`. |
| [`native-host/`](native-host) | The small program browsers start to pass messages to YDM. |
| [`extension/`](extension) | The Manifest V3 browser extension for Chrome, Firefox and Safari. |
| [`safari/`](safari) | Swift glue for the Safari extension. |
| [`testserver/`](testserver) | A local HTTP, FTP and SOCKS5 server that simulates throttling, dropped connections, expired links and more for the tests. |

Read [docs/architecture.md](docs/architecture.md) for the details.

## FAQ

**Is it safe to install an unsigned app?**
Signing proves who built an app; it does not make the code safe by itself. YDM's code is all here, and GitHub Actions builds the release files from it in public (see [the release workflow](.github/workflows/release.yml)); each release lists SHA-256 checksums. If you'd rather not trust a prebuilt binary, build it yourself. A signed and notarized release is planned once a Developer ID is set up.

**Does YDM collect any data?**
No. There is no telemetry, analytics or account. The only network requests YDM makes on its own are the optional update check against this repository's GitHub Releases, which you can turn off in Settings.

**How is it different from Motrix, Free Download Manager or Downie?**
They are all good tools. Motrix is a cross-platform Electron front end for aria2, Free Download Manager is a cross-platform manager that also handles BitTorrent, and Downie is a paid Mac app focused on video sites. YDM aims to be the IDM experience on the Mac: a native-feeling app built on its own Rust engine with dynamic segmentation, tight browser takeover with cookies, link refresh for expired downloads, and queues and schedules. It does not do BitTorrent.

**Will YDM download from streaming services with DRM?**
No, and it never will. DRM-protected streams are detected and refused. YDM does not bypass paywalls or access controls either.

**Where are my data and logs?**
Tasks and settings are in `~/Library/Application Support/YDM/` and logs in `~/Library/Logs/YDM/`. Source builds store task passwords, request headers and proxy passwords in Keychain, Windows Credential Manager or Linux Secret Service. Keep the task library and backups private because URLs can contain access tokens. See [migration and recovery](docs/platforms.md).

**Does it work on Windows or Linux?**
The Linux desktop has been tested on Ubuntu ARM64. The Windows desktop, host and CLI cross-build for x64. Source builds support NSIS and deb packages. Windows runtime testing is pending. See [install and upgrade coverage](docs/platforms.md).

## Documentation

- [User guide](docs/user-guide.md): everything in the app
- [Browser extension](docs/browser-extension.md): installing and troubleshooting the extension
- [CLI reference](docs/cli.md)
- [Architecture](docs/architecture.md): how the pieces fit together
- [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)
- In-depth notes in Chinese: [video](docs/video.md), [advanced features](docs/advanced.md), [browser protocol](docs/browser-integration.md), [release process](docs/release.md), [benchmarks](docs/benchmarks.md)

## Contributing

Issues and pull requests are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first. It explains the project layout, the checks CI runs and a few house rules (for example, every engine feature needs an integration test against the local test server).

## License

YDM is released under the [MIT License](LICENSE).
