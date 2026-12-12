# PROGRESS

当前阶段：**Phase 0 完成**，下一阶段 Phase 1（引擎核心），开始前需先提计划并等确认。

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
