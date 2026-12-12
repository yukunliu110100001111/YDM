# 性能基准

SPEC §8：单连接限速 1 MB/s 的测试服务器上，8 个连接应达到约 8 MB/s，并与 `aria2c -x16` 对比。

## 2026-12-12 · Phase 1（静态分段）

环境：Linux 云端容器，回环网络，release 构建。aria2c 1.37。
文件：64 MiB，`testserver` 单连接限速 1 MiB/s。

```sh
cargo build --release -p testserver -p ydm-cli
./target/release/testserver --port 8090 &
U='http://127.0.0.1:8090/file?size=64M&seed=3&rate=1M&name=bench.bin'
./target/release/ydm download "$U" -n 8 -o /tmp/y.bin
aria2c -x16 -s16 -k1M --file-allocation=none -d /tmp -o a.bin "$U"
```

| 工具 | 连接数 | 用时 | 平均速度 |
|------|-------:|-----:|---------:|
| ydm | 1 | 64.01 s | 1.0 MiB/s |
| ydm | 8 | 8.01 s | 8.0 MiB/s |
| ydm | 16 | 4.02 s | 15.9 MiB/s |
| aria2c `-x8 -s8` | 8 | 8.05 s | 8.0 MiB/s |
| aria2c `-x16 -s16` | 16 | 4.05 s | 15.8 MiB/s |

结论：速度随连接数线性增长，和 aria2c 持平。真实网络（有慢连接、服务器限连）下的对比要等 Phase 2 动态分段和慢连接处理做完后再测，并补一轮 macOS 上的数据。
