# CLAUDE.md

**开始任何工作前先读 `SPEC.md` 和 `PROGRESS.md`。** SPEC.md 是需求和工作规则（每次只做一个阶段、先给计划等确认、阶段完成标准）；PROGRESS.md 记录当前进度和已知问题。

项目名：**YDM**（SPEC.md 中的 `<app>` 即 YDM）。日志目录将是 `~/Library/Logs/YDM/`。

## 仓库结构

| 目录 | crate / 内容 |
|------|--------------|
| `engine/` | `ydm-engine`（lib 名 `engine`），下载核心，不依赖 UI |
| `cli/` | `ydm-cli`，可执行文件 `ydm` |
| `native-host/` | `ydm-native-host`，浏览器原生消息宿主 |
| `testserver/` | 本地 HTTP 测试服务器（lib + bin），集成测试用 |
| `app/` | Tauri 2 应用：`app/src`（React 前端）、`app/src-tauri`（crate `ydm-app`） |
| `extension/` | MV3 浏览器扩展（Phase 4） |
| `docs/` | 文档（用户指南、CLI、扩展、架构为英文；其余中文）、基准结果、截图 `docs/images/` |
| `scripts/` | 格式化 / lint / 测试脚本 |

## 命令

```sh
./scripts/check.sh          # CI 跑的全部检查：fmt --check + clippy + test
./scripts/fmt.sh            # 格式化（--check 只检查）
./scripts/lint.sh           # cargo clippy --workspace --all-targets -- -D warnings
./scripts/test.sh           # cargo test --workspace（额外参数透传）
cargo run -p testserver -- --port 8080
cargo run -p ydm-cli -- info
cargo run -p ydm-cli -- download URL -n 8 -d /tmp   # 下载；Ctrl-C 暂停，重跑续传
cargo run -p ydm-cli -- probe URL
cargo run -p ydm-cli -- task --db /tmp/t.db add URL -d /tmp && cargo run -p ydm-cli -- task --db /tmp/t.db run
cargo run -p ydm-cli -- video URL.m3u8 --list      # 视频：HLS/DASH/--ytdlp，需要 ffmpeg
cargo run -p ydm-cli -- expand 'URL[001-120]'      # 批量模板；task add 会自动展开
cargo run -p ydm-cli -- grab URL -e zip,pdf --depth 1   # 站点抓取
# download/probe 通用：--proxy system|none|URL --user U --password P；download 还有 --checksum
```

前端（`app/`，React + TS + Vite）：

```sh
./scripts/frontend.sh       # npm ci（首次）+ vitest + vite build（编译 ydm-app 前必须有 app/dist）
cd app && npx tauri dev     # 运行桌面应用（需要 macOS 或装好 webkit2gtk 的 Linux）
```

浏览器集成（`native-host/` + `extension/`，详见 `docs/browser-integration.md`）：

```sh
./scripts/extension.sh          # 扩展单元测试 + 构建 extension/dist/{chrome,firefox,safari}
./scripts/extension.sh --e2e    # 另跑真实 Chromium 端到端测试（Linux）
target/debug/ydm-native-host --install | --check | --uninstall
./scripts/safari.sh             # macOS + Xcode：生成并构建 YDM for Safari.app（safari/ 里的 Swift 转发代码）
```

发布（Phase 7，详见 `docs/release.md`）：

```sh
./scripts/bundle.sh [--universal]   # YDM.app + DMG，原生宿主打进包内；设置签名/公证/更新密钥环境变量后即签名版
./scripts/version.sh [--check | X.Y.Z]   # 版本号分散在 8 个文件里，只用这个脚本改；check.sh 会检查一致
./scripts/release-notes.sh X.Y.Z    # 生成 Release 说明（需要 CHANGELOG.md 里有 ## [X.Y.Z]）
git tag vX.Y.Z && git push origin vX.Y.Z   # 触发 .github/workflows/release.yml，发布未签名的预发布版
```

- 扩展 ID 由 `extension/manifest.json` 的 `key` 决定，必须和 `native-host/src/install.rs` 的 `CHROME_EXTENSION_ID` 一致（有测试检查）。协议版本 `PROTOCOL_VERSION` 在 Rust 和 `extension/src/rules.js` 两处，改一处必须改另一处。

CI：`.github/workflows/ci.yml`，在 macOS（Apple Silicon 和 Intel）上跑 `scripts/check.sh`；另有 `bundle`（未签名 DMG）和 `safari` 任务。`.github/workflows/release.yml`：推 `v*` tag 时构建 DMG、CLI、扩展 zip、Safari 应用并发布为 Pre-release；改动发布相关脚本的 PR 会跑一遍不发布的演练。

- 钥匙串（`app/src-tauri/src/keychain.rs`）、更新（`updater.rs`）和 Swift 代码只在 macOS 编译，Linux 上改了要靠 CI 验证。

## 代码约定

- Rust edition 2024，`cargo fmt` 默认风格；clippy 必须零警告。
- 依赖版本统一写在根 `Cargo.toml` 的 `[workspace.dependencies]`，crate 里用 `xxx.workspace = true`。新增或更换依赖前先问用户。
- 禁止 `unsafe`（workspace lint `unsafe_code = "forbid"`）。确有需要先问。
- engine 里可能失败的 I/O 和网络操作不准 `unwrap()`/`expect()`（engine 对非测试代码 deny 了 `clippy::unwrap_used`/`expect_used`）。错误用 `engine::Error`（thiserror），区分可重试与不可重试。
- engine 不能把整个文件读进内存；用流式读写和定位写。
- 每个引擎功能都要有跑在 `testserver` 上的集成测试，结果用 SHA-256 和期望内容比对（`testserver::content` 能按 `(seed, offset)` 生成任意区间的期望字节）。
- 测试失败就修代码，不删测试、不改断言。
- 日志用 `tracing`。
- 每个阶段结束：测试全过、clippy 无警告、给出演示命令、更新 PROGRESS.md、git commit。
- 每次提交都在 `docs/CHANGELOG.md` 顶部记一笔（用户要求）；用户能感知的变化另在根目录 `CHANGELOG.md` 的 Unreleased 下用英文记一条，并同步更新用户文档（`README.md`/`README_zh-CN.md`、`docs/user-guide.md`、`docs/cli.md`、`docs/browser-extension.md`）。用户已允许连续推进各阶段，只在需要抉择时停下问。
- 下载必须用 HTTP/1.1（`http1_only`），保证一段一条连接。

## 引擎结构速览

- `engine::download`：`Engine`（共享 HTTP 客户端、主机限连、全局限速）、`download_with(req, progress, cancel, store, on_started)`。
- `engine::progress`：段表与快照；`claim_work` 负责动态切分。
- `engine::limit`：`RateLimiter`、`HostLimiter`。
- `engine::store` / `engine::state`：续传状态（`.ydm` 文件或 SQLite）。
- `engine::targets`：正在下载的目标文件登记，保证两个下载不写同一文件；`Output::Named` 遇到同名加序号，只有 `Output::File`（任务的 `overwrite`）才替换。
- `engine::quarantine`：任务完成后加 macOS 隔离标记（`osascript` JavaScript 调 `NSURLQuarantinePropertiesKey`）。
- `engine::manager`：`Manager` 任务/队列、SQLite（`manager::db`）；`restart` 从头重新下载。
- `engine::media`：视频（`hls`、`dash`、`crypt` AES-128、`fetch` 分片下载、`ffmpeg`、`ytdlp`），见 `docs/video.md`。遇到 DRM 一律 `Error::Drm`，绝不尝试绕过。
- Phase 6：`engine::auth`（Basic/Digest）、`proxy`、`checksum`、`ftp`（复用 `download::segmented`，`Ctx.ftp` 决定走 FTP）、`batch`、`schedule`（`Runner`，本地时间取自 SQLite）、`clipboard`、`grabber`，见 `docs/advanced.md`。testserver 另有 `ftp::FtpServer`、`socks::Socks5Server`。
- 测试在 `engine/tests/{download,advanced,manager,media,features}.rs`，公共工具 `engine/tests/common/mod.rs`。
