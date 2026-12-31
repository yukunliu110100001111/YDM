# 跨平台安装、凭据和文件恢复

本页适用于当前源码。公开的 0.1.0 macOS 预览版没有这些迁移保护。

## 升级前

1. 暂停任务，完全退出桌面端和 `ydm task run`。确认没有第二个客户端正在改写同一个库。
2. 保留应用数据目录的备份，包括 `ydm.db`、同目录数据库辅助文件、`settings.json`。保留所有在途下载的 `.part` 和 `.ydm` 文件。备份可能含有旧版明文凭据。
3. 安装到独立的程序目录。升级后从原数据路径打开应用，解锁系统凭据库，再确认任务、代理和队列。
4. 回退前先关闭新版。程序包回退只恢复应用文件。需要回退数据时请保留当前库，使用升级前的匹配副本，避免让旧客户端改写新库。

| 系统 | 默认数据目录 | 登录信息和请求头 | 本机开发包 |
| --- | --- | --- | --- |
| macOS | `~/Library/Application Support/YDM` | 钥匙串 | DMG |
| Windows | `%LOCALAPPDATA%\YDM` | 凭据管理器 | 当前用户安装的 NSIS EXE |
| Linux | `$XDG_DATA_HOME/YDM`，默认 `~/.local/share/YDM` | 当前会话 D-Bus 上的 Secret Service | deb |

程序不自动在三端同步数据。任务凭据绑定数据库路径、任务编号及请求来源。代理密码绑定配置路径、代理地址和用户名。把库或配置复制到其他路径后无法直接复用旧凭据。先备份，再通过新链接、浏览器接管或重新输入登录信息恢复。不要把配置文件单独复制到新机器并期望其自动使用原系统的密钥。

## 登录与恢复

- 新建任务和更换链接时，任务管理器先写入并读回系统凭据，再提交 SQLite。失败时保留原任务。任务密码、Cookie、Authorization 和其他自定义请求头统一处理。旧库在以可写模式打开时尝试迁移，`task list` 和 `task queues` 是只读操作。
- macOS 旧版的 `task-N` 没有数据库归属信息。只有原默认路径可读取。迁移后保留旧条目，避免误删其他旧库的凭据。Windows 长请求头拆分存储，缺少一片或内容不匹配都会停止读取。
- 旧明文迁移失败时，保留原记录并阻止相关任务匿名运行。请解锁密钥库，重新打开应用或重试任务。若凭据永久丢失，可重新捕获，或在换链时显式选择仅用新链接，重新验证后再确认。删除时无法证明归属的条目和系统拒绝删除的旧凭据可能留在密钥库中。
- Linux 编译需要 `libdbus-1-dev`。凭据读写需要当前用户会话中的 Secret Service，例如已解锁的 GNOME Keyring。未配置凭据服务也可下载无需登录和请求头的公开文件。
- 代理密码框留空可保留原地址和用户名的密码。切换为系统代理或直连时不使用保存的密码。单独勾选清除，或修改地址、用户名会解除旧绑定。无法读取手动代理登录信息时，桌面端在启动任务前停止。解锁系统服务后重新打开。若已永久丢失代理凭据，请先保存配置备份，再移除无效的 `proxy_secret` 引用并在设置中重新输入密码。
- **隐私边界**。用户名、下载路径、原始链接的路径和查询参数仍可能出现在任务库和续传文件中。签名链接也可能授予访问权限。迁移不会清除旧备份、日志、磁盘快照和所有历史页。请勿公开数据库或续传文件。命令行优先使用 `YDM_PASSWORD`，避免把密码留在历史和进程参数中。

## 文件身份

Windows 使用打开的文件句柄检查卷序列号、文件 ID、长度和链接数，拒绝重解析点及多硬链接文件。Unix 使用设备号和 inode。续传时要求打开的写入文件与路径身份一致。删除已完成文件还会比较记录的最后修改时间。后台进度只提交已完成的写入。

旧 Windows 部分文件若只有创建时间或完全缺少可信标记，会保留原件并拒绝续传、重启覆盖和删除。请为新任务选另一个文件名。直接下载也可以在退出 YDM 后成对保留 `.part` 和 `.ydm` 再重新下载。旧 Unix JSON 续传文件继续兼容。

文件身份检查不能发现所有对同一个文件的原位修改。来源提供 SHA-256 时请在新建任务中填写校验值，或使用 `ydm download --checksum sha256:…`。

## 构建和安装检查

先按[源码构建说明](workspace.md#source-builds)准备 Rust 和 Node 环境，在对应系统的仓库根目录执行以下命令。Windows 请使用 PowerShell、Python 3 和 7-Zip。Linux 需要 `dpkg-deb`。

```sh
python3 scripts/package.py --debug
python3 -B scripts/test_packages.py -v
```

输出位于 `target/debug/bundle` 的 `dmg`、`nsis` 或 `deb` 目录，含包摘要和内容清单。此命令生成本地开发包，不安装程序，不使用生产签名密钥，不发布。Windows 默认程序目录名为 `YDM Desktop`，避开任务库。卸载时宿主仅清理仍指向本次安装的浏览器登记。

`local_install.py` 用于独立目录验证和受控回退。默认只检查通过可信渠道取得的 SHA-256。请从可信渠道独立获取公钥。仅在明确使用 `--apply`、指定专用目录、公钥和对应包的签名后才会解包切换。它不会代替系统安装器管理依赖、注册表、快捷方式和系统应用列表。未签名开发包无法走这条安装路径。

```sh
python3 scripts/local_install.py "$PACKAGE" --sha256 "$EXPECTED_SHA256"
python3 scripts/local_install.py "$PACKAGE" --sha256 "$EXPECTED_SHA256" \
  --apply --prefix "$PRIVATE_INSTALL_DIR" --public-key "$TRUSTED_PUB" --signature "$PACKAGE.sig"
```

第二条命令需要 `minisign`、Tauri 格式的公钥和对当前包的签名。升级时检查当前文件，验证暂存副本，保留 `previous-*`。要回退，请对该目录保留的安装包、`installer.sig` 和已知摘要重新运行同一流程。在线更新的版本绑定、签名和缓存约束见[发布说明](release.md)。

### 独立安装中断后如何恢复

请先关闭 YDM，再用原安装包、签名、可信公钥、摘要和相同的 `--prefix` 重跑上面的 `--apply` 命令。安装目录及其父目录需可写并位于同一文件系统。脚本在父目录使用 `.<目录名>.ydm-install.lock` 限制同一时间只有一个安装进程。退出时系统会释放锁，空锁文件可保留。临时解包在同级的 `.ydm-stage-*` 目录中进行，强退留下的暂存目录不会被重用或自动清理。

切换时脚本将旧版 `current` 改名为带随机编号和收据摘要的 `.ydm-switch-*`。如果此时中断，重试会检查收据、文件摘要和签名，重新解包比对程序。缺少 `current` 时先恢复旧版。新版已就位时，验证两个版本后将旧版归档到 `previous-*`。升级和恢复需要所提供的公钥能验证相关安装包。换签名密钥时请使用新的独立目录，并保留原目录以便回退。

遇到不明目录、多个切换记录、文件改动或仅剩旧式 `previous-*` 而没有切换记录时，脚本停止并保留现场。请勿按目录时间猜测版本或删除不明文件。可在新的专用目录中用可信安装包重新安装。运行 `python3 -B scripts/test_packages.py -v` 可复查模拟签名、模拟解包及两次改名间中断的测试，测试不调用系统安装器。

## 复测入口

- Windows 原生 NTFS 检查使用 `pwsh -File scripts/windows-ntfs.ps1`。需要将 TEMP 放在 NTFS 卷上。
- Linux 真实凭据测试需要 `gnome-keyring`、`dbus-x11`。执行 `cargo build --locked -p ydm-cli -p testserver` 后运行 `bash scripts/secret-service-smoke.sh`。脚本创建私有会话总线和临时用户目录。
- Linux 签名升级测试使用 `bash scripts/deb-upgrade-smoke.sh`。要求 `minisign` 和 `dpkg-deb`。只签名并提取临时测试数据，不执行包内文件。
- 普通文件系统上的进程中断、替换、硬链接、续传与 SHA-256 验证使用 `python3 scripts/cli-file-identity.py target/debug`。
- [性能对标](benchmarks.md)单独记录测试环境、连接数、样本和校验方法。

## 2026-12-20 本机验证

所有安装和下载验证使用独立临时目录或虚拟机。未操作现有下载库、浏览器配置或系统安装。构建沿用项目版本号 0.1.0，开发包不具备正式发布签名。

| 测试对象 | 已验证 | 未覆盖 |
| --- | --- | --- |
| Windows x64 GNU | 全工作区编译和 Clippy，嵌入前端的 PE 链接。对去除调试信息的副本核对入口、导入表、代码节、资源节。NSIS 解包后核对主程序、宿主和 WebView2 加载器 | Windows 本机安装和卸载、Win32 文件句柄和真实凭据管理器、浏览器注册、命名管道、MSVC 构建 |
| NTFS 数据卷 | Ubuntu 24.04 ARM64 内的 256 MiB 临时 NTFS 镜像，ntfs-3g。普通下载与 SQLite 任务分别在 491520 和 458752 字节处中断，校验恢复内容、拒绝同大小同时间替换、拒绝多链接删除 | 原生 NTFS 驱动的共享、重解析点与文件 ID 语义 |
| macOS ARM64 | 324 项 Rust、25 项前端、28 项扩展和 7 项安装测试。DMG 只读挂载后在隔离目录启动，真实宿主转交与 SHA-256 通过。中英文 React 页面验证密码框、清除动作和换链 | 真实用户钥匙串的授权交互、生产签名、公证、在线升级。DMG 升级成功路径使用模拟签名校验 |
| Ubuntu 24.04 ARM64 | 324 项 Rust 和 7 项安装测试。解开 deb 后启动并接收真实宿主转交。私有 D-Bus、GNOME Keyring、Xvfb 和 WebKitGTK 上验证代理密码迁移、跨重启代理与源站认证和 5100 字节 Cookie。核对设置、数据库、日志和结果文件。两版临时 deb 通过真实 minisign 验签和回退 | 其他发行版、浏览器沙箱、系统级包升级、线上签名更新 |

两份实际桌面包均通过本地宿主转交下载同一份 2 MiB 测试文件，SHA-256 为 `d87238e4ba01cf5162190632cc6f3b623819240d65c1da5dc7045e1363184d6a`。Linux 带双重认证的独立测试结果为 `9b6c492626822c4baa6d5d671da45046deffbb4e03ac2ca876d801a08818839e`，使用本地测试页调用真实 Tauri 命令。Windows 和 Ubuntu 原生 CI 入口已补齐，本次未运行远程工作流。

## 2026-12-31 Windows 复测

Windows 11 x64 上使用临时目录运行 `windows-ntfs.ps1`。直接下载和 SQLite 任务均在强制中断后恢复并通过 SHA-256 校验。硬链接、重解析点、旧检查点以及等长等时间替换件均得到保护。真实原生宿主通过本地命名管道连接模拟桌面端，确认了等待和任务保存两次回复。主程序、浏览器注册及 WebView2 仍需端到端验收。

Windows 单张 Wi-Fi 网卡上的 HTTPS 测速预检曾因读回的接口索引字节序错误而提前停止。修正后使用 4 个连接完成两轮，均核对了强 ETag、206、文件长度、SHA-256 和系统收包量。单卡结果无法回答同一热点下 USB 与 Wi-Fi 聚合是否更快。详见[测量方法](multipath.md)。

[跨平台 CI](https://github.com/yukunliu110100001111/YDM/actions/runs/53026055289) 在独立 Windows 环境通过 NTFS、凭据管理器跨 CLI 进程读取、安装包构建和内容检查。Ubuntu 通过临时 Secret Service、签名测试包升级与回退。安装包检查未执行真实的 NSIS 安装、升级或卸载。

## Windows 独立验收

可以从源码运行，也可以使用含 `ydm.exe`、`testserver.exe` 和同目录脚本的验收包。使用 64 位 Windows 测试账号和 Python 3.10+，确保 TEMP 指向 NTFS。核对来自可信构建的包摘要后执行。实际用户的库和凭据不参与测试。

```powershell
.\windows-ntfs.ps1 -YdmPath .\ydm.exe -ServerPath .\testserver.exe -IncludeVault
```

- 使用新目录、临时数据库和回环服务。核验 NTFS 卷与文件身份、额外硬链接、原大小原时间的替身文件、旧检查点、重解析点及恢复后的 SHA-256。若系统禁止创建符号链接，重解析点检查会单列 SKIP。
- `-IncludeVault` 让 CLI 用随机 Basic 密码与长 Cookie 建立临时任务。进程重启后向本地服务验证完整请求头，核对 Credential Manager 分片和删除结果。只允许访问随机测试 URL 对应的新任务键。未解锁、无凭据会话或清理失败都算未通过。

### 隔离安装、升级和卸载

`scripts/windows_acceptance.py --current CURRENT.exe --previous PREVIOUS.exe --output NEW_DIR` 使用已校验的 NSIS 及配套清单，生成随机产品标识的独立安装器。构建端需 Tauri、NSIS 插件和 7-Zip。传入两个内部版本同为 0.1.0 的不同构建时，仅给安装器设置 0.1.0 和 0.1.1 测试版本号。没有旧包时只验证修复。测试包禁止启动应用、登记浏览器和安装 WebView2。

在专用测试账号的验收包目录运行以下命令。`$pin` 使用构建端提供的清单 SHA-256。先检查只读预检输出，确认没有正在运行的 YDM 或冲突的注册项。第二条命令实际安装并卸载隔离产品，检查文件摘要、修复缺失宿主、HKCU 测试项、既有生产注册信息及哨兵文件。任一步失败时保留 JSON 报告，避免直接清理不明目录。

```powershell
.\windows-nsis-acceptance.ps1 -ManifestSha256 $pin
.\windows-nsis-acceptance.ps1 -ManifestSha256 $pin -Apply
```

这些检查不覆盖正式代码签名、线上更新、真实旧数据库迁移、WebView2 安装和浏览器接管。仍需在隔离的 Windows 账号完成 NSIS 生命周期测试与 IDM 同机对照。
