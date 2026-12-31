# 多网卡下载与带宽验证

## 使用范围

在桌面端打开「设置 → 网络」，选择「不使用代理」，勾选多网卡下载并保存。之后新启动或恢复的合格任务会重新发现网卡。默认关闭。开启后可能同时使用计费网络。需要 VPN、特定出口 IP 或企业代理时请保持关闭。改设置不会迁移正在运行的连接。

- Windows、macOS、Linux 共用 Rust 调度器。可组合有线、Wi-Fi、USB 网络或多条独立上网线路，不限手机型号。每个接口只选一个已启用的 IPv4 地址，需有可用默认路由。不同网卡可以在同一子网、共享同一网关。两个接口使用完全相同的源 IP 时跳过有歧义的地址。
- 自动模式只处理多连接、支持 Range、有强 ETag 的公开 HTTP(S) 文件。只剩一张网卡、仅有 IPv6、代理模式、登录信息、查询参数、自定义请求头、无 Range 或弱验证器均保留原下载路径。FTP、播放列表和单个 TCP 流不跨卡拆分。绑定模式检测到分段重定向或身份改变会停止。
- 任务详情显示各卡实时速率、合计速率、已写入占比、活动连接、失败和冷却状态。暂停前已存在的文件字节不计入本次分流。系统接收量还包括 TLS、重传等开销，不能直接当作文件速度。加速收益需要同一网络下的单卡对照，见下面的诊断工具。

续传时还会检查最终资源的来源、路径和服务器验证器。重定向目标改变或原来没有验证器、现在才提供时会停止续传。强 ETag 相同且来源、路径不变时允许签名查询参数轮换。即使直链和大小不变，缺少强 ETag 和有效 Last-Modified 日期时也只使用一次响应。分段请求中断后如已写入数据，YDM 会保留断点并要求明确重新下载。所有网卡上的数据请求都拒绝再次跳转、版本标识缺失和区间或长度不匹配。对重要文件请设置可信的 SHA-256。

## 如何判断同一个热点有没有收益

[Apple 标注的标准版 iPhone 17 USB 2 上限是 480 Mb/s](https://support.apple.com/en-us/125089)，文件下载还需要扣除协议开销。先按 [Apple 个人热点说明](https://support.apple.com/en-gb/111785) 准备 USB 连接并连上同一热点的 Wi-Fi。Windows 上确认两张网卡都保持在线，且各自具有不同的 IPv4 地址。不要仅凭两个图标、不同出口 IP 或理论链路速率推算收益。

在包含下面脚本与 CLI 的目录运行。需要 Python 3.10+。接口名用第一条命令的实际输出。测试源为公开静态归档，只读下载并对照 [Node.js 发布摘要](https://nodejs.org/dist/v22.14.0/SHASUMS256.txt)，不会执行归档内的程序。示例每个文件 29,893,360 字节，两卡两轮共约 171 MiB 净载荷。预算只约束计划文件量，不含探针、TLS、重传、可能的重复分片和系统后台流量。请先核对流量余量。仅查看接口不下载。

```powershell
.\ydm.exe interfaces
$source = "https://nodejs.org/dist/v22.14.0/node-v22.14.0-linux-x64.tar.xz"
$hash = "69b09dba5c8dcb05c4e4273a4340db1005abeafe3927efda2bc5b249e80437ec"
python -B benchmark_multipath.py --ydm .\ydm.exe --url $source --size 29893360 --sha256 $hash --interface "Ethernet" --interface "Wi-Fi" --connections 4 --runs 2 --budget-mib 192 --output .\network-test
```

源码树中脚本在 `scripts/`，CLI 可用 `cargo build --release --locked -p ydm-cli` 构建。运行时可打开新目录中的 `index.html` 查看速率曲线和分流比例，结束后保留逐轮 `report.json`。脚本支持单卡验证和多次传入 `--interface`，总连接数保持不变，需至少等于网卡数。各卡分别测试，然后聚合，下一轮反序。预检拒绝非公网、不同强 ETag 和不正确的 206 响应。每次独立验证文件长度、CLI 校验和第二次 SHA-256。网卡身份变化、分配到的字节为零、失败或系统收包量明显偏离时不给出增益。

**收益 = 聚合有效速率中位数 ÷ 最快单卡有效速率中位数 − 1。** 双卡都有收包且合计接近两条独立上限，说明单接口限制可能是主要瓶颈。两卡都在传输而总量停在最快单卡附近，可能受共享蜂窝带宽、热点转发、运营商、CDN 或目标磁盘限制。再用不同 CDN、大文件和不同时段复测。用两部手机或有线宽带加热点做独立出口对照，能进一步排除同一个热点的共享限制。小文件、信号波动和冷启动都会影响短测试，不能只靠一轮锁定蜂窝网络瓶颈。

## 实现与限制

1. `engine/src/network.rs` 只读枚举系统物理接口与默认路由。Windows 使用系统 PowerShell 的 NetAdapter/NetTCPIP 模块，并排除弱主机发送或接收。Linux 依赖 iproute2 和 sysfs。macOS 使用 networksetup、ifconfig 与 netstat。发现常见 VPN 接管时不启用自动分流。这些检查无法覆盖任意按目标配置的路由策略。
2. `download.rs` 保留 reqwest HTTP/1.1 与每个任务原有的总连接数。自动模式校验公网 IPv4 解析并对各连接池固定同一目标，仍使用原域名执行 TLS 校验。分段请求禁用自动跳转。每个连接池绑定对应源 IPv4。Linux 和 macOS 还绑定设备。当前 reqwest 0.13.5 的 Windows 接口只有源地址绑定，下载套接字尚未设置 `IP_UNICAST_IF`。Windows 测速预检通过 Winsock 按网络字节序写入接口索引，绑定源地址后按主机字节序读回索引。连接前后均核对索引和源地址，任何一项不符就停止。[Microsoft 对 IP_UNICAST_IF 的说明](https://learn.microsoft.com/en-us/windows/win32/winsock/ipproto-ip-socket-options) 只保证发送接口，所以还要核对每张卡的接收计数。程序不改路由、跃点值或系统代理。
3. `multipath.rs` 按活动请求数、已完成请求的有效吞吐和响应头等待时间加权。沿用 `Progress::claim_work` 动态拆分，沿用全局和主机限流、定位写、断点和 SHA-256。网络错误进入指数冷却，同一故障的并行失败合并计时。冷却期间新请求最多 2 MiB，便于重新选卡。恢复后在下一个分段边界尝试。HTTP 429/503 保留主机退避。失败计数不能作为 TCP 丢包率。IP 变化或新插入网卡需暂停再恢复。
4. 单连接场景需要两端支持 [MPTCP](https://www.rfc-editor.org/rfc/rfc8684.html)，或让受控的远端代理与本地端分别负责调度、重组和拥塞控制。YDM 现有 HTTP/SOCKS 代理只转发连接，单个代理不能单方实现此功能。该方案增加服务器费用、额外时延和信任边界，当前版本仅在应用内分流多个独立请求。

## Windows 同机 IDM 对照

仅在已装好并配置 IDM 的一次性测试账号使用。确认 IDM 已退出、无其他队列工作，两个客户端使用相同直连环境、相同总连接配置和同一存储卷。运行会在该测试账号产生 IDM 历史。按 [IDM 官方命令行文档](https://support.internetdownloadmanager.com/support/command_line.html) 启动指定 URL，不会批量启动队列。沿用已有 IDM 连接配置，不会修改设置或强制结束 IDM。下面另需约 114 MiB 净载荷，和上面的多网卡测试分开计算。

```powershell
python -B benchmark_idm.py --ydm .\ydm.exe --idm "C:\Program Files (x86)\Internet Download Manager\IDMan.exe" --url $source --size 29893360 --sha256 $hash --connections 8 --runs 2 --budget-mib 128 --dedicated-test-account --output .\idm-report.json
```

这项对照使用 YDM 普通模式，避免把网卡差异与客户端差异混在一起。两端交替运行，计时到文件长度正确且无写句柄，再校验 SHA-256。采样的进程 TCP 峰值只能作为旁证，无法代表实际并行分片数。没有同机有效结果前不对 IDM 速度作结论。

## 实验复现

只在一次性 Linux 测试虚拟机中运行，需 iproute2、网络命名空间和 tc。脚本创建三组临时命名空间，仅在其中配置地址与限速，退出时清理。测试直接给引擎传入两个虚拟网卡，生产自动枚举仍排除它们。将 Cargo 打印的 multipath 测试可执行文件路径赋给环境变量 `MULTIPATH_TEST_BINARY`。

```sh
cargo build --locked -p testserver
cargo test --locked -p ydm-engine --test multipath --no-run
sudo bash scripts/linux-multipath-lab.sh target/debug/testserver "$MULTIPATH_TEST_BINARY"
```

详见[实测和未验收范围](benchmarks.md)。
