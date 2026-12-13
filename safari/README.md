# YDM for Safari

Safari 扩展和 Chrome/Firefox 用同一份代码（`extension/`，清单 `manifest.safari.json`）。
`./scripts/safari.sh` 在 macOS 上用 Xcode 的 `safari-web-extension-converter` 生成
工程，换上这里的 `SafariWebExtensionHandler.swift`，加上访问 YDM socket 的沙盒例外，
再用 `xcodebuild` 构建出 `YDM for Safari.app`。

- 消息流：扩展 `browser.runtime.sendNativeMessage` → Safari → 本扩展的
  `SafariWebExtensionHandler` → `~/Library/Application Support/YDM/ydm.sock` → YDM。
  YDM 没运行时自动在后台启动（按 bundle id `app.ydm.desktop`）。
- Safari 没有 `downloads` API，所以不是"接管浏览器下载"，而是由内容脚本接管对
  文件链接的普通点击（扩展名符合接管规则时）；按住 Option 点击仍交给 Safari。
  右键菜单、"下载页面上的所有链接"、视频浮动按钮照常可用；视频嗅探依赖
  `webRequest`，Safari 不支持时只能用浮动按钮和右键菜单。

## 安装（开发版，未签名）

1. 从 [Releases](https://github.com/yukunliu110100001111/YDM/releases) 下载 `YDM-for-Safari-<版本>.zip` 解压，
   或者自己构建：`./scripts/safari.sh`
2. Safari → 设置 → 高级 → 勾选"显示网页开发者功能"，然后 Safari → 设置 → 开发者 →
   勾选"允许未签名的扩展"（Safari 16 是 开发 菜单 → "允许未签名的扩展"）。退出 Safari 后
   这个选项会被重置，每次重启 Safari 都要重新勾选。
3. 打开 *YDM for Safari*（自己构建的在 `target/safari/build/Build/Products/Release/YDM for Safari.app`）一次，
   在 Safari → 设置 → 扩展 里启用 YDM，并允许它访问所有网站。

## 正式发布

用你的开发者账号签名：`TEAM_ID=XXXXXXXXXX ./scripts/safari.sh`，再按 `docs/release.md`
公证。沙盒例外（home-relative-path）只适用于 Developer ID 分发；如果要上 Mac App
Store，需要改成 App Group 共享容器放 socket。以后可以把扩展直接嵌进 YDM.app
（`Contents/PlugIns`），目前是单独的 `YDM for Safari.app`。
