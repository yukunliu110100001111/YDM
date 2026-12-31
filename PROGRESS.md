# PROGRESS

原计划进度：**Phase 7 完成**（打包、签名/公证说明、自动更新、钥匙串、国际化、空闲性能、Safari）。SPEC 全部阶段已完成，后续为在真实 Mac 上联调、签名发布和问题修复。2026-12-12 审查后修了 4 个 P0 问题（见下）；2026-12-13 补齐了 README 和开源项目文档（MIT 许可），并发布第一个 Release v0.1.0（预发布、未签名）。前端框架 React（用户已确认）。

> 2026-12-12 起用户要求：连续推进各阶段，不必每阶段等计划确认，只在确实需要用户抉择时停下；定期提交，并在 `docs/CHANGELOG.md` 记录每次保存。

## 2026-12-31 · Windows 11 与同网关复测

Windows 11 x64 上完成 NTFS 和回环恢复验收、26 项 Rust 检查及 37 项网络相关 Python 测试。修正测速脚本读取 Winsock 接口编号的字节序后，单张 Wi-Fi 的两轮 HTTPS 下载通过摘要和收包量检查。新测试直接在 Windows 回环套接字写入并读回接口编号。Ubuntu ARM64 的隔离同网关实验完成 15 次传输，覆盖共享瓶颈、断线和同一任务恢复。iPhone USB 与 Wi-Fi 实际双路、IDM 同机对比、真实浏览器和 NSIS 安装流程仍待验证。见[平台记录](docs/platforms.md)。

## 2026-12-31 · 下载与文件归属复查

普通 HTTP 和多网卡下载统一检查响应版本与字节范围。即使是同一直链，缺少强 ETag 和有效 Last-Modified 日期时也只允许一次响应，写入后中断需明确重新下载。媒体分片、成品、断点和工作目录均增加归属检查。浏览器自动接管以任务保存成功为准。队列暂停、计划取消和独立安装中断恢复见[开发记录](docs/CHANGELOG.md)。

macOS ARM64 执行 `./scripts/check.sh`，启用 FFmpeg。Rust 377 项通过，真实网卡发现 1 项忽略，前端 29 项、扩展 37 项通过。Python 57 项通过，2 项因 Windows 原生接口及 PowerShell 不可用跳过。Windows x64 GNU 全工作区及 Linux x64 非桌面组件通过交叉编译检查。Linux 使用临时清单编译 D-Bus 依赖。Windows 运行、Linux 桌面、真实浏览器及 WebView、iPhone USB 和 Wi-Fi 双路、真实多接口拔插和同机 IDM 对照待测。未执行电源操作或发布。

## 2026-12-20 · 跨平台多网卡分流与异常恢复

在 Windows、macOS、Linux 共用的 Rust 引擎增加可选的自动分流。只在用户选择直连并勾选多网卡下载后，对满足条件的公网 HTTP(S) 任务启用。新增任务详情统计、命令行网卡诊断和可复核的测速报告。[实现与限制](docs/multipath.md)列出了适用条件、按流量计费的风险和验证步骤。

同子网、同网关的 Linux 隔离实验中，接口受限时较最佳单路提高 54.77%，共享上游受限时下降 0.63%。最后一组 15 次下载含故障切换和恢复，全部通过 SHA-256。Mac 公网测试只有一张物理网卡。详见[原始数据与计时口径](docs/benchmarks.md)。Windows 实际下载使用强主机模式和源地址绑定，接口索引仅在测速预检中设置。仍需用真机核实每张网卡的收包量、iPhone 热点收益和 IDM 同机对照。

另修复续传重定向目标变化、探测回退到失效网卡和 Unix 媒体工作区锁残留。新检查点记录最终资源身份摘要。相同直链且两次均无验证器时沿用原有续传行为，重要文件应独立核对可信摘要。

验证记录：Mac 工作区 Rust 测试 344 项通过，前端和扩展各 28 项通过。Ubuntu ARM64 引擎、CLI、原生宿主与测试服务共 326 项通过。两端都用隔离的原生宿主、桌面应用和 SQLite 验证了实际下载摘要。Python 50 项通过，1 项仅适用 Windows。Windows x64 交叉构建、Clippy 和安装包内容检查通过。三端均为本地未签名测试包，未发布。

## 2026-12-20 · Windows 验收工具

完成 x64 CLI、测试服务和隔离版 NSIS 验收工具。PowerShell 预检、包摘要与离线用例在本机通过。Windows 连接超时，仍需真机运行 NTFS、Credential Manager、新装升级修复和卸载，以及专用账号的 IDM 对标。参见[平台记录](docs/platforms.md)。

## 2026-12-20 · 下载性能基线

[本地性能对标](docs/benchmarks.md)覆盖 113 次计时下载和 16 次预热，文件长度与 SHA-256 全部一致。写入缓冲复用和不限速路径的独立对照显示 8 连接吞吐中位数提高 4.3%。与上轮完整版本相比，8 连接不限速下降 2.8%，16 连接提高 3.0%。单连接限速 1 MiB/s 时达到 7.88 和 15.43 MiB/s。尚需 Windows 本机 IDM、真实公网和高延迟 TLS 对比。

## 2026-12-20 · 文件身份、凭据与安装升级

- 本地验证了 Windows x64 GNU 链接和 NSIS 内容。Ubuntu ARM64 上用临时 NTFS 卷完成双路径中断恢复、替换检测和硬链接保护。Windows 原生句柄、凭据管理器、安装卸载和浏览器接管还需实机验证。
- 桌面和 CLI 共享受保护的任务凭据，代理密码不返回界面。旧记录先验证再切换。Linux 真实 Secret Service 和 WebView 通过重启、代理登录、网站认证、长 Cookie、SHA-256 和脱敏检查。没有使用个人钥匙串。
- macOS 和 Linux 各 324 项 Rust 测试通过。前端 25、扩展 28、安装测试 7 项通过。DMG 和 deb 里的应用通过真实宿主下载验证，Linux 测试包用一次性密钥验签并回退。未签名发布，未推送。见[本阶段验证和边界](docs/platforms.md)。

## 2026-12-20 · 工作区、恢复与跨平台开发版

已按交互原型接入真实下载引擎。工作区支持「需要处理」、紧凑列表、键盘与多选操作、手动调序及队列管理。换链先核验再确认，无法复用时可另存，保留原进度。浏览器转交失败尝试恢复原任务。Rust、SQLite、Tauri 与 React 保持不变。

- macOS 执行 `YDM_REQUIRE_FFMPEG=1 ./scripts/check.sh`，295 项 Rust、25 项前端和 28 项扩展测试通过。真实 WebView 验证了错链拦截、续传 SHA-256、跨队列启动顺序和同名保护。
- Linux 在隔离的 Ubuntu ARM64 虚拟机上通过 292 项原生测试及真实 WebView 验证。最终 x86_64 Linux 引擎、CLI、宿主和测试服务器交叉检查通过。
- Windows x64 GNU 完成工作区编译检查、Clippy 和嵌入前端的桌面程序、CLI、原生宿主链接。新增 Windows、Ubuntu 原生 CI 任务，未执行远程 CI。
- 下一步在 Windows 实测中断续传、NTFS 身份与硬链接、命名管道、注册与卸载，验证 Linux 桌面集成、非 macOS 凭据存储和浏览器确认丢失时的去重。当前未创建安装包、签名、推送或发布。

复测命令、截图、诊断脱敏和平台限制见[工作区验证记录](docs/workspace.md)。以下为早期阶段历史。

## 2026-12-20 · 预览版可靠性修复

已复现并修复六组 P0 和 macOS 隔离属性测试。保留 Rust、Tauri、React 架构与现有版本号。下载端统一验证与提交，管理端建立每库执行锁和只读查询路径，媒体端隔离工作目录。计划任务核对实际恢复和完成情况，桌面端限制可见操作并隔离过期探测。

### 验证

```sh
YDM_REQUIRE_FFMPEG=1 ./scripts/check.sh
```

这次本地检查共通过 292 项。原生桌面使用独立 HOME、独立数据目录和本机回环服务验证。测试用例、SHA-256、CLI 操作和已知限制见[可靠性修复与验证记录](docs/reliability.md)。

### 剩余工作

- 非硬链接文件系统、Windows 和 Linux 的适配与真机测试，浏览器接管确认、跨进程写操作转发、凭据存储和大量任务的界面体验。
- 旧文件身份不明时保留文件，未标记的历史媒体目录不会自动复用。没有运行真实电源操作、签名公证或发布。

## 第一个 Release：v0.1.0（2026-12-13）

用户选了只发一个 v0.1.0 预览版（不补发历史版本）。

### 做了什么
- `.github/workflows/release.yml`：推 `v*` tag 自动构建并发布 Pre-release，文件有通用版 DMG、命令行 `ydm`、Chrome/Firefox 扩展 zip、*YDM for Safari*、`SHA256SUMS.txt`。PR 改到发布脚本时跑不发布的演练。
- `scripts/version.sh`（版本号显示/检查/统一设置，`check.sh` 会检查）、`scripts/release-notes.sh`（生成 Release 说明）。
- `CHANGELOG.md` 定为 `[0.1.0] - 2026-12-13`；README 和各安装文档改为从 Releases 下载。

### 演示
```sh
./scripts/version.sh --check
./scripts/release-notes.sh 0.1.0 | head -20
```
在 GitHub 的 Releases 页面查看 `YDM 0.1.0 (preview)`。

### 没做什么
- 签名、公证和自动更新仍需要用户的 Apple 开发者账号和更新密钥；所以 Release 一律是 Pre-release，`releases/latest`（自动更新用）暂时没有内容。
- 命令行只发了 macOS 版，没有 Linux 二进制。

### 已知问题
- Intel CI 上有两个依赖时间的测试偶尔失败（`cancel_then_resume_produces_correct_file`、`parallel_connections_beat_per_connection_limit`，2026-12-13 main 上出现过一次），与发布无关，待查。

## 项目文档与开源准备（2026-12-13）

### 做了什么
- 英文 `README.md` + 中文 `README_zh-CN.md`；`docs/` 新增用户指南、CLI 参考、浏览器扩展、架构四篇（英文），截图在 `docs/images/`。
- MIT 许可证（用户选定）：`LICENSE`、`Cargo.toml` `license = "MIT"`。
- `CONTRIBUTING.md`、`SECURITY.md`、`CODE_OF_CONDUCT.md`、根目录 `CHANGELOG.md`、`.github/ISSUE_TEMPLATE/`、`.github/pull_request_template.md`。

### 演示
```sh
cargo run -p testserver -- --port 8080 &
cargo run -p ydm-cli -- download 'http://127.0.0.1:8080/file?size=64M&rate=1M&name=demo.bin' -n 8 -d /tmp   # docs/cli.md 的例子
```
在 GitHub 上打开仓库首页即可看到 README、徽章和截图。

### 没做什么
- 没有正式 Release：安装说明指向 CI 产物（YDM-dmg）或自己编译；签名、公证、商店上架仍需要用户的账号。（v0.1.0 起改为从 Releases 下载，见上。）
- 原有中文技术文档（video、advanced、browser-integration、release、benchmarks）没有翻译成英文。
- 仓库的"私密漏洞报告"开关需要用户在 GitHub 设置里打开，`SECURITY.md` 才能按写的方式收报告。

### 已知问题
- 截图是在 Linux Chromium 里用假数据渲染的，红绿灯和毛玻璃是模拟的。

## 审查后修复 P0（2026-12-12）

用户看过改进清单后选了先修 P0 四项（同名覆盖、同名任务互相写坏、远端变化后卡死、隔离标记），其余清单项（阻止睡眠、右键菜单、真机联调、发布流水线等）待定。

### 做了什么
- 文件名冲突：任务带文件名时默认不再覆盖同名文件，改存 `名字 (1).扩展名`；只有"替换"或冲突策略"覆盖"才替换（`NewTask::overwrite` / 数据库 `overwrite` 列）。引擎新增 `Output::Named`。
- 目标文件互斥：`engine::targets` 记录正在下载的目标，选名字和占用在一把锁里；`TargetCheck` 让任务管理器把暂停/失败/排队中任务的目标（数据库 `target_in_use`）排除在外。两个"替换"任务指向同一文件时后者报 `Error::TargetBusy`。
- 重新下载：`Manager::restart`、`ydm task restart ID`、桌面端详情面板"重新下载"。删掉未完成数据从头下；已完成的文件保留，新文件另起名字（`overwrite` 任务则替换）。
- 隔离标记：`engine::quarantine`，任务完成后经 `osascript` 的 JavaScript 桥调用 `NSURLQuarantinePropertiesKey`，代理名 YDM、类型 WebDownload，记录下载地址和来源页面（去掉账号密码）。
- 测试：引擎 2 个（`Output::Named`、同时下载不共用文件）、任务管理器 6 个、CLI 1 个、隔离标记单元测试（URL 清洗；macOS 上实际写入并用 `xattr` 读回）。

### 演示
```sh
cargo run -p testserver -- --port 8080 &
mkdir -p /tmp/ydm-demo && echo mine > /tmp/ydm-demo/report.pdf
cargo run -p ydm-cli -- task --db /tmp/ydm-demo/t.db add 'http://127.0.0.1:8080/file?size=64K' -d /tmp/ydm-demo -o report.pdf
cargo run -p ydm-cli -- task --db /tmp/ydm-demo/t.db run && ls /tmp/ydm-demo   # report.pdf 不变，新文件是 report (1).pdf
cargo run -p ydm-cli -- task --db /tmp/ydm-demo/t.db restart 1 && cargo run -p ydm-cli -- task --db /tmp/ydm-demo/t.db run
xattr -p com.apple.quarantine ~/Downloads/<用 YDM 下载的文件>   # macOS：应含 ";YDM;"
```

### 没做什么
- 隔离标记只在任务管理器（桌面端、`ydm task run`）里加；`ydm download` 单次下载不加（和 curl 一样）。Finder"来源"（`kMDItemWhereFroms`）没写。

### 已知问题
- 隔离标记的实际效果（Gatekeeper 弹框显示来源网站）需要在真机上确认；CI 只验证属性写进去了。
- 已有数据库里因旧 bug 共用同一个目标文件、都没下完的任务，继续时会报"另一个下载正在保存到这个文件"，点"重新下载"即可分开。

## 界面打磨：macOS 原生风格（2026-12-12）

### 做了什么
- 窗口：macOS 上标题栏透明叠加（`titleBarStyle: Overlay`、隐藏标题），红绿灯按钮与 52px 工具栏垂直居中（`trafficLightPosition` 20/24）；窗口透明并用系统侧边栏材质（`windowEffects: sidebar`，跟随窗口激活状态），只写在 `app/src-tauri/tauri.macos.conf.json`，其他平台不受影响。Tauri 2.13 起透明窗口不再需要 `macos-private-api`，没有新增依赖或特性开关。
- 外观设置同步到原生窗口（`apply_theme`，启动和保存设置时调用），选"浅色/深色"时毛玻璃和标题栏也跟着变。
- 工具栏：标题（当前分类/队列名）+ 副标题（任务数 · 正在下载数 · 总速度），纯图标按钮（自绘 SF Symbols 风格 SVG，`components/Icon.tsx`），悬停浅灰底，带提示和快捷键；右侧搜索框（按文件名和地址过滤，⌘F 聚焦，Esc 清空）。整条可拖动窗口（`data-tauri-drag-region="deep"`，加了 `core:window:allow-start-dragging` 权限）。
- 侧边栏：全高，每项带强调色图标，选中为浅灰圆角块；分组标题改为 macOS 样式。
- 列表：行高 24px、表头 11px，圆角内缩选中（窗口失焦时变灰），斑马纹按行号（虚拟列表下不再错位），文件类型彩色图标、状态图标；进度条改为 6px 圆角细条 + 右侧百分比，宽度平滑过渡，下载中有轻微高光扫过（系统"减少动态效果"时关闭）；表头吸顶并随横向滚动；文件名列自动占满剩余宽度。
- 空状态：没有任务时显示图标、说明和"新建下载"按钮；分类为空、搜索无结果各有提示；列表为空时隐藏详情面板。
- 详情面板：文件类型色块图标、状态胶囊、10px 圆角分段条（颜色换成苹果系统色板）、两列信息表。
- 控件：macOS 风格按钮/输入框/下拉框/聚焦光圈，设置页签改为分段控件，对话框改为从工具栏下方滑出的面板；跟随系统强调色（WebKit 的 `-apple-system-control-accent`）。
- 修正英文"downloaded"首字母大小写。
- 前端新增测试：搜索匹配、副标题统计、空状态选择、百分比文字（共 16 个）。

### 演示
```sh
./scripts/frontend.sh
cd app && npx tauri dev      # macOS 上可以看到毛玻璃侧边栏和一体化工具栏
```

### 没做什么
- 没有右键菜单、可折叠侧边栏和工具栏自定义。
- 截图是在 Linux 的 Chromium 里用假数据渲染的：红绿灯和毛玻璃在截图里是模拟的，真机效果以 macOS 上运行为准。

### 已知问题
- `tauri.macos.conf.json` 里重复了一份主窗口配置（JSON Merge Patch 会整体替换 `windows` 数组），改窗口尺寸时两处都要改。
- 红绿灯位置按 AppKit 默认按钮尺寸算出，没有在真机上核对过像素。

## Phase 7 打磨与发布（2026-12-12）

### 做了什么
- 打包：`scripts/bundle.sh [--universal]` 构建 YDM.app + DMG，原生消息宿主打进 `YDM.app/Contents/MacOS/`；CI `bundle` 任务构建通用版未签名 DMG 并上传。
- 签名与公证：`docs/release.md` 写明证书、公证（Apple ID 或 API 密钥）、CI Secret、扩展商店上架步骤。
- 自动更新：`tauri-plugin-updater`，从 GitHub Releases 的 `latest.json` 检查；启动时自动检查（可关），设置里"立即检查"，有新版时顶部横幅"安装并重启"。公钥编译时由 `YDM_UPDATER_PUBKEY` 注入。
- 钥匙串：任务密码经 `keyring` 存入 macOS 钥匙串（服务名 `YDM`，账号 `task-<id>`），数据库只留用户名；删除任务时一并删除。
- 国际化：菜单栏菜单和系统通知跟随语言设置。
- 性能：空闲时界面每 3 秒取进度，下载中 0.5 秒。
- Safari：`extension/manifest.safari.json`；Safari 没有下载 API，改由内容脚本接管文件链接点击（按住 Option 点击交给 Safari）；`safari/SafariWebExtensionHandler.swift` 把消息转发到 YDM 的本地 socket；`scripts/safari.sh` 用 `safari-web-extension-converter` 生成并构建 "YDM for Safari.app"；CI `safari` 任务构建未签名版。

### 演示
```sh
./scripts/bundle.sh --universal                 # 生成 DMG（macOS）
open app/src-tauri/target/universal-apple-darwin/release/bundle/dmg/
./scripts/safari.sh                             # 生成 YDM for Safari.app（需要 Xcode）
./scripts/extension.sh                          # dist/{chrome,firefox,safari}
cargo test -p ydm-engine --test manager passwords_go_to_the_secret_store
```

### 没做什么
- 实际签名、公证、上架和发布更新：需要你的 Apple 开发者账号、证书和更新签名密钥（步骤见 `docs/release.md`）。
- 自动更新要求仓库（或 Release 资源）公开可访问。
- 内置 ffmpeg：许可和体积问题，仍提示 `brew install ffmpeg`。
- 拖到 Dock 图标打开链接。

### 已知问题
- Safari 版是独立的 "YDM for Safari.app"，未签名时需要在 Safari"开发"菜单里允许未签名扩展。
- 钥匙串、更新、Swift 代码只能在 macOS 上编译验证，靠 CI。

## Phase 6 高级功能（2026-12-12）

### 做了什么
- engine：`auth`（Basic/Digest）、`proxy`（系统/无/手动 HTTP/HTTPS/SOCKS5，运行中可切换）、`checksum`（MD5/SHA-256）、`ftp`（多连接 + 续传，复用分段下载）、`batch`（编号模板）、`schedule`（定时开始/停止队列 + 完成后动作判断，本地时间取自 SQLite）、`clipboard`（链接识别）、`grabber`（站点抓取）。
- 任务管理器：任务保存账号（密码不出现在 `TaskInfo`）和校验值（数据库加 `auth`、`checksum` 列）；`start_queue` / `stop_queue`。
- 设置：`proxy`、`schedules`、`on_conflict`；剪贴板监视开关有了界面。
- 桌面应用：新建对话框支持批量模板、登录（401 时自动提示）、校验值、"文件已存在"询问；工具栏"站点抓取"；设置新增"网络""计划任务"页；睡眠/关机/退出前 60 秒倒计时横幅可取消；剪贴板监视（`pbpaste` 轮询）。
- CLI：`ydm expand`、`ydm grab`；`download`/`probe` 加 `--proxy --user --password`，`download` 加 `--checksum`；`task add` 自动展开模板并支持认证和校验。
- testserver：`/file?auth=...`、`/stats/proxied`（兼作 HTTP 代理）、`/dl/{name}`、`/site/*.html`；新增 SOCKS5 代理和 FTP 服务器。
- 新依赖（用户已确认）：reqwest `socks` 特性、`md-5`、`sha2`、`suppaftp`。详见 `docs/advanced.md`。

### 演示
```sh
cargo run -p testserver -- --port 8080 &
cargo run -p ydm-cli -- expand 'http://127.0.0.1:8080/dl/img[001-003].jpg?size=10K'
cargo run -p ydm-cli -- download 'http://127.0.0.1:8080/file?size=1M&auth=digest&name=a.bin' \
    --user ydm --password secret --proxy none -d /tmp
cargo run -p ydm-cli -- grab 'http://127.0.0.1:8080/site/index.html' -e zip,pdf --depth 2 --proxy none
cargo run -p ydm-cli -- download 'ftp://ftp.example.org/pub/file.iso' -n 4 -d /tmp   # 真实 FTP
cargo test -p ydm-engine --test features      # 认证/代理/校验/FTP/抓取
```

### 没做什么
- FTPS、FTP 主动模式。
- 站点抓取不执行 JavaScript；不支持登录后的网页（可以手动加 Cookie 头，界面暂未提供）。
- 账号密码存在本机 SQLite（明文）→ Phase 7 已改存钥匙串（macOS）。

### 已知问题
- 关机依赖 AppleScript 控制 System Events，第一次需要用户在系统弹窗里允许；被拒绝后关机会失败（日志里有记录）。
- 剪贴板监视只在 macOS 上工作（`pbpaste`）。
- 改了代理后，正在下载的连接要等重连才走新代理。

## Phase 5 视频（2026-12-12）

### 做了什么
- `engine::media`：`hls`（播放列表解析、DRM 识别）、`dash`（mpd 解析）、`crypt`（流式 AES-128-CBC）、`fetch`（分片并发下载/续传）、`ffmpeg`（检测、合并）、`ytdlp`（可选）；`inspect` 列清晰度，`download_media` 下载合并。
- 任务管理器视频任务（`NewTask::media` / `MediaSpec`，数据库加 `media` 列）；`ydm video` 命令。
- 桌面应用：清晰度/音轨选择、"视频"设置页、分片进度；浏览器接管的 m3u8/mpd 自动成为视频任务。
- 扩展：`webRequest` 嗅探、视频浮动按钮、弹窗媒体列表（真实 Chromium 端到端测试覆盖）。
- testserver：`/hls/...`、`/dash/manifest.mpd`、`/static/...`。
- 新依赖：`aes`、`cbc`、`roxmltree`（用户已确认）。详见 `docs/video.md`。

### 演示
```sh
cargo run -p testserver -- --port 8080 &
cargo run -p ydm-cli -- video 'http://127.0.0.1:8080/hls/master.m3u8?audio=1&aes=1&segments=20' --list
# testserver 的流是合成字节，只适合 --list；真实地址可以直接下载合并：
cargo run -p ydm-cli -- video 'https://<真实站点>/master.m3u8' -d /tmp
# 用 ffmpeg 现场生成真实 HLS/DASH 跑完整流程：
cargo test -p ydm-engine --test media real_ffmpeg
```

### 没做什么
- 直播流、多 Period 的 DASH、HLS 中途切换 init 段：报"不支持"。
- 内置 ffmpeg：Phase 7 打包时再定（现在提示 `brew install ffmpeg`）。
- 扩展弹窗里只列出嗅探到的地址，清晰度在 YDM 的对话框里选（SPEC 说的"点开可选清晰度"由 YDM 对话框实现）。

### 已知问题
- `blob:` 播放器按"页面加载的第一个 m3u8/mpd"对应，一个页面有多个视频时可能选错，可以改从弹窗的媒体列表里选。
- 视频任务没有分段条（分片数代替），总大小是按码率估计的，下载完成后更新为真实大小。
- yt-dlp 只用假的脚本测过（环境里没有 yt-dlp，也不能访问视频网站）。

## Phase 4 浏览器集成（2026-12-12）

### 做了什么
- `native-host`：带版本号的消息协议（`protocol`）、原生消息帧（`framing`）、宿主清单安装/检查/修复/卸载（`install`，Chrome、Chromium、Edge、Brave、Vivaldi、Firefox，只写已安装的浏览器）；宿主程序把消息转发到主程序 Unix socket，主程序没运行时后台启动并等待。
- `app/src-tauri`：`ipc`（socket 服务、处理 hello/get_rules/download/download_many）、`browser`（启动时安装清单、"修复浏览器集成"、接管排队）。
- 前端：接管弹窗（带浏览器请求头探测和下载、"用这个链接刷新"过期任务）、设置 → 浏览器 显示各浏览器状态和修复按钮。
- `extension/`：MV3 扩展（接管、Option 跳过、右键菜单 3 项、链接勾选页、弹窗、中英文），Chrome 和 Firefox 两份清单，`build.sh`。
- 测试：Rust 新增 16 个（宿主 12、app IPC 4）；扩展 12 个（node --test）；Chromium 端到端测试脚本通过。
- 详细说明：`docs/browser-integration.md`。

### 演示
```sh
cargo build -p ydm-native-host -p ydm-app && ./scripts/extension.sh
cd app && npx tauri dev          # 启动时自动安装宿主清单
# Chrome: chrome://extensions → 开发者模式 → 加载 extension/dist/chrome
# 然后在网页上点一个 .zip 链接 → YDM 弹出新建下载对话框
target/debug/ydm-native-host --check   # 查看各浏览器清单状态
./scripts/extension.sh --e2e     # Linux 上用真实 Chromium 跑端到端测试
```

### 没做什么
- 视频嗅探、"下载此视频"浮动按钮、弹窗里的媒体列表：SPEC 归 Phase 5。
- 把 `ydm-native-host` 打进 `YDM.app`（Tauri `externalBin`）放到 Phase 7 打包；现在开发模式下宿主在 `target/debug/`，和 `ydm-app` 同目录即可。
- 扩展商店上架 / Firefox 签名：Phase 7（需要你的开发者账号）。
- Safari：Phase 7，开始前先和你确认方案。

### 已知问题
- Firefox 版本只做了静态检查，没有在真实 Firefox 里跑过（环境里只有 Chromium）；Firefox 需要在 about:addons 手动允许"在所有网站上运行"才能拿到 Cookie。
- Chrome 在下载刚创建时还不知道 Content-Disposition 的文件名，只能按 URL/类型判断；URL 没有扩展名的下载要等到拿到文件名后才接管（浏览器那边已开始的少量数据会被丢弃）。
- 端到端测试是 Linux 专用（Chromium 在 Linux 上从配置目录找宿主清单），没放进 macOS CI。
- 和 Phase 3 一样，真实 macOS 上的整体联调需要你本机验证。

## Phase 3 桌面应用（2026-12-12）

### 做了什么
- engine：`category`、`settings`、重复检测、全局暂停/继续、数据库迁移。
- `app/src-tauri`：命令、事件、通知、菜单栏总速度、关窗驻留、单实例、睡眠唤醒检测、日志滚动。
- `app/src`（React）：主窗口（分类/队列/虚拟列表/详情分段条）、新建对话框、设置、拖放、快捷键、中英文、深色模式。
- 测试：Rust 共 112 个（含 tray 速度格式化），前端 vitest 7 个。

### 演示
```sh
./scripts/frontend.sh                      # 构建前端
cd app && npx tauri dev                    # 开发模式运行桌面应用（macOS）
cd app && npx tauri build --bundles app    # 打包 YDM.app
```

### 没做什么
- 拖到 Dock 图标：需要在 Info.plist 注册 URL/文档类型，放到 Phase 7 打包时做；拖到窗口已支持。
- 菜单栏标题在 macOS 上显示总速度；其他平台托盘不显示文字。
- 系统睡眠/唤醒用"墙钟跳变"检测（无需原生 API）；网络切换靠引擎自动重试。
- 计划任务、剪贴板监视等按 SPEC 在 Phase 6。
- UI 只在浏览器里用模拟数据截图检查过；真实 macOS 上的运行要你本机 `npx tauri dev` 验证（云端环境不是 macOS）。

### 已知问题
- "每服务器最大连接数"设置修改后需重启应用生效（其余设置即时生效）。
- 开发环境是 Linux，没有在 macOS 上实际启动过应用窗口；CI 在 macOS 上编译和测试。

## Phase 2 引擎进阶（2026-12-12）

### 做了什么
- 动态分段（`Progress::claim_work`）：空闲连接领取未认领段，否则把剩余最多的段从中点切开；`Segment.end` 原子收缩，写入前重读。
- 慢连接检测（`SlowPolicy`，默认低于参考速度 30% 持续 5 秒 → 重连）。
- `limit::HostLimiter`：每主机共享连接上限，429/503/连接被拒时降并发 + `Retry-After` 退避，30 秒无事后逐步恢复。
- `limit::RateLimiter`：令牌桶，全局 + 单任务，实时可调。
- `store::StateStore` 抽象；`FileStore`（`.ydm`）和 SQLite 的 `TaskStore`。
- `manager`：`Manager`（SQLite 持久化、多队列并发、排序、暂停/继续/删除、单任务限速、事件、自动重试、崩溃恢复、`refresh_url`）。
- `ydm task ...` 命令。
- 测试共 108 个。

### 演示
```sh
cargo run -p testserver -- --port 8080 &
export YDM_DB=/tmp/ydm-demo.db
cargo run -p ydm-cli -- task add 'http://127.0.0.1:8080/file?size=64M&rate=1M&name=a.bin' -d /tmp
cargo run -p ydm-cli -- task add 'http://127.0.0.1:8080/file?size=16M&rate=1M&name=b.bin' -d /tmp
cargo run -p ydm-cli -- task run      # 中途 Ctrl-C，再 run 会续传
cargo run -p ydm-cli -- task list
```

### 没做什么
- 系统睡眠/唤醒、网络切换的监听要用 macOS API（NSWorkspace / NWPathMonitor），放到 Phase 3 桌面应用里，调用 `Manager::retry_failed()`；引擎层已有临时错误自动重试兜底。
- 分类、计划任务、批量下载、重复下载检测等任务管理功能按 SPEC 在 Phase 3/6。
- CLI 没有守护进程：`ydm task pause` 等命令只改数据库，正在运行的 `ydm task run` 不会感知（桌面应用将作为常驻进程）。

### 已知问题
- 慢连接重连只在服务器换连接后会变快时有效；否则靠动态分段把它的剩余部分分给别的连接。
- 主机并发下调后的"恢复"是在成功请求时逐步加回，长时间没有新请求时不会主动恢复。

## Phase 1 引擎核心（2026-12-12）

### 做了什么
- `engine::probe`：HEAD 探测，失败或未明确声明 Range 时用 `GET Range: bytes=0-0` 验证；大小、Range、ETag、Last-Modified、文件名（Content-Disposition / URL）、最终地址。
- `engine::Engine::download`：静态多段（默认 8，1–32，最小段 1 MiB）、预分配 `.part`、`write_all_at` 定位写、HTTP/1.1 一段一连接。
- 续传：`<目标>.ydm` 状态文件（JSON，原子写），每秒 `sync_data` + 保存；`If-Range`；远端变化 → `Error::RemoteChanged`；`restart` 选项。
- 重试：`RetryPolicy` 指数退避，`Error::is_retryable()` 区分错误类型；探测、每段请求、单流下载都会重试。
- 单连接回退（不支持 Range / 大小未知）。
- 文件名冲突加序号，文件名清洗；0 字节文件。
- `Progress`（每段进度快照，供 UI 画分段条）、`CancelToken`（暂停）。
- `ydm download` / `ydm probe`，进度条 + 分段图，Ctrl-C 暂停。
- testserver：If-Range、`drop`、`fail`/`fail_after`/`fail_status`、`head=0`、`/stats`。
- 测试共 75 个（engine 集成 24、cli 含 SIGKILL 续传测试）。
- 基准写入 `docs/benchmarks.md`：限速 1 MiB/s，8 连接 8.0 MiB/s，16 连接 15.9 MiB/s，和 aria2c 持平。

### 演示
```sh
cargo run -p testserver -- --port 8080 &
cargo run -p ydm-cli -- download 'http://127.0.0.1:8080/file?size=64M&rate=1M&name=demo.bin' -n 8 -d /tmp
# 中途按 Ctrl-C，再运行同一条命令即续传
cargo run -p ydm-cli -- probe 'http://127.0.0.1:8080/redirect/2/file?size=10M&name=a.zip'
```

### 没做什么
- 动态分段、慢连接、按主机限连、限速、SQLite、任务/队列管理、链接刷新：Phase 2。
- 磁盘满、目录不可写目前作为不可重试的 `Io` 错误直接报错，还没有专门的提示和处理（Phase 2 任务管理器里做）。
- 日志按天滚动写到 `~/Library/Logs/YDM/`：等桌面应用（Phase 3）一起做；CLI 用 `RUST_LOG` 打到 stderr。

### 已知问题
- 状态文件按目标路径识别任务；目录模式下要求 URL 相同才会续传，换了 URL 会当成新任务（链接刷新在 Phase 2 做）。
- 单流下载（服务器不支持 Range）中断后只能从头开始，这是协议限制。


## Phase 0 脚手架（2026-12-12）

### 做了什么
- Cargo workspace（edition 2024，resolver 3），成员 `engine`、`cli`、`native-host`、`testserver`；依赖版本集中在根 `Cargo.toml`。
- `SPEC.md`（用户规格原文）、`CLAUDE.md`（命令与约定）、本文件。项目名定为 YDM。
- `engine`：骨架，`Error`（thiserror：`Io`、`InvalidUrl`）、`version_string()`；非测试代码禁止 unwrap/expect。
- `cli`：可执行文件 `ydm`，clap，只有 `ydm info` 和 `--version`。
- `native-host`：占位 main。
- `app/`、`extension/`：只有 README 占位。
- `testserver` 基础版（axum）：
  - `GET/HEAD /file`，参数 `size`、`seed`、`range`（支持/忽略 Range）、`rate`（单连接限速）、`length`（是否发 Content-Length）、`etag`、`lastmod`、`name`（Content-Disposition）。
  - 单区间 Range（`a-b`、`a-`、`-n`），越界返回 416；多区间返回完整 200。
  - `/redirect/{n}/{rest}` 重定向链；`/health`。
  - 内容由 `(seed, offset)` 确定性生成，不占磁盘、不整块进内存，流式输出。
  - lib 提供 `TestServer::spawn_local()`，测试内启动于随机端口。
- 测试：20 个（engine 2、cli 2、testserver 单元 4 + 集成 12），覆盖整文件 SHA-256、Range 字节正确与拼接还原、416、不支持 Range 时 200、HEAD 元数据、关闭 ETag/Last-Modified、无 Content-Length、重定向链、单连接限速及"按连接而非全局"、非法参数 400。
- 脚本：`scripts/fmt.sh`、`lint.sh`、`test.sh`、`check.sh`。
- GitHub Actions CI：macOS Apple Silicon（`macos-latest`）和 Intel（`macos-15-intel`）上跑 `check.sh`。

### 演示
```sh
./scripts/check.sh
cargo run -p testserver -- --port 8080
# 另开一个终端：
curl -r 0-15 'http://127.0.0.1:8080/file?size=10M' | xxd
curl -sIL 'http://127.0.0.1:8080/redirect/2/file?size=10M&name=a.zip'
```

### 没做什么（按 SPEC 留给后续阶段）
- testserver 的随机断开、慢启动、错误的 Content-Length、中途 403 过期、ETag 中途变化、429、HLS/DASH。
- engine 的任何下载逻辑；日志按天滚动写到 `~/Library/Logs/YDM/`（需要 `tracing-appender`，用到时再加）。
- Tauri 应用、扩展、原生宿主的实际功能。

### 已知问题
- 开发环境是 Linux，本地只在 Linux 上跑过测试和 clippy；macOS 上的结果以 CI 为准。
- 限速测试依赖真实时间，在非常繁忙的 CI 机器上可能偶发超时（阈值已放宽）。
