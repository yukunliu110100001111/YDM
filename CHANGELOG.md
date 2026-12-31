# Changelog

All notable changes to YDM are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/). While YDM is below 1.0, minor versions may contain breaking changes.

A detailed development log (in Chinese) is kept in [docs/CHANGELOG.md](docs/CHANGELOG.md).

## [Unreleased]

### Added

- Opt-in multi-interface routing for direct HTTP(S) ranges, per-adapter desktop statistics, CLI interface selection and a controlled throughput benchmark.
- Windows verification scripts for prebuilt binaries, disposable Credential Manager entries, isolated NSIS upgrades and a separate-account IDM comparison.
- OS-backed task logins, request headers and proxy passwords on macOS, Windows and Linux, with verified migration and recovery for missing credentials.
- NSIS and deb packaging, package content checks, guarded local upgrades and signed update checks.

- A desktop workspace with a Needs action view, compact rows, keyboard selection, transfer details and safe recovery options. A separate download preserves existing files even under the overwrite policy.
- Queue start and pause controls, per-queue concurrency, task moves, manual ordering, renaming and guarded deletion of empty custom queues.
- Windows x64 and Linux source builds, native paths and browser integration, platform clipboard readers, and Windows and Ubuntu CI jobs. See [platform coverage](docs/workspace.md).

### Fixed

- Fix the Windows network benchmark rejecting valid adapters when reading the Winsock interface index. Verify the selected interface and source address before and after connecting.

- Prevent mixed HTTP and media downloads after redirects, changed validators, missing segments and incorrect range responses. Interrupted HTTP ranges without a usable version now require a restart.
- Preserve replaced checkpoints, finished files and media workspaces. Check saved segment boundaries and respect cancellation during FFmpeg merges.
- Scope credentials and request headers to the intended site. Wait for a saved task before cancelling a browser download and keep failed batch items available for retry.
- Invalidate stale scheduled power actions after queue changes, check FTP restart support separately from file size and recover interrupted local upgrades.

- Resume now checks the final resource after redirects and refuses to mix saved bytes with newly appearing validators. New checkpoints store a digest of the final identity.
- Unix media downloads release their workspace lock even when a child process has temporarily inherited the file descriptor.
- Resume and removal now check file identity, reject multi-linked files and preserve unverifiable Windows partials. Stopping waits for pending writes from every segment.
- Direct HTTP and FTP resume files omit URL login details. Replacing a proxy endpoint cannot transfer a saved password to it.

- A replacement link is verified before confirmation and checked again before committing. Waking advances only pending retries. Task lists omit request headers and diagnostic URLs omit credentials and signed queries.
- Queue moves are transactional. Removed task and queue identifiers cannot be reused by stale operations.
- Browser takeover waits for an acknowledgement before cancelling the original download. Failed handoffs resume it. Non-GET and explicitly single-use requests stay in the browser.
- Filename handling accounts for Windows device names and bounds long extensions without looping.

- Desktop actions only affect visible selections. Removal confirmations identify affected tasks. Stale URL probes cannot override the latest file name or media choice, and browser refreshes use the newly captured headers.
- A scheduled power action requires successful work in an unchanged queue. YDM rechecks the plan and all pending downloads before the countdown expires.
- Resume preserves the overwrite setting. Verification happens before replacement, and an unverifiable replacement link leaves saved bytes intact.
- Removing history no longer clears another download's partial data. YDM checks file ownership and locks active partial files.
- Video downloads validate cached segments, resolve relative paths after redirects and protect existing output and merge files.
- The CLI reads task lists without re-queuing active tasks, waits for scheduled retries and reports failed batches. Low speed limits no longer prevent prompt cancellation.
- Restore missing macOS quarantine agent names while preserving system flags and event identifiers.

### Changed

- HTTP and FTP reuse write buffers. Unlimited transfers avoid a cancellation listener per chunk. The [loopback benchmark](docs/benchmarks.md) records timings and SHA-256 checks.

- Only one manager may edit or run a given database at once. Set a temporary proxy with `ydm task run --proxy URL`. Custom proxy settings on `task add` now produce an error.
- Building the workspace requires Rust 1.94 or later. No-replace publication requires hard-link support.

## [0.1.0] - 2026-12-13

The first public preview. The app is not signed or notarized yet, and has had little real-world use.

### Added

- **Download engine:** probing with `HEAD` and a `Range: bytes=0-0` fallback; 1 to 32 connections per file with positioned writes into one pre-allocated `.part` file; dynamic segmentation and slow-connection handling; per-host connection limits with back-off on `429`/`503`; global and per-download token-bucket speed limits; retries with exponential back-off; resume with `If-Range` validation after pauses, crashes and reboots; "refresh address" for expired links; file name conflict handling.
- **Tasks and queues** stored in SQLite, with crash recovery, multiple queues, categories by file type, duplicate detection, and "download again".
- **Video:** HLS and DASH (quality and audio track selection, AES-128, byte ranges, init segments), resumable per segment, merged with ffmpeg; optional yt-dlp integration; DRM detection that refuses protected content.
- **Advanced:** HTTP Basic and Digest login, system/HTTP/HTTPS/SOCKS5 proxies, MD5 and SHA-256 checks, FTP, batch templates such as `[001-120]`, scheduled queues with sleep, shut down or quit, a clipboard watcher, and a site grabber.
- **Desktop app** (Tauri 2 + React): main window with sidebar, virtualized list and per-connection segment bar; New Download dialog; settings; menu bar item with the total speed; notifications; drag and drop; keyboard shortcuts; English and Chinese; light and dark mode; macOS-style unified toolbar and sidebar vibrancy.
- **Browser integration:** Manifest V3 extension for Chrome, Edge, Brave, Chromium, Vivaldi and Firefox, with download takeover, Option-click bypass, context menus, a link picker, media detection and a "download this video" button; a native messaging host with automatic install and repair; a Safari extension.
- **macOS integration:** passwords in the Keychain, the quarantine flag on finished files, logs in `~/Library/Logs/YDM/`, auto-update from GitHub Releases (needs a signed release).
- **Packaging:** `scripts/bundle.sh` builds `YDM.app` and a DMG (universal or per architecture) with the native host inside; signing and notarization are supported through environment variables.
- **Releases on GitHub:** each version is published on the Releases page with the DMG, the `ydm` command line tool, the Chrome/Edge and Firefox extensions and the *YDM for Safari* app, plus SHA-256 checksums.
- **`ydm` CLI** with `download`, `probe`, `video`, `task`, `expand` and `grab`.
- **Testing:** a local test server with fault injection, integration tests for every engine feature, a Chromium end-to-end test for the extension, and CI on Apple Silicon and Intel macOS.
- Project documentation: README in English and Chinese, user guide, CLI reference, browser extension guide, architecture overview, contributing guide and security policy.

### Changed

- YDM is now released under the MIT License.

[Unreleased]: https://github.com/yukunliu110100001111/YDM/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/yukunliu110100001111/YDM/releases/tag/v0.1.0
