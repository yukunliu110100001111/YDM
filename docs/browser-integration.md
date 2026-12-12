# 浏览器集成（Phase 4）

```text
浏览器扩展 ──(原生消息：u32 长度 + JSON)──▶ ydm-native-host ──(Unix socket：每行一个 JSON)──▶ YDM 主程序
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

- 接管下载：下载开始时按规则（扩展名、最小大小、域名黑/白名单，规则来自 YDM 设置；没设扩展名时用全部分类的扩展名）判断，符合就取消并擦除浏览器下载，把 URL、文件名、Referer、User-Agent、该网址的 Cookie 发给 YDM。
  - Chrome 在下载创建时先按 URL/类型判断，拿到真实文件名（Content-Disposition）后再判断一次。
  - YDM 不可用时，自动把下载还给浏览器；之后 60 秒内不再尝试接管。
- 按住 Option 点链接：不接管（Chrome 里 Option+点击本来就是"下载链接"）。
- 右键菜单："用 YDM 下载此链接"、"用 YDM 下载此媒体"（视频/音频元素）、"用 YDM 下载页面上的所有链接…"（打开勾选页，可按类型筛选、全选）。
- 工具栏弹窗：连接状态（YDM 版本）、接管开关、重新连接。版本不一致时图标上显示红色"!"并提示更新。
- YDM 端：接管的下载按设置弹出"新建下载"对话框（带上浏览器的 Cookie 等请求头），或直接开始；对话框里如果有同名的"链接已过期"任务，可以一键"用这个链接刷新"（SPEC 的刷新下载地址）。窗口还没打开时到达的接管会排队，打开后依次弹出。
- YDM 没在运行时，宿主会在后台启动它（`open -g -b app.ydm.desktop`）并等它最多 15 秒。

## 协议

每条消息带版本号 `v`（当前 1）。扩展发出：

```json
{"v":1,"type":"hello","ext_version":"0.1.0"}
{"v":1,"type":"get_rules"}
{"v":1,"type":"download","item":{"url":"…","filename":"a.zip","referrer":"…","user_agent":"…","cookies":"k=v","file_size":123,"mime":"…","page_url":"…"},"show_dialog":true}
{"v":1,"type":"download_many","items":[{"url":"…"}]}
```

回复：`{"ok":true,"v":1,"app_version":"0.1.0","rules":{…},"task_ids":[1]}`；出错时 `ok:false` 加 `code`：`version_mismatch`、`bad_request`、`app_unavailable`（宿主连不上主程序）、`failed`。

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
