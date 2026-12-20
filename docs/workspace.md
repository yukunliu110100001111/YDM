# 桌面工作区与跨平台验证

2026-12-20 · 基线 `e41c0f6` · Rust 1.97.1 · 未发布的开发版本

## 恢复下载

「需要处理」收集过期链接和已无自动重试计划的失败任务。选中一行可查看来源、已保存量、剩余量和处理建议。等待自动重试的任务单独显示下次尝试时间。可以手动重试或暂停。系统唤醒只提前执行已安排的重试，保留原重试次数。

1. 重新访问来源网站获取链接，选择「刷新下载地址」。浏览器扩展也能将同名的过期任务带到此流程。
2. 点「验证新链接」。此步骤不停止工作线程，不改任务、凭据或进度。常规文件更换地址后，复用进度要求来源、路径、长度、强 ETag 匹配并支持范围请求。媒体只确认播放列表和所选音视频轨道，下载时再核验分片。
3. 验证通过后确认继续。应用再次核验远端和任务快照。修改输入后必须重新验证。浏览器新请求头仅适用于原始捕获地址。
4. 无法证明是同一文件时，可以换一个链接，或点「另存为新任务」。独立任务会对同名文件自动编号，即使全局策略是覆盖。「重新下载」会清除原任务进度，需要单独确认。

![示例任务换链核验](images/verified-zh.png)

## 操作队列

- 点击左栏队列时按保存的顺序排列。可拖动或用上下按钮调序。按列排序后点「恢复队列顺序」，搜索时先清空搜索框。已运行任务保持运行，顺序影响下一次启动。
- 在队列内新建任务会预选该队列。选中已有任务后用详情区的队列选择器移到另一队列尾部。移动和重排在同一数据库事务里完成，失效的目标或锚点会被拒绝。
- 选中队列可调整并发数（1 到 32）。降低并发不会打断已在运行的任务。「启动队列」恢复已暂停项。「暂停队列」暂停当时运行、排队和等待重试的任务。之后新建的任务仍按新建时的选项启动。
- 可重命名自建队列。删除需要二次确认，且仅允许删除空的自建队列。已禁用的计划也会阻止删除引用的队列。任务和队列编号不复用。
- 紧凑模式保留在本机。列表支持方向键、Home、End 和 Shift 扩选。操作只作用于筛选结果内的选中项，批量确认会列出任务和暂存数据量。全局继续或暂停位于工具栏下拉菜单。

![队列示例和真实分段显示组件](images/queue-zh.png)

## 平台范围

| 能力 | macOS | Windows | Linux |
| --- | --- | --- | --- |
| 本地验证 | Apple Silicon，原生 Tauri 与 WebView | x86_64 GNU 交叉检查与链接，未在 Windows 运行 | Ubuntu 24.04.4 ARM64，原生工作区测试和 Xvfb 中的 WebKitGTK |
| 默认数据目录 | `~/Library/Application Support/YDM` | `%LOCALAPPDATA%\YDM` | `$XDG_DATA_HOME/YDM`，默认 `~/.local/share/YDM` |
| 浏览器宿主 | Unix socket，另有 Safari 桥 | 本地命名管道，用户级 HKCU 注册 | Unix socket，常规 Chromium 与 Firefox 配置目录 |
| 文件定位 | 访达 | 资源管理器 | `xdg-open` 打开父目录 |
| 剪贴板监视（默认关闭） | `pbpaste` | Windows PowerShell | Wayland 使用 `wl-paste`，X11 使用 `xclip` 或 `xsel` |
| 完成动作 | 退出、睡眠、关机 | 退出 | 退出 |
| 关闭主窗口 | 有托盘时隐藏 | 有托盘时隐藏 | 保存进度并退出，兼容无托盘的桌面 |

`YDM_DATA_DIR` 可覆盖数据目录。CLI 的 `--db` 和 `YDM_DB` 优先。非 macOS 平台的日志位于数据目录内的 `logs`。Windows 和 Linux 的任务密码可写入本地 SQLite，macOS 钥匙串不可用时也有数据库回退。原始 URL、浏览器请求头和代理配置仍可能含有凭据，请保护任务库、设置和备份。任务列表不再序列化请求头。新诊断隐藏常见敏感请求头及 URL 的账号、密码、查询和片段。未清理旧记录。

Windows 对打开中的部分文件限制写入和删除，拒绝重解析点。当前稳定版 Rust 的实现只能用创建时间和长度辅助判断文件身份，未核验 NTFS 文件 ID 或硬链接数。自动编号的最终文件提交需要硬链接支持。Windows 命名管道和注册需要在实际 Windows 用户环境复测。Linux 浏览器的沙箱发行版也需单独验证。

## Source builds

Use stable Rust 1.94 or later and Node 22. On Windows use the MSVC Rust toolchain, Visual Studio C++ Build Tools, a Windows SDK and WebView2. On Ubuntu install the native dependencies first.

```sh
sudo apt-get install build-essential pkg-config libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev ffmpeg
```

From the repository root, build the CLI, browser host and desktop app in the same profile.

```sh
cargo build --locked -p ydm-cli -p ydm-native-host
cd app
npm ci
npm run tauri -- build --debug --no-bundle --ci -- --locked
```

Keep `ydm-app` and `ydm-native-host` together in `target/debug`. Windows executables have the `.exe` suffix. Keep the WebView2 loader next to the executable if the build emits it. Launching the desktop app normally opens your user database and attempts browser registration. The Windows and Linux overrides disable installer generation. The macOS packaging workflow remains separate.

## 复测与边界

- macOS 本地执行 `YDM_REQUIRE_FFMPEG=1 ./scripts/check.sh` 通过 348 项，包括 295 项 Rust、25 项前端、28 项扩展测试。版本检查、格式、Clippy、TypeScript、生产构建、三份浏览器扩展构建通过。调试构建使用 Tauri 的内嵌前端。
- Windows 使用 Rust `x86_64-pc-windows-gnu` 和临时 Zig 0.14.1 交叉工具链，完成全工作区 `cargo check`、Clippy 与桌面端、CLI、原生宿主链接。检查 PE 架构和 WebView2 加载器依赖。Linux x86_64 交叉检查覆盖引擎、CLI、宿主及测试服务器。两个交叉编译目标均未在本机执行。
- macOS 和 Ubuntu 在独立用户目录、空数据库、本机回环服务中运行真实 React、Tauri、SQLite 和下载引擎。先在传输途中暂停，再在目标路径放入同名文件。续传另起文件，原件保持不变。
- 同一份 2 MiB 测试数据使用 `/file?size=2M&seed=125`。另一个任务用两条连接模拟断流和 HTTP 403，已保存 204800 字节。换为同大小不同内容的地址后，原地址与进度不变。换回匹配地址后验证并继续，结果 SHA-256 为 `d87238e4ba01cf5162190632cc6f3b623819240d65c1da5dc7045e1363184d6a`。两端都验证了全局覆盖开启时另存保留原件。
- 在原生窗口检验筛选删除保护、跨队列移动、优先级、并发为 1 时的真实启动顺序、暂停隔离、默认队列设置持久化、重名校验、重命名、空队列删除和停用计划引用保护。
- Ubuntu 原生 `cargo test --locked --workspace --all-targets` 通过 292 项，包含 CLI 强制终止后恢复和真实 FFmpeg 合并。此快照在最后一轮诊断脱敏、界面文字及系统文件打开调整之前。
- macOS 另用内嵌前端构建直接连接真实 Rust 宿主，通过标准输入发送测试帧，实测握手、回环下载、SQLite 记录与 SHA-256。检查测试令牌未出现在本次日志。
- 在隔离的 Chrome for Testing 中加载真实扩展和 Rust 宿主，以本机 Unix socket 模拟桌面回复。12 个场景通过，覆盖接管、拒绝、断开、截断回复、重连、表单、单次链接、重定向与延迟文件名。浏览器完成的 8 个文件逐字节比对一致。服务端未标注的单次 GET 无法可靠识别。应用已接收任务但回复丢失时仍可能产生重复任务。
- [前端回归入口](../app/README.md)可生成上述示例截图。额外以 2000 行虚拟数据验证原有筛选、多选、删除、换址和覆盖流程。截图使用示例任务，未读取用户下载记录。
- 原生 Windows、Linux 真实浏览器注册、Firefox、Safari、系统剪贴板、睡眠和关机操作、安装升级与签名均未验证。新增 Windows 和 Ubuntu 原生 CI 任务，本次未推送或运行远程工作流。
