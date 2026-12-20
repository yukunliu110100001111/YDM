# 性能基准

SPEC §8：单连接限速 1 MB/s 的测试服务器上，8 个连接应达到约 8 MB/s，并与 `aria2c -x16` 对比。

## 2026-12-20 · Windows 文件保护和凭据迁移后的对标

测试机为 Apple M2，macOS 26.6.2，Rust 1.97.1，YDM 和本地测试服务器均为 release 构建。客户端还包括 curl 8.7.1 和临时解包的 aria2c 1.37.0。只使用回环 HTTP/1.1、同一份伪随机内容和新的临时输出。计时从启动客户端开始，到进程退出结束。下载后独立读取文件，比较长度和 SHA-256，校验时间不计入吞吐。脚本使用阻塞式进程等待，超时由独立计时器处理，避免 Python 轮询退出状态时为短下载增加额外延迟。

### 与上轮版本和其他下载器比较

单位为 MiB/s。不限速使用 256 MiB 文件，每种组合预热一次再取 5 轮中位数。单连接限速使用 16 MiB 文件，每条连接 1 MiB/s，取 3 轮中位数。每轮反转执行顺序。curl 为单连接，aria2c 使用 `-k1M --file-allocation=none` 并把分段数和连接上限设为同一值。

| 客户端 | 连接数 | 本地不限速 | 每连接限速 |
| --- | ---: | ---: | ---: |
| YDM `84ffbff` | 1 | 1293.13 | — |
| YDM `84ffbff` | 8 | 1052.55 | 7.89 |
| YDM `84ffbff` | 16 | 973.62 | 15.48 |
| YDM 当前版 | 1 | 1283.65 | — |
| YDM 当前版 | 8 | 1022.67 | 7.88 |
| YDM 当前版 | 16 | 1002.40 | 15.43 |
| curl | 1 | 1067.75 | 1.00 |
| aria2c | 1 | 234.04 | — |
| aria2c | 8 | 196.76 | 7.60 |
| aria2c | 16 | 196.52 | 14.72 |

相对上轮 `84ffbff`，本地不限速的 1、8、16 连接分别变化约 −0.7%、−2.8%、+3.0%。三个配置的样本区间均有重叠。单连接在高速回环中表现最好，多连接主要在服务端按连接限速时有优势。保留现有默认连接数 8。结果包含启动、文件预分配、各客户端不同的落盘策略和本机负载。没有实测 Windows IDM、真实公网或长距离 TLS，不能推断这些环境中的相对排名。

### 单独评估写入优化

用 `d24d0c4` 的文件保护和凭据实现作为对照，仅改变 HTTP/FTP 写入缓冲复用和不限速时的取消检查。不限速 256 MiB，预热一轮，交替顺序运行 7 轮。表中括号为实测最小值至最大值，单位为 MiB/s。

| 连接 | 改动前中位数和范围 | 改动后中位数和范围 | 中位数变化 |
| ---: | ---: | ---: | ---: |
| 1 | 1270.07 (1185.35–1359.56) | 1296.48 (728.14–1389.43) | +2.1% |
| 8 | 991.60 (715.94–1053.37) | 1034.40 (774.50–1080.93) | +4.3% |
| 16 | 929.98 (592.72–1019.38) | 972.66 (689.89–1029.82) | +4.6% |

每次定位写完成后，把清空的 Vec 还给同一条连接。仍然在写成功后推进分段位置，保留 256 KiB 缓冲阈值、慢速刷新、取消和校验顺序。不限速时避免每个数据块创建额外的取消等待器。测试验证缓冲地址保持不变，并覆盖并发写、限速动态调整和暂停恢复。这里的数值是 HTTP 本机样本，FTP 仅做了正确性回归。

[三组原始用时](benchmarks-2026-12-20.json)包含 113 次计时下载，另有 16 次预热，全部校验通过。内容种子为 3。

| 文件 | SHA-256 |
| --- | --- |
| 256 MiB | `778cd1c8de31375da7cdf71ad2896cc32587a4147ba141a196186965033b8e57` |
| 16 MiB | `96fff009a8f21bab5f7c2d54a5b5f088c3d23b15f0bac99a0558da8773fe814f` |

### 复测

将对应历史提交的 release CLI 放在独立路径，并通过 `--baseline` 指定。脚本只对 PATH 中存在的外部客户端运行测试，打印逐次记录和汇总 JSON。省略 `--baseline` 可直接测试当前版本。

```sh
cargo build --locked --release -p testserver -p ydm-cli
python3 scripts/benchmark.py --baseline "$YDM_PREVIOUS" --size 256 --runs 5 --warmups 1
python3 scripts/benchmark.py --baseline "$YDM_PREVIOUS" --size 16 --rate 1 --connections 8 16 --runs 3
python3 scripts/benchmark.py --baseline "$YDM_CONTROL" --only-ydm --size 256 --runs 7 --warmups 1
```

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
