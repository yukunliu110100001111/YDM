# PROGRESS

当前阶段：**Phase 1 完成**，下一阶段 Phase 2（引擎进阶）。

> 2026-12-12 起用户要求：连续推进各阶段，不必每阶段等计划确认，只在确实需要用户抉择时停下；定期提交，并在 `docs/CHANGELOG.md` 记录每次保存。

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
