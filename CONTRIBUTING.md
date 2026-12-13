# Contributing to YDM

Thanks for your interest in YDM! Bug reports, ideas, documentation fixes and code are all welcome. This page explains how to get set up and what a good pull request looks like.

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Ways to help

- **Try it on your Mac and report problems.** YDM has had little real-world use so far, so reports from real machines, browsers and websites are the most valuable contribution right now. Use the [bug report form](https://github.com/yukunliu110100001111/YDM/issues/new?template=bug_report.yml).
- **Suggest features** with the [feature request form](https://github.com/yukunliu110100001111/YDM/issues/new?template=feature_request.yml). Please check the [out of scope](#out-of-scope) list first.
- **Improve the docs or translations.** The interface texts are in `app/src/i18n.ts`, `app/src-tauri/src/i18n.rs` and `extension/_locales/`.
- **Fix bugs or build features.** For anything bigger than a small fix, please open an issue first so we can agree on the approach.

Found a security problem? Please don't open a public issue; see [SECURITY.md](SECURITY.md).

## Development setup

You need:

- [Rust](https://rustup.rs) 1.85 or later (stable), with `rustfmt` and `clippy`
- [Node.js](https://nodejs.org) 22
- For the desktop app: macOS 13+ with the Xcode Command Line Tools (`xcode-select --install`). The Safari extension needs the full Xcode.
- Optional: `ffmpeg` (video merge tests), `aria2c` (benchmarks), `yt-dlp`

The engine, CLI, native host, test server and extension can be built and tested on Linux (`cargo test -p ydm-engine` and so on). Building the whole workspace there, including the app crate, needs the WebKitGTK development packages that Tauri requires on Linux. The app's Keychain, updater and Swift code only compile on macOS, so changes there are checked by CI.

```sh
git clone https://github.com/yukunliu110100001111/YDM.git
cd YDM

./scripts/check.sh            # what CI runs: cargo fmt --check, clippy -D warnings, all Rust tests
./scripts/frontend.sh         # npm ci + Vitest + Vite build (the app crate needs app/dist to compile)
./scripts/extension.sh        # extension unit tests + build extension/dist/*
cd app && npx tauri dev       # run the app (macOS)
```

Useful commands while working:

```sh
./scripts/fmt.sh                             # format everything (--check to only check)
./scripts/lint.sh                            # clippy for the whole workspace
cargo test -p ydm-engine --test download     # one test file of one crate
cargo run -p testserver -- --port 8080       # the test server, for trying things by hand
cargo run -p ydm-cli -- download 'http://127.0.0.1:8080/file?size=64M&rate=1M' -n 8 -d /tmp
./scripts/extension.sh --e2e                 # Chromium end-to-end test (Linux)
```

[docs/architecture.md](docs/architecture.md) explains how the pieces fit together, and the [CLI reference](docs/cli.md) lists everything the test server and `ydm` can do.

## Project rules

These keep the code base reliable. CI and reviews check them.

**Rust**
- Edition 2024, default `cargo fmt` style, and **zero clippy warnings** (`-D warnings`).
- **No `unsafe`.** The workspace forbids it. If you think you really need it, open an issue first.
- In `engine`, fallible I/O and network code must not use `unwrap()` or `expect()` (clippy denies them outside tests). Return an `engine::Error`, and make sure it is classified correctly as retryable or not.
- The engine must never read a whole file into memory. Stream, and use positioned writes.
- Downloads use HTTP/1.1 only (`http1_only`), so that each segment is one connection.
- Log with `tracing`, not `println!` (the CLI's own output excepted).

**Dependencies**
- Versions go in the root `Cargo.toml` under `[workspace.dependencies]`; crates use `name.workspace = true`.
- Please don't add or replace dependencies (Rust or npm) without discussing it in an issue first. Keeping the dependency tree small is a goal.

**Tests**
- Every engine feature needs an **integration test against `testserver`**, comparing results by SHA-256. `testserver::content` can produce the expected bytes for any `(seed, offset)` range, and the server has query parameters for most failure modes (see `testserver/src/lib.rs`). If you need a new failure mode, add it to the test server.
- If a test fails, fix the code. Don't delete the test or loosen its assertion. If you believe a test is wrong, explain why in the pull request.
- Interface logic gets Vitest tests (`app/src/*.test.ts`); extension logic gets `node --test` tests (`extension/test/`).

**Browser integration**
- The extension ID comes from the `key` in `extension/manifest.json` and must match `CHROME_EXTENSION_ID` in `native-host/src/install.rs`. A test checks this.
- `PROTOCOL_VERSION` exists in both the native host (Rust) and `extension/src/rules.js`. Change both together, and keep older messages working where you can.
- Every extension text needs both an English and a Chinese translation (a test checks this).

**User-visible changes**
- Update the docs that describe the behavior: the [user guide](docs/user-guide.md), [CLI reference](docs/cli.md) or [browser extension guide](docs/browser-extension.md), and the READMEs if needed.
- Add a line under **Unreleased** in [CHANGELOG.md](CHANGELOG.md).
- Keep the English and Chinese interface texts in sync.

## Pull requests

1. Fork the repository and create a branch from `main`.
2. Keep each pull request focused on one change. Small pull requests get reviewed faster.
3. Run `./scripts/check.sh` (plus `./scripts/frontend.sh` or `./scripts/extension.sh` if you touched those parts) before pushing.
4. Fill in the pull request template: what changed, why, and how you tested it. Screenshots help for interface changes.
5. CI must pass on both the Apple Silicon and Intel runners.

Commit messages: a short summary line in the imperative mood that names the area, for example `engine: retry 408 responses` or `app: show ETA in the menu bar`, followed by details if useful.

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).

## Out of scope

YDM won't accept features that:

- remove or bypass DRM (Widevine, FairPlay, PlayReady and so on), paywalls, or other access controls;
- collect telemetry or user data;
- add BitTorrent (this may be discussed separately in the future, but it isn't planned).
