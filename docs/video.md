# 视频下载（Phase 5）

## 支持什么

| 来源 | 做法 |
|------|------|
| HLS（`.m3u8`） | 解析 master（列出清晰度/码率、独立音轨）和 media 播放列表；分片并发下载（共享每主机连接上限和限速，失败重试）；支持 `EXT-X-BYTERANGE`、`EXT-X-MAP`（fMP4）、标准 AES-128（播放列表公开给出的密钥，`KEYFORMAT="identity"`）；按分片续传；ffmpeg `-c copy` 合并成 mp4 |
| DASH（`.mpd`） | 静态 MPD；`SegmentTemplate`（`@duration` 或 `SegmentTimeline`）、`SegmentList`（含 `mediaRange`）、`SegmentBase`/整文件 `BaseURL`；分别下载视频轨和音轨，ffmpeg 合并 |
| 普通视频直链 | 走常规多段下载 |
| yt-dlp（可选） | 系统装了 yt-dlp 且设置里开着时，对普通网页用 `yt-dlp -J` 拿到格式列表，YDM 自己多线程下载视频轨（和音轨）后合并。下载时重新解析（地址会过期） |

同一媒体对象的多个字节范围需要匹配的强 ETag、最终地址与总长度。缺片、空响应或版本变化会中止下载。合并中取消会停止 ffmpeg 并保留工作目录。目录被替换或含有无法识别的文件时，YDM 会保留这些内容。

**DRM：明确不做。** 遇到 SAMPLE-AES、FairPlay（`skd://`）、Widevine、PlayReady、DASH `ContentProtection`、yt-dlp 报告的 DRM 格式，直接报"此视频受 DRM 保护，无法下载"，不会尝试下载。

不支持：直播（没有 `EXT-X-ENDLIST` 的 HLS、`type="dynamic"` 的 MPD）、多 Period 的 MPD、中途切换 init 段的 HLS。

## ffmpeg

运行时查找顺序：环境变量 `YDM_FFMPEG` → 设置里的路径 → `PATH` → `/opt/homebrew/bin`、`/usr/local/bin`、`/opt/local/bin`。没找到时，开始下载前就会提示 `brew install ffmpeg`（内置 ffmpeg 留到 Phase 7 打包时再考虑）。设置 → 视频 显示当前用的 ffmpeg 版本。

## 用法

- 桌面应用：新建下载里粘贴 m3u8/mpd（或 yt-dlp 能解析的网页）地址，会出现"清晰度"和"音轨"选择，文件名默认用网页标题。
- 浏览器：扩展用 `webRequest` 只读监听识别视频/音频、`.m3u8`、`.mpd`（工具栏图标显示数量，弹窗列出"本页媒体"）；鼠标移到网页视频上会浮出"用 YDM 下载此视频"按钮。MSE 播放器（`blob:` 地址）会对应到页面加载的第一个 m3u8/mpd。
- 命令行：

```sh
ydm video 'https://example.com/master.m3u8' --list      # 列出清晰度和音轨
ydm video 'https://example.com/master.m3u8' -q <id> -d ~/Movies
ydm video 'https://example.com/manifest.mpd' -o clip.mp4
ydm video --ytdlp 'https://example.com/watch?v=…'
```

中途 Ctrl-C 或在应用里暂停，已完成的分片保存在 `<目标文件>.ydm-media/` 里，再次开始只下缺的分片；链接过期（403）时任务进入"需要刷新地址"，从浏览器重新抓到地址后继续。

## 测试

- `engine/tests/media.rs`：testserver 的合成 HLS/DASH（多清晰度、独立音轨、AES-128、字节范围、init 段、四种 DASH 寻址方式、失败重试、过期 403、DRM、直播）全部用 SHA-256 校验；暂停/续传只重下缺失分片；任务管理器视频任务；yt-dlp（用假的 yt-dlp 脚本）。
- `real_ffmpeg_*`：用 ffmpeg 现场生成真实的 HLS 和 DASH，下载合并后用 ffprobe 检查有视频和音频、时长 4 秒。没装 ffmpeg 时跳过；CI 安装 ffmpeg 并设 `YDM_REQUIRE_FFMPEG=1`，不允许跳过。
