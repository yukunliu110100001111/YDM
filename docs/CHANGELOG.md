# 更新日志

按时间倒序。每次保存（提交）都在这里记一笔。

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
