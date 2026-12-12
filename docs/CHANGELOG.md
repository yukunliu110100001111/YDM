# 更新日志

按时间倒序。每次保存（提交）都在这里记一笔。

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
