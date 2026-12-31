# 更新日志

按时间倒序。每次保存（提交）都在这里记一笔。

## 2026-12-31 · 修复崩溃恢复测试中的文件锁竞争

- 模拟异常退出时不调用管理器的正常关闭流程，等旧运行时的写入和断点保存线程退出后再重开数据库，避免上一次下载仍占用临时文件。保留下载引擎的独占锁和重试规则。
- 核对中断时分段进度与数据库字节数，恢复完成后校验成品大小、SHA-256 和临时文件及断点清理情况。失败时输出该回环任务的错误原因。

## 2026-12-31 · 修正 Windows 测速的接口校验

- Winsock 的 `IP_UNICAST_IF` 按网络字节序设置，但按主机字节序返回。修正预检的读取方式，保留连接前后的源地址和接口核验。下载引擎的路由选择保持不变。
- 增加 Windows 原生回环套接字测试和错误索引拒绝测试。Windows 11 上验证两轮单网卡 HTTPS 下载、NTFS 恢复和原生宿主消息转交。见[验证范围](platforms.md)。

## 2026-12-31 · 校验下载内容、文件归属和浏览器接管

- 对所有 HTTP 数据响应核对地址、状态、区间、实收长度和版本。无可用版本标识时仅用一次响应，区分 Range 能力和续传资格。FTP 独立探测 REST，限制控制连接等待。限制网页与媒体密钥读取量。
- 动态切分避开正在写入的区间。SQLite 与 JSON 断点校验分段连续性。断点替换后保留新文件，成品由写入时的文件身份确认，打开与删除前再核对。
- 同一媒体对象的多个范围核对强 ETag 和总长度，拒绝空片或混合版本。合并期间可取消。清理工作目录前复核目录、标记和文件归属。
- 队列暂停时先处理等待与重试任务并通知所有工作线程。移动、暂停或修改计划后，旧的完成动作失效。登录和自定义请求头按来源限制，探测输出、来源页与隔离标记去除敏感参数。
- 自动接管需要与请求编号匹配的已保存任务。批量请求按编码字节数拆分，失败项目保留供重试。恢复规则输入中的分隔符并说明重启后生效的项目。独立目录安装在同卷暂存，串行切换并核验中断现场。
- 新增回环下载、文件替换、媒体、调度、原生宿主、浏览器和安装恢复测试。用实际写入进度替代定时取消，以模拟凭据的完整值检查数据库和 WAL。验证范围见[进度记录](../PROGRESS.md)。

## 2026-12-20 · 多网卡自动分流、测速与恢复

- 三端在直连模式按需发现物理网卡。复用现有 Range 分片、主机并发、限速和定位写，以吞吐、响应等待和负载分配工作。失败的线路进入冷却并在分片边界重试。避免将凭据和自定义请求头自动分发到多个出口。
- 增加中英文网络设置、每卡速率与流量占比、CLI 网卡选择、真实网络对照脚本及独立 HTML 报告。记录[同网关实验、故障恢复和 Mac 公网数据](benchmarks.md)，详见[使用方法](multipath.md)。Windows 真机和 IDM 对照待验收。
- 修复首张网卡失败后单流回退选错客户端的问题。续传校验最终资源身份，拒绝更换跳转目标或新增验证器时混写。兼容旧的只读数据库。
- Unix 媒体任务结束时显式释放工作区锁。以复制文件描述符模拟子进程继承，验证取消后立即允许清理，同时拒绝删除仍在使用的工作区。

## 2026-12-20 · Windows 隔离验收

- 允许直接传入预编译 CLI 和本地 HTTP 服务器。验证临时卷身份、硬链接、重解析点、等长等时间替换、跨进程凭据和分片回收。
- 新增独立 NSIS 测试产品，分开记录新装、版本迁移、同版修复、卸载与原数据保留。用两个不同 PE 构建测试版号升级。覆盖错误清单和包摘要的只读拒绝。
- 配置了 Windows 同机 YDM 与 IDM 交替对标，独立计时、检查文件关闭、SHA-256 和实际连接采样。测试只在专用账号启动 IDM。本轮未连通 Windows，未启动 IDM。见[验收说明](platforms.md#Windows-独立验收)。

## 2026-12-20 · 下载缓冲复用和可重复性能对标

- HTTP/FTP 连接在定位写完成后复用缓冲，不限速时省去每个数据块的取消等待器。保持进度提交、慢速刷新、文件同步与 SHA-256 顺序。
- 在 Apple M2 上用上轮版本、仅包含可靠性改动的版本、当前版本、curl 和 aria2c 跑本地回环对标。改用阻塞等待，排除 Python 超时轮询延迟。113 次计时下载和 16 次预热均校验一致。
- 单独评估写入改动，1、8、16 连接的中位数分别提高 2.1%、4.3%、4.6%。与上轮完整版本相比各有升降，范围重叠。保留默认 8 连接。见[测试方法与逐轮数据](benchmarks.md)。

## 2026-12-20 · 安装、升级和回退

- Windows 使用独立安装目录，避免覆盖下载库，卸载只移除本次安装的浏览器登记。补齐 NSIS、deb 和 DMG 包内检查，在线更新复核预检结果，要求原生确认、版本签名和可选的 SHA-256。
- 独立目录升级默认仅验摘要。切换前验证签名与暂存文件，保留上一个安装包。Linux 一次性签名测试覆盖升级、错签拒绝与回退。7 项安装回归通过。
- 三端生成未签名调试包。DMG 和 deb 解包后用真实宿主转交同一文件，结果哈希一致。Windows 已交叉链接、检查 PE 并解包复核。未做正式签名、线上升级或 Windows 实机安装，详见[验证范围](platforms.md)。

## 2026-12-20 · 文件身份、暂停写入与三端凭据

- Windows 使用打开的句柄核对卷、文件 ID、长度和链接数。Unix 检查设备和 inode。续传、发布、删除以及状态读写都拒绝不符合预期的文件。取消下载会等待其余分段写入，Unix 最后一个写入者显式释放文件锁。
- 桌面与持久化 CLI 共享系统凭据库，登录信息和请求头先写入再核对，绑定数据库路径、任务编号和来源。代理密码绑定配置路径与目标。新旧链接切换失败时保留原任务，密钥不可用时不降级写明文。直接下载的续传文件移除 URL 账号和密码。
- macOS 和 Ubuntu ARM64 全量 Rust 测试各 324 项通过。Linux 临时 NTFS 卷完成进程终止、替换、硬链接、续传和 SHA-256 验证，原生 Win32 仍需实测。Linux 私有 Secret Service 和真实 WebView 完成代理迁移、跨重启认证和 5.1 KB Cookie 下载。中英文界面检查了代理密码保留、清除和不继承旧登录的换链。

## 2026-12-20 · 原型落地和跨平台桌面工作区

- 接入需要处理视图、进度详情、紧凑列表、快捷键和批量范围。队列支持改名、启动、暂停、并发、手动调序、跨队移动及空队列安全删除。默认队列和有计划引用的队列受保护。
- 新地址验证通过后再次确认，失败可保留原任务另存。重新下载有独立提示。接入平台剪贴板、文件定位、系统语言、托盘回退和电源能力控制。
- macOS 全量 348 项通过，Ubuntu ARM64 原生快照 292 项通过。两端真实 WebView 复现 403 并校验续传结果。Windows x64 完成交叉检查、Clippy 和可执行文件链接，尚未实机运行。补齐双语截图、界面复测入口、平台 CI 与[验证记录](workspace.md)。

## 2026-12-20 · 浏览器接管和本地通信

- 扩展等待任务或对话框的接收确认，再取消原下载。遇到断线、超时或无效回复时恢复原 ID。保留 POST、请求方法不明和显式一次性链接。冷启动共享握手。
- Windows 接入本地命名管道、会话凭据和用户级注册。Linux 支持 XDG 浏览器目录和同目录桌面程序启动。Unix 监听保留无关文件与符号链接。
- 28 个扩展测试通过。隔离 Chrome、真实 Rust 宿主和模拟桌面回复共通过 12 个场景，8 个由浏览器保存的文件逐字节一致。尚需真机测试 Windows 注册、管道以及确认丢失后的跨端去重。

## 2026-12-20 · 任务恢复、队列事务与文件适配

- 换链增加只读预检和确认时再次验证，跨来源不继承旧凭据。任务列表不返回请求头，诊断移除链接中的认证、查询和片段。唤醒只重试真正等待自动重试的任务，保留预算。
- 以相邻任务 ID 定位，事务更新两边队列，拒绝无效锚点。自建队列支持改名和安全删除。删除记录后保留任务与队列的编号上界。
- 增加 Windows 定位写、重解析点保护和文件名处理，统一 Linux 与 Windows 的数据目录、下载路径和工具查找。补充超长扩展名、短写、事务失败、换链竞态、凭据隔离和路径测试。

## 2026-12-20 · 桌面选择、创建和换链

- 筛选后仅可操作可见选中项，Shift 按稳定 ID 定位，删除框显示目标且默认取消。新任务保留手改字段并隔离异步探测结果。浏览器换链将新请求头传到任务管理器。
- 一键检查通过 292 项，另测 23 个 Chrome 交互场景和临时 HOME 中的 macOS 原生 WebView。补齐用户文档、兼容性与[复测记录](reliability.md)。

## 2026-12-20 · 计划任务与电源操作

- 只允许确实恢复了任务、队列全部成功且计划仍有效的运行触发完成动作。按时间处理错过的起停事件，倒计时中和到期前再次核对任务、计划和其他队列。
- 通过 14 项引擎调度测试、1 项桌面计时器测试和管理器集成测试。只模拟时间和检查授权，未执行电源命令。

## 2026-12-20 · 下载与媒体可靠性

- 分离断点与覆盖权限，校验后再提交。修复换链混写、历史清理误伤、分片误复用和合并覆盖。补齐 macOS 隔离属性中的空代理名。
- 数据库执行者加锁，查询使用只读连接，领取任务与重试改为条件更新。并发取消等待同一个任务停止，低速下也可暂停。CLI 在 run 阶段应用代理，批次失败返回非零。
- 先复现后修复。用临时库验证 SHA-256、异常终止恢复、同名原件保留和真实 FFmpeg 合并。按已锁定的桌面依赖对齐 Rust 1.94，并完成对应的 Clippy 格式整理。

## 2026-12-13 · 发布 v0.1.0：打 tag 自动构建并发布 GitHub Release

- 新增 `.github/workflows/release.yml`：推送 `v*` tag 时在 macos-latest 上构建通用版 DMG、通用版命令行 `ydm`（tar.gz，附 LICENSE）、Chrome 和 Firefox 扩展 zip、未签名的 *YDM for Safari*（zip），加上 `SHA256SUMS.txt`，发布为 Pre-release（构建没有签名）。也可以在 Actions 里手动对已有 tag 重新构建并替换文件；tag 对应的 Release 已存在时（例如手动上传的签名版）推 tag 不会覆盖。改动发布相关脚本的 PR 会跑一遍不发布的演练，文件留作 `release-files` 产物。
- 新增 `scripts/version.sh`：显示、检查、统一设置版本号（`Cargo.toml`、`Cargo.lock` 里 5 个 crate、`tauri.conf.json`、`app/package.json` 和 `package-lock.json`、三个扩展 manifest）。只接受 `X.Y.Z`，因为扩展 manifest 不接受后缀。`scripts/check.sh` 先检查版本一致。
- 新增 `scripts/release-notes.sh`：生成 Release 说明（下载列表、未签名 App 的打开方法、扩展和命令行的安装方法，再接 `CHANGELOG.md` 里对应版本的内容）。
- 根目录 `CHANGELOG.md`：`Unreleased` 改为 `[0.1.0] - 2026-12-13`。
- 文档：README（中英）的安装改为从 Releases 下载，加了 Release 徽章；浏览器扩展、命令行、Safari 的安装说明加上 Release 里的文件；`docs/release.md` 新增"发布新版本"一节；CLAUDE.md 补上发布命令。

## 2026-12-13 · 项目文档：README、用户文档、开源许可和社区文件

- 新增英文 `README.md` 和中文 `README_zh-CN.md`：功能、截图、安装（未签名 App 的打开方法、手动安装浏览器扩展）、快速上手、命令行、从源码构建、架构图、常见问题。明确写出目前是早期预览版、没有签名和正式发布。
- 新增 `docs/user-guide.md`（用户指南）、`docs/cli.md`（命令行参考，示例已在 testserver 上跑过）、`docs/browser-extension.md`（扩展安装、隐私和权限、排错、卸载）、`docs/architecture.md`（架构）；`docs/README.md` 改为文档索引。新文档是英文，原有中文文档保留。
- 截图放进 `docs/images/`（真实界面 + 示例数据渲染，窗口外框是模拟的）。
- 许可证：用户选择 MIT。新增 `LICENSE`，`Cargo.toml` 的 `license` 从 `UNLICENSED` 改为 `MIT`。
- 新增 `CONTRIBUTING.md`、`SECURITY.md`、`CODE_OF_CONDUCT.md`、根目录 `CHANGELOG.md`（面向用户的版本更新记录，本文件继续做开发日志）、Issue 表单（Bug、功能建议）和 PR 模板。
- 更新 `docs/release.md` 和 `safari/README.md`：macOS 15 起右键 → 打开不能再绕过 Gatekeeper，要到"隐私与安全性"里点"仍要打开"；Safari 17 起"允许未签名的扩展"在 设置 → 开发者 里，退出 Safari 后会重置。

## 2026-12-12 · 合并 main（macOS 原生界面）

- 解决和界面打磨的冲突："重新下载"按钮接入新的详情面板；两边新增的任务管理器测试都保留。

## 2026-12-12 · 修复：同名文件被覆盖、同名任务互相写坏、远端变化后卡死；下载文件加隔离标记

- **同名文件不再被覆盖**：以前只要任务带了文件名（新建对话框总会带上探测到的名字，浏览器接管也会带），下载完成时就直接替换同名的已有文件，设置里的"自动改名"不起作用，"文件已存在"提示里的"保留两者"也一样会覆盖。现在默认存成 `名字 (1).扩展名`，只有选了"替换"或冲突策略设为"覆盖"才替换。引擎新增 `Output::Named`；任务和数据库新增 `overwrite`；命令行 `ydm task add -o 名字` 同样不再覆盖，新增 `--overwrite`。
- **同名任务不再写进同一个 `.part`**：引擎记录正在下载的目标文件，选名字和占用在同一把锁里完成；任务管理器另外告诉引擎哪些名字属于暂停、失败、排队中的任务（包括不支持续传、暂停后磁盘上没有 `.part` 的任务和等待合并的视频）。两个"替换"任务指向同一个文件时，后一个报"另一个下载正在保存到这个文件"，不再把两份内容混在一起还显示"已完成"。
- **重新下载**：远端文件变化、校验值或大小不符之后，以前继续和刷新地址都会再失败。新增 `Manager::restart`、桌面端详情面板的"重新下载"按钮和 `ydm task restart`：删掉未完成的数据，从头下载；已完成的文件保留，新文件另起名字。
- **隔离标记**：任务完成后通过系统 API（`NSURLQuarantinePropertiesKey`）给文件加上 `com.apple.quarantine`，记录下载地址和来源页面（去掉账号密码），和 Safari/Chrome 一样，打开下载的 App、安装包、磁盘映像前 Gatekeeper 会检查。只在 macOS 上生效，失败只记日志。

## 2026-12-12 · 修复：`ydm task run` 偶尔在任务刚开始时就退出

- Intel CI 上 `task_commands_add_run_list` 失败：`run` 结束时任务还是"排队中"。原因是 `Manager::wait_idle` 只看"正在运行的表"和"排队中"：任务刚被标成"下载中"、还没登记到运行表（或刚从运行表移除、还没写结果）的一瞬间，它会以为已经空闲而返回，进程退出后下次打开又被崩溃恢复改回排队。现在"下载中"也算忙（崩溃留下的"下载中"在打开时已被改回排队，不会卡住）。
- 新增确定性测试 `wait_idle_waits_for_tasks_marked_downloading`（修复前失败，修复后通过）。

## 2026-12-12 · 界面改为 macOS 原生风格

- 一体化标题栏工具栏：红绿灯和工具栏同一行，标题显示当前分类和统计（任务数、正在下载、总速度），按钮改为 SF Symbols 风格图标，新增搜索框（⌘F）。
- 侧边栏用系统毛玻璃材质（macOS），带图标，选中改为浅灰圆角；外观设置同步到原生窗口。
- 列表更紧凑（24px 行高），文件类型和状态图标，圆角内缩选中、失焦变灰，细圆角进度条带平滑动画；空列表、空分类、搜索无结果都有提示。
- 详情面板、按钮、输入框、下拉框、设置页签（分段控件）和对话框统一成 macOS 样式；跟随系统强调色。
- 没有新增依赖：图标是自绘 SVG，毛玻璃和标题栏用 Tauri 2.13 自带配置（`tauri.macos.conf.json`）。

## 2026-12-12 · CI：修通用版打包；Safari 构建通过

- 通用版（Apple Silicon + Intel）打包时，Tauri 分别编译两个架构，每次都要找对应架构名字的原生宿主文件；`scripts/bundle.sh` 现在除了合并好的通用版，也放一份各架构的。
- Safari 构建任务已通过。

## 2026-12-12 · CI：Safari 构建固定 bundle id

- 转换器只给扩展用了指定的前缀，主程序的 id 按名字另起（`app.ydm.desktop.YDM-for-Safari`），Xcode 要求扩展 id 以主程序 id 开头而拒绝构建。`scripts/safari.sh` 现在把两者固定为 `app.ydm.desktop.safari` 和 `app.ydm.desktop.safari.Extension`。

## 2026-12-12 · CI：Safari 构建设最低系统 macOS 12

- 转换器生成的工程默认面向很旧的 macOS，Swift 转发代码用到的启动 API 需要 10.15+，编译失败。`scripts/safari.sh` 现在把最低系统设为 macOS 12（Safari 16.4 本来就要求 macOS 12 以上）。
- Intel 和 Apple Silicon 的全部测试已通过。

## 2026-12-12 · 修复：下载完成后偶尔残留 `.ydm` 状态文件；测试提速

- 引擎修复：定时保存进度的任务原来在下载结束时被直接中止，但已经交给后台线程的那次保存不会停，磁盘慢时会在下载完成、状态文件清掉之后又把 `.ydm` 写回来（Intel CI 上 `multi_connection_download_is_correct` 抓到）。现在改为发信号让它保存完当前这次再退出，并等它结束。
- 构建配置：开发/测试构建里依赖库和 testserver 用 `opt-level = 2`。之前整套下载测试并行跑时 CPU 占用高（本机 1.08 秒 → 0.14 秒），慢的 Intel CI 机器跑不动，计时类测试超时。没有改任何测试条件，只给两个断言加了失败时的诊断信息。

## 2026-12-12 · CI：修 Safari 构建

- 新版 Xcode 的转换模板不再生成扩展的 `.entitlements` 文件（改用 `ENABLE_APP_SANDBOX` 构建设置），`scripts/safari.sh` 找不到文件就失败了。现在找不到时自己生成一个（沙盒 + YDM 目录的访问例外），并把扩展目标的 `CODE_SIGN_ENTITLEMENTS` 指向它。
- Intel CI 去掉 ffmpeg 后已通过。

## 2026-12-12 · CI：Intel 不再从源码编译 ffmpeg

- Intel 运行器上 `brew install ffmpeg` 没有预编译包，要从源码编译，卡了一个多小时，后面的 CI 全部排队。现在只在 Apple Silicon 上装 ffmpeg 并强制跑合并测试；Intel 照样跑全部测试，只是 ffmpeg 合并测试自动跳过。
- CI 加了 `concurrency`（新推送取消旧的运行）和 60 分钟超时；取消了卡住的旧运行。

## 2026-12-12 · Phase 7 完成：Safari 扩展

- Safari：新增 `extension/manifest.safari.json`（无下载权限，Safari 16.4+）；因 Safari 没有下载 API，内容脚本接管文件链接点击交给 YDM（按住 Option 点击仍由 Safari 下载，YDM 未运行时回退给浏览器）。
- `safari/SafariWebExtensionHandler.swift`：把扩展消息转发到 YDM 的本地 socket，YDM 没开时自动启动它。
- `scripts/safari.sh`：用 Xcode 的 `safari-web-extension-converter` 生成工程、换入转发代码、加沙盒例外权限并构建；CI 新增 `safari` 任务构建未签名版。
- 扩展测试新增 Safari 清单和点击接管规则（共 16 个）；`./scripts/check.sh` 和 Chromium 端到端测试通过。
- PROGRESS.md 写入 Phase 7 小结，SPEC 的全部阶段完成。

## 2026-12-12 · Phase 7 进行中：打包、签名说明、国际化、空闲性能

- 用户确认 Phase 7 方案：Safari 用 Xcode 转换 + Swift 转发；自动更新加 `tauri-plugin-updater`；密码存钥匙串加 `keyring`。
- 打包：`scripts/bundle.sh [--universal]` 构建 YDM.app 和 DMG，原生消息宿主打进 `YDM.app/Contents/MacOS/`（`tauri.bundle.json` 的 `externalBin`）。CI 新增 `bundle` 任务构建通用版未签名 DMG 并上传为 Artifact，同时检查宿主在包里能运行。
- 文档 `docs/release.md`：签名、公证（Apple ID 或 API 密钥）、CI 里用的 Secret、浏览器商店上架注意事项。
- 国际化：菜单栏菜单和系统通知跟随语言设置（未设置时跟随系统），改语言后菜单立即更新。
- 性能：没有下载时界面每 3 秒取一次进度（下载中仍是 0.5 秒），降低空闲 CPU。
- 钥匙串（新依赖 `keyring`，只在 macOS 编译）：任务密码存进钥匙串，数据库只留用户名；engine 新增 `SecretStore` 接口，测试用内存实现验证数据库文件里没有密码。
- 自动更新（新依赖 `tauri-plugin-updater`）：从 GitHub Releases 的 `latest.json` 检查，启动时自动检查（可关）、设置里可"立即检查"，有新版时顶部提示"安装并重启"；公钥在编译时通过 `YDM_UPDATER_PUBKEY` 注入，发布步骤见 `docs/release.md`。

## 2026-12-12 · Phase 6 完成：计划任务、剪贴板、站点抓取、界面接入

- 计划任务：按队列设定开始/停止时间和星期；开始 = 继续队列里暂停的任务，停止 = 暂停（进度保留）；队列完成后可睡眠（`pmset sleepnow`）、关机（AppleScript 控制 System Events，第一次需要用户允许）或退出，执行前 60 秒倒计时可取消。本地时间通过 SQLite 取得，不新增依赖。
- 剪贴板监视（默认关）：复制可下载链接时弹出新建对话框。
- 站点抓取：按扩展名收集网页上的文件链接，可跟随同站链接多层；应用工具栏"站点抓取"、CLI `ydm grab`。
- 文件已存在：设置里可选自动加序号 / 替换 / 询问。
- 桌面应用：新建对话框支持批量模板、FTP 地址、登录（401 自动提示）、校验值；设置新增"网络"（代理）和"计划任务"页。
- CLI：`ydm expand`；`download`/`probe` 加 `--proxy --user --password`，`download` 加 `--checksum`；`task add` 自动展开批量模板。
- testserver：`/dl/{name}`、`/site/*.html`。
- 测试：Rust 共 196 个（新增站点抓取、计划任务、CLI 高级功能 4 个等），前端 12 个，扩展 14 个；`./scripts/check.sh` 全部通过。
- 文档：`docs/advanced.md`。

## 2026-12-12 · Phase 6 进行中：认证、代理、校验、FTP（引擎）

- 新依赖（用户已确认）：reqwest 的 `socks` 特性、`md-5`、`sha2`（改为引擎正式依赖）、`suppaftp`（只开 tokio 明文 FTP）。
- 认证：HTTP Basic 和 Digest（MD5 / SHA-256，含 `-sess`，`qop=auth`）。先发一个不带认证的请求拿到服务器的质询，之后每个分段连接各自算 Digest 响应。也支持写在 URL 里的 `user:pass@`（会从 URL 中去掉）。任务里保存账号，密码不会出现在发给界面的任务信息里。
- 代理：跟随系统（默认）、不用代理、手动 HTTP / HTTPS / SOCKS5（`socks5h://` 让代理解析域名），可带账号密码；`Engine::set_proxy` 运行中切换，之后开始的下载立即生效。
- 校验：下载完成后可选校验 MD5 / SHA-256（写法 `sha256:…`、`md5:…` 或直接贴十六进制），不一致时任务失败并保留文件。
- FTP：`ftp://[user[:pass]@]host/path`，服务器支持 `SIZE` 时多连接分段（每段一条控制连接，`REST` + `RETR`），和 HTTP 共用动态切分、续传、限速和主机限连；不支持 `SIZE` 时单连接下载。5xx 回复（文件不存在、登录失败）不重试。
- testserver：`/file?auth=basic|digest|digest-sha256`；作为 HTTP 代理时统计 `/stats/proxied`；新增 SOCKS5 代理（`testserver::socks`）和 FTP 服务器（`testserver::ftp`）。
- 测试：新增 `engine/tests/features.rs` 13 个、任务管理器认证与校验测试 1 个、批量模板测试 1 个。`invalid_inputs_are_rejected` 和 CLI 的 `cli_probe_and_errors` 原来用 `ftp://` 当作不支持的协议，现在 FTP 已支持，改用 `gopher://`，测试意图不变。

## 2026-12-12 · Phase 5 视频

- 新依赖（用户已确认）：`aes`、`cbc`（AES-128 解密）、`roxmltree`（解析 DASH mpd）。
- engine `media`：
  - HLS：解析 master/media 播放列表（清晰度、独立音轨、字节范围、`EXT-X-MAP`）；流式解密标准 AES-128；识别 DRM 并拒绝（SAMPLE-AES、FairPlay、Widevine、PlayReady），提示"受 DRM 保护，无法下载"。
  - DASH：静态 mpd，支持 `SegmentTemplate`（`@duration` / `SegmentTimeline`）、`SegmentList`、`SegmentBase` 和整文件；遇到 `ContentProtection` 拒绝。
  - 下载：分片并发（共享主机限连和限速、失败重试），按分片续传；ffmpeg 运行时检测（PATH、Homebrew 路径、设置、`YDM_FFMPEG`），无损合并（`-c copy`），开始前没找到 ffmpeg 就提示 `brew install ffmpeg`。
- 可选 yt-dlp：装了就用它解析网页里的视频地址，再由 YDM 多线程下载视频轨和音轨并合并；DRM 格式拒绝。
- 任务管理器支持视频任务：分类为"视频"；链接过期时可刷新地址，继续用已下载的分片。新增 `ydm video` 命令（`--list` 列出清晰度，`-q` 选择，`--ytdlp`）。
- 桌面应用：新建对话框识别 m3u8/mpd 和 yt-dlp 能解析的网页，可选清晰度和音轨，文件名默认取网页标题；设置新增"视频"页（ffmpeg、yt-dlp 路径和状态）；详情显示分片进度。
- 扩展：用 `webRequest` 只读嗅探视频/音频、`.m3u8`、`.mpd`，图标上显示数量，弹窗列出本页媒体；网页视频上浮出"用 YDM 下载此视频"按钮，`blob:` 播放器对应到页面加载的播放列表。
- testserver：合成 HLS/DASH 服务，支持多清晰度、独立音轨、AES-128、init 段、字节范围、四种 DASH 寻址方式、DRM 标记、直播、分片失败和链接过期注入；`/static/` 用于提供真实媒体。
- 测试：Rust 共 160 个，新增媒体集成测试 14 个，其中两项现场用 ffmpeg 生成真实 HLS/DASH 并用 ffprobe 验证；扩展 14 个；前端 9 个。CI 安装 ffmpeg 并设 `YDM_REQUIRE_FFMPEG=1`，真实媒体测试不允许跳过。
- 文档：`docs/video.md`。

## 2026-12-12 · Phase 4 浏览器集成

- 原生消息宿主 `ydm-native-host`：Chrome/Firefox 原生消息（4 字节长度 + JSON，单条最大 1 MiB），每条消息原样转发到 YDM 的 Unix socket（`~/Library/Application Support/YDM/ydm.sock`，权限 0600）；YDM 没运行时在后台启动它并最多等 15 秒；连不上就回 `app_unavailable`。支持 `--install`、`--check`、`--uninstall`、`--version`。
- 宿主清单：YDM 每次启动都检查并写入 Chrome、Chromium、Edge、Brave、Vivaldi、Firefox 的 `NativeMessagingHosts` 目录（只写已安装的浏览器，内容没变就不动）；设置 → 浏览器 显示每个浏览器的状态，并有"修复浏览器集成"按钮。
- 消息协议带版本号（v1）：hello（返回接管规则和 YDM 版本）、get_rules、download、download_many；版本不一致时扩展图标显示"!"并提示更新。
- YDM 端：接管的下载按设置弹出新建下载对话框（带上浏览器 Cookie/Referer/User-Agent 去探测和下载）或直接开始；窗口没打开时先排队；对话框里有同名"链接已过期"任务时可一键用新链接刷新。
- MV3 扩展（`extension/`）：按扩展名/最小大小/域名黑白名单接管下载，取消并擦除浏览器下载；Option+点击不接管；YDM 不可用时把下载还给浏览器；右键"用 YDM 下载此链接 / 此媒体 / 页面上的所有链接"（勾选页可筛选）；弹窗显示连接状态和接管开关；中英文；Chrome 和 Firefox 两份清单，`extension/build.sh` 生成 `dist/chrome`、`dist/firefox` 和 zip。
- 测试：宿主 12 个、IPC 4 个、扩展 12 个；`scripts/extension.sh` 加入 `check.sh`（CI 会跑）；`--e2e` 在真实 Chromium 里验证接管全流程。
- 文档：`docs/browser-integration.md`（安装步骤、功能、协议）。

## 2026-12-12 · 修复：限速调整不能立即生效

- macOS CI 发现：限速状态下积累的等待时间较长（macOS 上单次读到的数据块更大），把限速改成不限后仍要等完旧的等待。现在修改限速会清掉累积的欠额，等待中的连接每 50 ms 检查一次限速是否变化。新增单元测试。

## 2026-12-12 · Phase 3 桌面应用（Tauri 2 + React，框架待用户最终确认）

- engine：分类规则 `category`（压缩包/文档/音乐/程序/视频/其他，按扩展名、最长匹配，规则可编辑，每类可设保存目录）；任务记录分类，完成后按真实文件名修正"其他"。
- engine：`settings::Settings`（JSON，缺字段用默认值、越界自动修正）；重复下载检测 `find_duplicates`（同 URL 或同目标路径）；`pause_all`/`resume_all`/`all_progress`；数据库自动迁移（新增 `category` 列）。
- 新 crate `app/src-tauri`（`ydm-app`）：Tauri 命令（任务增删改、探测、队列、设置、打开文件/在访达中显示）、事件转发、系统通知（完成/失败/链接过期）、菜单栏图标（显示总速度、全部暂停/继续、退出）、关闭窗口后驻留菜单栏、点 Dock 图标恢复窗口、单实例、睡眠唤醒后立即重试失败任务、tracing 按天滚动日志写到 `~/Library/Logs/YDM/`。
- 前端（React + TypeScript + Vite）：左侧分类和队列（含计数、新建队列）；任务列表虚拟滚动（上千任务流畅），列可排序、可拖动调整宽度（记住宽度），多选（⌘/⇧）；详情面板 IDM 式彩色分段条（每个连接一种颜色，实时显示切分）、单任务限速；新建下载对话框（自动探测文件名/大小/是否支持续传、按分类选目录、连接数、队列、是否立即开始、重复提示、多链接批量添加）；设置（常规、速度、分类规则编辑、浏览器接管规则、外观、语言）；拖放链接到窗口；快捷键（⌘N、⌘,、⌘A、⌘V 粘贴链接、空格暂停/继续、⌫ 删除、回车打开、⌘R 在访达中显示）；中英文；深色模式跟随系统或手动。
- 前端单元测试（vitest）7 个；`scripts/frontend.sh`，CI 增加 Node 并先构建前端。
- 新依赖：`tauri` 2.13、`tauri-plugin-dialog`、`tauri-plugin-notification`、`tauri-plugin-single-instance`、`tracing-appender`；npm：react、@tauri-apps/api、@tauri-apps/plugin-dialog、@tanstack/react-virtual、vite、vitest、typescript。
- 截图（在浏览器里用模拟数据渲染）：项目文件 `screenshots/`。

## 2026-12-12 · Phase 2 引擎进阶

- 动态分段：空闲连接先领取没人做的段，再把剩余最多的段从剩余部分中点切开（剩余量需大于 `min_split`，默认 1 MiB）；原连接每次写入前重读结束位置，切分线程安全。续传时段数少于连接数也会自动切分。
- 慢连接：每秒统计各连接速度，低于"活跃连接平均值"和"近期峰值"中较大者的 30% 连续 5 秒（可配置），就断开重连；剩余不足 512 KiB 时不处理。
- 按主机限连：同一主机所有任务共享连接上限（默认 16）。遇到 429/503/连接被拒，自动把该主机并发降 1 并按 `Retry-After`（默认 1 秒）退避；平稳 30 秒后逐步恢复。
- 限速：令牌桶，全局（`Engine::global_limit()`）和单任务（`DownloadRequest::rate_limit`）两级，运行中修改立即生效。
- 状态存储抽象 `StateStore`：独立下载继续用 `.ydm` 文件（`FileStore`），任务管理器用 SQLite。
- SQLite（`rusqlite`，内置 SQLite，WAL 模式）：任务、队列、每段进度表；进度每秒落盘一次。
- 任务/队列管理器 `Manager`：添加、暂停、继续、删除（可选删除文件）、多队列和各自并发上限、任务排序、单任务限速、事件订阅、`wait_idle`、`shutdown`。
- 崩溃恢复：打开数据库时把上次停在"下载中"的任务放回队列并续传；正常退出时运行中的任务保持排队，下次启动继续。
- 刷新下载地址：403/410/401 → 任务进入"需要刷新地址"；`refresh_url` 换新链接后保留已下载数据继续，若新链接文件不同（大小/ETag 不符）则报"远端文件已变化"。
- 临时错误自动重试：一次运行失败后隔一段时间（默认 30 秒，最多 10 次）自动重新排队；`retry_failed()` 供睡眠唤醒/网络恢复时立即重试。
- 磁盘满、无写权限、只读文件系统给出明确错误信息。
- cli：`ydm task add/list/run/pause/resume/remove/refresh/limit/queues/queue-add`（`--db` 指定数据库）。
- testserver：`slow_first`/`slow_rate`（前 N 个请求限速）、`retry_after`、`/stats/concurrent`（最大并发）。
- 测试：共 108 个，新增动态分段、慢连接重连、主机限连（含跨任务共享）、429 退避、全局/单任务限速实时调整、队列并发与排序、暂停续传、模拟崩溃后恢复、链接过期刷新、刷新到不同文件被拒、自动重试、删除任务等。
- 新依赖：`rusqlite`（bundled）。

## 2026-12-12 · Phase 1 引擎核心

- engine：探测（HEAD，失败或没明确声明 Range 时用 `GET Range: bytes=0-0` 验证），能拿到大小、Range 支持、ETag、Last-Modified、Content-Disposition 文件名（支持 `filename*` UTF-8）、重定向后的地址。
- engine：静态多段下载，预分配 `.part`，各连接 `write_all_at` 定位写；每连接缓冲 256 KiB 或 200 ms 写一次。
- engine：强制 HTTP/1.1，保证一段一条 TCP 连接（HTTP/2 会把所有段复用到一条连接上，单连接限速就绕不过去）。
- engine：续传。状态文件 `<文件>.ydm`（JSON，原子写入），每秒先 `sync_data` 再落盘；续传时用 `If-Range` 校验，远端文件变了就报 `RemoteChanged`，`--restart` 可以重来。
- engine：指数退避重试（默认 8 次，有进展就重置计数）；区分可重试（超时、断开、408/429/5xx、短包）和不可重试（404、403、410、本地 I/O 错误）。探测也会重试。
- engine：不支持 Range 或大小未知时单连接下载，出错从头重试。
- engine：文件名冲突自动加 ` (1)`；文件名清洗（去掉路径、冒号、控制字符，限制长度）。
- engine：`Progress` 快照（总量、已下载、每段起止和位置、活跃连接数），`CancelToken` 暂停。
- cli：`ydm download`（`-n` 连接数、`-d`/`-o`、`-H` 请求头、`--retries`、`--restart`、`-q`），实时进度条和分段图，Ctrl-C 暂停后重跑即续传；`ydm probe`。
- testserver：新增 `If-Range`、`drop`（中途断开）、`key`/`fail`/`fail_after`/`fail_status`（注入错误）、`head=0`、`/stats` 请求计数。
- 测试：75 个，包括 SIGKILL 杀进程后重跑续传、反复断线、503 重试、403 不重试、远端变化检测、8 连接突破单连接限速。
- 基准：见 `docs/benchmarks.md`，限速 1 MiB/s 时 8 连接 8.0 MiB/s，和 aria2c 持平。
- 新依赖：`serde`、`serde_json`（状态文件，Phase 2 换 SQLite 后仍用于原生消息等）。

## 2026-12-12 · Phase 0 脚手架

- Cargo workspace（engine、cli、native-host、testserver），SPEC.md、CLAUDE.md、PROGRESS.md。
- testserver 基础版：Range 开关、单连接限速、ETag/Last-Modified、Content-Disposition、无 Content-Length、重定向链。
- fmt/lint/test/check 脚本，macOS（Apple Silicon + Intel）GitHub Actions CI。
