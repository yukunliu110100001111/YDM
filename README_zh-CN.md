<div align="center">

<img src="app/src-tauri/icons/128x128@2x.png" width="128" height="128" alt="YDM 图标">

# YDM

**面向 macOS、Windows 和 Linux 的多连接下载管理器。**

多连接加速 · 崩溃、睡眠、重启后续传 · 浏览器接管 · HLS/DASH 视频 · 队列与计划任务

[![CI](https://github.com/yukunliu110100001111/YDM/actions/workflows/ci.yml/badge.svg)](https://github.com/yukunliu110100001111/YDM/actions/workflows/ci.yml)
![macOS 13+](https://img.shields.io/badge/macOS-13%2B-blue)
![Apple Silicon 和 Intel](https://img.shields.io/badge/arch-Apple%20Silicon%20%7C%20Intel-lightgrey)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)
![状态：早期预览](https://img.shields.io/badge/status-early%20preview-orange)
[![最新版本](https://img.shields.io/github/v/release/yukunliu110100001111/YDM?include_prereleases&label=release)](https://github.com/yukunliu110100001111/YDM/releases)

[English](README.md) · **简体中文**

</div>

<p align="center">
  <img src="docs/images/workspace-zh.png" alt="YDM 主窗口：任务视图、下载列表和过期链接恢复面板" width="860">
</p>

> [!WARNING]
> **当前发布的 0.1.0 是未签名的 macOS 预览版。** 本分支的新版界面、恢复流程和队列管理尚未发布。Linux 已通过 Ubuntu ARM64 源码构建和桌面测试，Windows x64 已交叉构建，仍需真机验证。详见[跨平台构建和验证记录](docs/workspace.md)。

## 为什么做 YDM

YDM 将多连接下载、异常恢复和队列管理放在同一个工作区。

- **多网卡分流。** 本分支可在「设置 → 网络」选择直连并开启多网卡下载。合格的 HTTP(S) 分片会自动分配到多张网卡，任务详情可查看每张卡的速率与流量占比。可能消耗计费网络流量。详见[实测方法和限制](docs/multipath.md)。
- **服务器限速时下得更快。** 一个文件开多个连接，并在下载过程中动态切分剩余部分。服务器单连接限速 1 MB/s 时，8 个连接能跑到约 8 MB/s（见[基准测试](docs/benchmarks.md)）。
- **中断后恢复。** YDM 约每秒保存一次分段进度。服务器支持分段且文件版本匹配时，崩溃或重启后可继续下载。链接过期时可换用验证通过的新链接。
- **和浏览器配合。** Chrome、Edge、Brave、Firefox、Safari 的 YDM 扩展会把下载交给 YDM，同时带上网站需要的 Cookie 和请求头。
- **原生的 Mac 体验。** Rust 引擎加小巧的 Tauri 应用（不是 Electron），一体化工具栏、毛玻璃侧边栏、深色模式、菜单栏和系统通知。

## 功能

**下载引擎**
- 每个文件 1 到 32 个连接（默认 8 个），直接写进一个预分配的文件，下载完不需要拼接碎片。
- 动态分段：先下完的连接会接手剩余最多的那一段的一半；自动发现慢连接并重连。
- 每个服务器的连接数上限，遇到 `429`/`503` 自动降速退避；超时、连接重置、`5xx` 按指数退避重试。
- HTTP 续传需要服务器支持分段，并提供强 ETag 或有效的 Last-Modified 日期。没有版本标识时只用一次响应，分段下载中断后保留进度，需手动重新下载。更换地址后，只有来源、路径、文件大小和强 ETag 匹配且仍支持分段才复用已下载内容。无法确认时保留断点。
- 续传沿用原覆盖设置，校验通过后才替换旧文件。自动编号保存需要目标文件系统支持硬链接。详见[可靠性修复与验证记录](docs/reliability.md)。
- 全局和单个任务限速，下载过程中随时调整。
- 代理（跟随系统、HTTP、HTTPS、SOCKS5）、HTTP Basic/Digest 登录、FTP、下载后 MD5/SHA-256 校验。
- 下载完成的文件和 Safari 下载的一样带上 macOS 隔离标记和来源地址，Gatekeeper 照常检查。

**视频**
- HLS（`.m3u8`）和 DASH（`.mpd`）：选择清晰度和音轨，分片并发下载，支持标准 AES-128 解密，按分片续传，最后用 ffmpeg 无损合并。
- 可选集成 [yt-dlp](https://github.com/yt-dlp/yt-dlp)：让 yt-dlp 解析视频网站的真实地址，再由 YDM 自己下载。
- 网页视频上浮出"下载此视频"按钮。**不支持也不会支持** DRM 保护的视频（Widevine、FairPlay、PlayReady），见 [docs/video.md](docs/video.md)。

**任务管理**
- 按文件类型自动分类，每类可设默认文件夹（规则可改）；可建立、重命名和管理队列，调整并发、移动任务和手动排序。
- 在「需要处理」查看已下载量和恢复建议。换链时先核验再继续，无法复用时可安全另存为新任务。
- 计划任务：按时间和星期开始/停止队列，完成后可退出。睡眠和关机仅用于 macOS。
- 批量下载模板，比如 `https://example.com/img[001-120].jpg`。
- 站点抓取（抓出网页上所有 `zip`、`pdf` 等文件）、剪贴板监视（可选）、重复下载提示。

**浏览器集成**
- 按扩展名、文件大小和网站黑白名单接管下载；按住 **Option** 点击则交给浏览器自己下载。
- 右键菜单："用 YDM 下载此链接"、"用 YDM 下载此媒体"、"用 YDM 下载页面上的所有链接…"（弹出勾选列表）。
- 工具栏弹窗列出当前页面嗅探到的媒体。

**桌面应用**
- 中文和英文界面，浅色和深色模式，菜单栏显示总速度并可一键全部暂停，系统通知，常用操作都有快捷键。
- 每个连接一种颜色的分段进度条，可以看到分段实时切分。

<p align="center">
  <img src="docs/images/new-download-zh.png" alt="新建下载对话框：文件大小、是否支持续传、分类、连接数和队列" width="420">
  &nbsp;
  <img src="docs/images/queue-zh.png" alt="深色模式下的 YDM" width="420">
</p>

<sub>工作区和队列截图由本分支的前端构建使用示例任务渲染。</sub>

## 安装

系统要求：macOS 13 Ventura 或更新版本，Apple Silicon 或 Intel。

### 1. 获取应用

从 [Releases 页面](https://github.com/yukunliu110100001111/YDM/releases)下载 `YDM_<版本>_universal.dmg`，Apple Silicon 和 Intel 都能用。打开 DMG，把 **YDM** 拖进"应用程序"。

在签名之前，发布的版本都标为 *Pre-release*（预发布）。也可以[自己编译](#从源码构建)，或者下载 `main` 分支的开发版：[最近一次成功的 CI](https://github.com/yukunliu110100001111/YDM/actions/workflows/ci.yml?query=branch%3Amain+is%3Asuccess) 里的 **YDM-dmg**（需要登录 GitHub；CI 产物 90 天后过期）。

### 2. 第一次打开未签名的应用

YDM 还没有用 Apple 开发者证书签名和公证，所以 macOS 会拦住第一次启动：

- **macOS 15 Sequoia 及以后：** 先打开一次 YDM，关掉提示。然后打开 **系统设置 → 隐私与安全性**，往下找到关于 YDM 的提示，点 **仍要打开**，再输入密码确认。
- **macOS 13、14：** 在"应用程序"里按住 Control 点击（或右键）YDM，选 **打开**，在弹窗里再点 **打开**。

如果提示"已损坏，无法打开"，这是 Gatekeeper 对下载来的未签名应用的反应。去掉隔离标记后再打开：

```sh
xattr -dr com.apple.quarantine /Applications/YDM.app
```

每个版本只需要做一次。只对从本仓库 Releases 页面或 CI 下载、或者自己编译的版本这样做。

### 3. 安装浏览器扩展（可选）

扩展还没有上架浏览器商店，需要手动安装。每个 [Release](https://github.com/yukunliu110100001111/YDM/releases) 里都有扩展文件：

- **Chrome、Edge、Brave、Chromium、Vivaldi：** 把 `ydm-chrome-<版本>.zip` 解压到一个会一直保留的文件夹（浏览器从这里加载扩展）。打开 `chrome://extensions`（Edge 是 `edge://extensions`），打开 **开发者模式**，点 **加载已解压的扩展程序**，选这个文件夹。
- **Firefox：** 打开 `about:debugging#/runtime/this-firefox`，点 **临时载入附加组件**，选 `ydm-firefox-<版本>.zip`。然后在 `about:addons` 里允许 YDM **在所有网站上运行**（否则拿不到 Cookie）。在 Mozilla 签名之前，临时附加组件会在 Firefox 退出后移除。
- **Safari：** 解压 `YDM-for-Safari-<版本>.zip`，把 *YDM for Safari* 拖进"应用程序"并打开一次，再在 Safari 里允许未签名的扩展，见[浏览器扩展 → Safari](docs/browser-extension.md#safari)。

也可以从仓库自己构建扩展：`./extension/build.sh`（见 [docs/browser-extension.md](docs/browser-extension.md#install)）。

运行一次 YDM，它会自动登记到所有已安装的浏览器。某个浏览器连不上 YDM 时，打开 **YDM → 设置 → 浏览器 → 修复浏览器集成**。详细说明见 [docs/browser-extension.md](docs/browser-extension.md)。

### 可选工具

- **ffmpeg**：保存 HLS/DASH 视频需要，`brew install ffmpeg`
- **yt-dlp**：下载视频网站，`brew install yt-dlp`，然后在 **设置 → 视频** 里打开

## 快速上手

1. 按 **⌘N**（或工具栏的 **+**），粘贴链接，点 **下载**。也可以把链接拖进窗口，或者复制链接后在列表里按 **⌘V**。
2. 选中一个任务，下方会显示每个连接的进度。**空格** 暂停/继续，**回车** 打开已完成的文件，**⌘R** 在 Finder 中显示。
3. 装好扩展后照常点击下载链接，YDM 会弹出"新建下载"对话框，代替浏览器自己的下载。

队列、计划任务、视频、批量下载、设置和快捷键见[用户指南](docs/user-guide.md)（英文）。

## 命令行

`ydm` 命令和桌面应用用的是同一个引擎，适合脚本、服务器和调试：

每个 Release 里有 macOS 通用版二进制（`ydm-<版本>-macos-universal.tar.gz`），用法见 [CLI 参考](docs/cli.md#install)。也可以从仓库编译：

```sh
cargo install --path cli          # 把 ydm 安装到 ~/.cargo/bin

ydm download 'https://example.com/big.iso' -n 16 -d ~/Downloads   # Ctrl-C 暂停，再运行一次即续传
ydm probe 'https://example.com/big.iso'                            # 查看大小、是否支持续传、文件名
ydm video 'https://example.com/master.m3u8' --list                 # 列出清晰度，再用 -q <id> 下载
ydm expand 'https://example.com/img[001-120].jpg'                  # 展开批量模板
ydm grab 'https://example.com/downloads/' -e zip,pdf --depth 1     # 抓取网页上的文件
```

所有命令（包括持久化任务和队列 `ydm task …`）见 [CLI 参考](docs/cli.md)（英文）。

## 从源码构建

需要：

- macOS 13+ 和 Xcode 命令行工具（`xcode-select --install`）；构建 Safari 扩展需要完整的 Xcode。
- [Rust](https://rustup.rs) 1.94 或更新
- [Node.js](https://nodejs.org) 22（构建界面）

```sh
git clone https://github.com/yukunliu110100001111/YDM.git
cd YDM

./scripts/check.sh            # 格式检查、clippy 和全部 Rust 测试（和 CI 一样）
./scripts/frontend.sh         # 安装依赖、测试 React 界面并构建到 app/dist
cd app && npx tauri dev       # 以开发模式运行应用

./scripts/bundle.sh           # 构建本机架构的 YDM.app 和 DMG（--universal 生成通用版）
```

Windows 和 Linux 的构建命令见[源码构建](docs/workspace.md#source-builds)。macOS 签名、公证和发布更新见 [docs/release.md](docs/release.md)。

## 工作原理

```mermaid
flowchart LR
    ext["浏览器扩展<br/>(Chrome、Edge、Firefox)"] -- 原生消息 --> host["ydm-native-host"]
    safari["YDM for Safari"] -- Unix socket --> app
    host -- Unix socket --> app["YDM.app<br/>(Tauri 2 + React)"]
    cli["ydm 命令行"] --> engine
    app --> engine["engine (Rust)<br/>下载、任务、视频"]
    engine --> db[("SQLite")]
    engine --> disk["磁盘上的文件"]
    engine -. 合并 .-> ffmpeg["ffmpeg / yt-dlp"]
```

| 目录 | 内容 |
|------|------|
| [`engine/`](engine) | 下载引擎（`ydm-engine`）：探测、多段下载、续传、任务和队列、视频、代理、FTP 等，不含任何界面代码 |
| [`cli/`](cli) | 命令行工具 `ydm` |
| [`app/`](app) | 桌面应用：`app/src-tauri` 是 Tauri 2 后端，`app/src` 是 React + TypeScript 界面 |
| [`native-host/`](native-host) | 浏览器启动的小程序，把扩展的消息转给 YDM |
| [`extension/`](extension) | Manifest V3 浏览器扩展（Chrome、Firefox、Safari） |
| [`safari/`](safari) | Safari 扩展的 Swift 转发代码 |
| [`testserver/`](testserver) | 本地 HTTP/FTP/SOCKS5 测试服务器，模拟限速、断线、链接过期等情况 |

详见 [docs/architecture.md](docs/architecture.md)（英文）。

## 常见问题

**安装未签名的应用安全吗？**
签名只能证明是谁构建的，本身不代表代码安全。YDM 的代码全部公开，发布文件由 GitHub Actions 公开构建（见[发布工作流](.github/workflows/release.yml)），每个 Release 都附带 SHA-256 校验值；不想信任预编译版本可以自己编译。等有了 Developer ID 会发布签名并公证的版本。

**YDM 会收集数据吗？**
不会。没有遥测、统计，也不需要账号。YDM 自己发起的网络请求只有检查更新（访问本仓库的 GitHub Releases），可以在设置里关掉。

**和 Motrix、Free Download Manager、Downie 有什么不同？**
它们都是好工具。Motrix 是基于 aria2 的跨平台 Electron 应用，Free Download Manager 是跨平台下载器并支持 BT，Downie 是专注视频网站的付费 Mac 应用。YDM 想做的是 Mac 上的 IDM：原生风格的应用，自己的 Rust 引擎（动态分段），带 Cookie 的浏览器接管，过期链接刷新，队列和计划任务。YDM 不支持 BitTorrent。

**能下载有 DRM 的流媒体吗？**
不能，以后也不会。检测到 DRM 会直接拒绝，也不会绕过付费墙或网站的访问控制。

**数据和日志在哪里？**
任务和设置在 `~/Library/Application Support/YDM/`，日志在 `~/Library/Logs/YDM/`。源码版将任务密码、请求头和代理密码放在 macOS 钥匙串、Windows 凭据管理器或 Linux Secret Service 中。请保护含有签名链接的任务库和备份。详见[升级和凭据恢复](docs/platforms.md)。

**支持 Windows 或 Linux 吗？**
Ubuntu ARM64 已实测桌面、引擎和命令行，Windows x64 已交叉构建桌面、宿主和命令行，仍需真机测试。源码支持构建 NSIS 和 deb 测试包。安装、升级和原生测试范围见[跨平台验证记录](docs/platforms.md)。

## 文档

- [用户指南](docs/user-guide.md)（英文）：应用里的所有功能
- [浏览器扩展](docs/browser-extension.md)（英文）：安装和排错
- [CLI 参考](docs/cli.md)（英文）
- [架构](docs/architecture.md)（英文）
- [参与贡献](CONTRIBUTING.md) · [安全](SECURITY.md) · [更新日志](CHANGELOG.md)
- 中文深入文档：[视频](docs/video.md)、[高级功能](docs/advanced.md)、[浏览器协议](docs/browser-integration.md)、[发布流程](docs/release.md)、[性能基准](docs/benchmarks.md)、[开发日志](docs/CHANGELOG.md)

## 参与贡献

欢迎提 Issue 和 Pull Request，请先读 [CONTRIBUTING.md](CONTRIBUTING.md)：里面有项目结构、CI 跑的检查和几条约定（比如每个引擎功能都要有跑在本地测试服务器上的集成测试）。

## 许可证

YDM 以 [MIT 许可证](LICENSE)发布。
