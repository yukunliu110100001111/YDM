# 浏览器集成（Phase 4）

```text
浏览器扩展 ──(原生消息)──▶ ydm-native-host ──(Unix socket 或 Windows 本地命名管道)──▶ YDM 主程序
```

## 安装（开发版）

1. 构建：`cargo build -p ydm-native-host -p ydm-app && ./scripts/extension.sh`
2. 运行一次 YDM（`cd app && npx tauri dev`）。启动时会把宿主清单写进已安装浏览器的 `NativeMessagingHosts` 目录：
   - Chrome `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/app.ydm.host.json`
   - Edge、Brave、Chromium、Vivaldi、Firefox（`~/Library/Application Support/Mozilla/NativeMessagingHosts/`）同理
   - 只写已存在的浏览器目录；清单里的 `path` 指向和 `ydm-app` 同目录的 `ydm-native-host`（可用环境变量 `YDM_NATIVE_HOST` 覆盖）。
   - 也可以手动：`target/debug/ydm-native-host --install`（`--check` 查看，`--uninstall` 删除）。
3. 装扩展：
   - Chrome / Edge / Brave：打开 `chrome://extensions`，开启"开发者模式"，"加载已解压的扩展程序"选 `extension/dist/chrome`。扩展 ID 固定为 `lpodeephbkfgjiopgblfpplemlimfoia`。
   - Firefox：`about:debugging#/runtime/this-firefox` → "临时载入附加组件"，选 `extension/dist/firefox/manifest.json`。然后在 `about:addons` 里给 YDM 打开"在所有网站上运行"（Firefox 的 MV3 默认不给站点权限，没有它就拿不到 Cookie）。长期安装需要 Mozilla 签名（Phase 7）。
4. 某个浏览器有问题时：YDM → 设置 → 浏览器 → "修复浏览器集成"，会显示每个浏览器的状态并重写清单（例如把 YDM 挪到"应用程序"文件夹之后）。

## 功能

- 接管下载时，Chrome 和 Firefox 扩展核对请求方法与规则，暂停可接管的 GET 下载。只有 YDM 确认已保存新任务或更新原任务，扩展才会取消原下载。取消弹窗或两分钟内未提交时，扩展会尝试恢复浏览器原任务。如果用户已提交，扩展会等待保存结果，即使换链核验或凭据确认超过两分钟。POST、方法不明确和明确标为仅一次的链接留给浏览器。
  - Chrome 在下载创建时先按 URL/类型判断，拿到真实文件名（Content-Disposition）后再判断一次。
  - YDM 无法响应或回复异常时，扩展会尝试按请求编号复核，再决定是否恢复原下载。任务保存后、确认前应用退出仍可能造成重复，请同时检查两边的任务列表。
  - 扩展和应用都会移除来源页地址中的用户名、密码、查询和片段。跨来源只保留协议、主机和端口，HTTPS 页面转到 HTTP 下载时省略来源。
- 按住 Option 点链接：不接管（Chrome 里 Option+点击本来就是"下载链接"）。
- 右键菜单："用 YDM 下载此链接"、"用 YDM 下载此媒体"（视频/音频元素）、"用 YDM 下载页面上的所有链接…"（打开勾选页，可按类型筛选、全选）。
- 工具栏弹窗：连接状态（YDM 版本）、接管开关、重新连接。版本不一致时图标上显示红色"!"并提示更新。
- YDM 按设置显示新建任务弹窗或直接加入任务。同名过期任务可使用浏览器的新请求头核验地址，确认后再续传。详情见[恢复下载](workspace.md)。
- YDM 没在运行时，宿主会在后台启动它（`open -g -b app.ydm.desktop`）并等它最多 15 秒。

## 协议

每条消息带版本号 `v`（当前 1）。扩展发出：

```json
{"v":1,"type":"hello","ext_version":"0.1.0"}
{"v":1,"type":"get_rules"}
{"v":1,"type":"download","item":{"url":"…","filename":"a.zip","referrer":"…","user_agent":"…","cookies":"k=v","file_size":123,"mime":"…","page_url":"…"},"show_dialog":true}
{"v":1,"type":"download_many","items":[{"url":"…"}]}
{"v":1,"type":"take_over","request_id":"…","expires_at":0,"item":{"url":"…"}}
{"v":1,"type":"capture_status","request_id":"…","cancel":false}
```

回复：`{"ok":true,"v":1,"app_version":"0.1.0","rules":{…},"task_ids":[1]}`；出错时 `ok:false` 加 `code`：`version_mismatch`、`bad_request`、`app_unavailable`（宿主连不上主程序）、`failed`。

手动弹窗使用 `download` 和显式的 `show_dialog:true`。自动接管使用 `take_over`，其中 `request_id` 为每次新生成的 UUID，`expires_at` 填入当前 Unix 毫秒时间加 120000。请同时更新应用和扩展。

- 收到 `code:pending` 后用 `capture_status` 查询，单次最多等待 8 秒。每次查询为弹窗续期 20 秒，最迟到 `expires_at`。
- 即使首次收到 `app_unavailable`，也可能是宿主转交成功后未能读到回复。扩展只用原编号发送 `capture_status` 和 `cancel:true`，不重发下载请求。尚未提交的弹窗将撤销，迟到的同编号请求也会被拒绝。
- 收到 `code:saving` 表示应用已经开始处理用户提交。此时无法撤销，扩展会继续查询同一编号。只有请求编号一致且带单个有效任务 ID 的成功回复允许取消浏览器原任务。保存失败则恢复浏览器下载。成功结果在应用进程内至少保留一分钟。

批量选择按序列化后的 UTF-8 字节数拆分，每批至多 960 KiB 和 100 项。若仅部分成功，`failed_indices` 列出该批中从零开始的失败序号。确认失败的行保持勾选，无法确认状态的行单独标明，供用户核对后决定是否重试。

Socket 路径：`~/Library/Application Support/YDM/ydm.sock`（`YDM_SOCKET` 或 `YDM_DATA_DIR` 可覆盖），权限 0600。

## 测试

- `cargo test -p ydm-native-host`：协议、帧、清单安装/修复（临时 HOME）、宿主二进制对假 socket 的转发、自动启动、主程序不可用。
- `cargo test -p ydm-app`：IPC 处理（规则、下载、批量、版本不符）和真实 socket 往返。
- `./scripts/extension.sh`：扩展规则单元测试 + 清单静态检查（扩展 ID 与宿主清单一致、协议版本一致、所有文案键在两种语言里都有）。
- `./scripts/extension.sh --e2e`：在真实 Chromium 里加载扩展 + 真实宿主 + 假 YDM，验证接管（带 Cookie/Referer）、不接管 .txt、Option 点击不接管、YDM 不在时还给浏览器。

## Safari（Phase 7）

Safari 没有 `downloads` API，也不支持 Chrome 式的原生消息宿主，所以做法不同：

- 清单用 `extension/manifest.safari.json`（`./scripts/extension.sh` 生成 `dist/safari`）。
- 内容脚本接管普通点击的文件链接（规则和 Chrome 相同：扩展名、站点黑白名单、最小大小不可用），交给 YDM；按住 Option 点击仍由 Safari 自己下载；YDM 不可用时回退给浏览器。
- 扩展的原生部分是 `safari/SafariWebExtensionHandler.swift`：把消息按行写进 `~/Library/Application Support/YDM/ydm.sock`，YDM 没运行时按 bundle id `app.ydm.desktop` 启动它。需要沙盒临时例外权限访问该目录（`scripts/safari.sh` 自动添加）。
- 构建：`./scripts/safari.sh`（需要 Xcode；设置 `TEAM_ID` 则签名）。未签名版要在 Safari 设置里打开"开发"菜单并允许未签名扩展。详见 `safari/README.md`。
