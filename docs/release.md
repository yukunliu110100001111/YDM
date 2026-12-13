# 打包、签名与公证（Phase 7）

Apple 开发者账号的操作由项目所有者自己完成，本文只列步骤。参考：
[Tauri 2 macOS 代码签名](https://v2.tauri.app/distribute/sign/macos/)、
[Tauri 环境变量](https://v2.tauri.app/reference/environment-variables/)。

## 1. 打包（不签名）

```sh
./scripts/bundle.sh               # 本机架构
./scripts/bundle.sh --universal   # Apple Silicon + Intel 通用版
```

产物在 `target/<target>/release/bundle/{macos/YDM.app,dmg/YDM_<版本>_*.dmg}`。
浏览器原生消息宿主打包在 `YDM.app/Contents/MacOS/ydm-native-host`（`tauri.bundle.json`
里的 `externalBin`），YDM 启动时把这个路径写进各浏览器的宿主清单。

CI 的 `bundle` 任务每次都会构建通用版的未签名 DMG，在 Actions 页面的 Artifacts 里下载
（`YDM-dmg`）。未签名的 App 第一次打开会被拦住：macOS 15 及以后要先打开一次，再到
系统设置 → 隐私与安全性 里点"仍要打开"（Sequoia 起右键 → 打开不再能绕过）；macOS 13、14
可以在 Finder 里右键 → 打开。提示"已损坏"时用 `xattr -dr com.apple.quarantine /Applications/YDM.app`。
用户看到的安装说明在 README 的"安装"一节。

## 2. 签名

1. 在 Apple Developer 网站创建 **Developer ID Application** 证书，装进钥匙串。
2. 查看证书名称：`security find-identity -v -p codesigning`，形如
   `Developer ID Application: 名字 (TEAMID)`。
3. 打包时设置：

   ```sh
   export APPLE_SIGNING_IDENTITY="Developer ID Application: 名字 (TEAMID)"
   ./scripts/bundle.sh --universal
   ```

   Tauri 会用 hardened runtime 签名 App 和里面的 `ydm-native-host`。

在 CI 里签名：把证书导出为 `.p12`，base64 后存为仓库 Secret `APPLE_CERTIFICATE`，
密码存 `APPLE_CERTIFICATE_PASSWORD`，再设 `APPLE_SIGNING_IDENTITY`。

## 3. 公证

二选一：

- Apple ID：`APPLE_ID`、`APPLE_PASSWORD`（在 appleid.apple.com 生成的 App 专用密码）、`APPLE_TEAM_ID`。
- App Store Connect API 密钥（推荐用于 CI）：`APPLE_API_ISSUER`、`APPLE_API_KEY`（密钥 ID）、`APPLE_API_KEY_PATH`（`.p8` 文件路径）。

设好后 `./scripts/bundle.sh` 会自动提交公证并装订（staple）。检查：

```sh
spctl -a -vv -t install target/universal-apple-darwin/release/bundle/dmg/*.dmg
xcrun stapler validate target/universal-apple-darwin/release/bundle/macos/YDM.app
```

## 4. 浏览器扩展

- Chrome 网上应用店 / Edge 加载项：上传 `extension/dist/ydm-chrome.zip`。商店会给新的扩展 ID，
  上架前要把 `extension/manifest.json` 的 `key` 和 `native-host/src/install.rs` 的
  `CHROME_EXTENSION_ID` 一起换成商店的值（有测试检查两者一致）。
- Firefox：在 AMO 提交 `extension/dist/ydm-firefox.zip` 签名，扩展 ID 固定为 `ydm@ydm.app`。

## 5. 自动更新

YDM 用 `tauri-plugin-updater` 从 GitHub Releases 更新：启动 10 秒后检查一次（设置 → 常规 → 更新，可关闭；也可以"立即检查"），有新版时窗口顶部提示"安装并重启"。更新包必须用你的私钥签名，App 用编译进去的公钥验证。

一次性准备：

```sh
cd app && npx tauri signer generate -w ~/.tauri/ydm.key   # 记住密码；私钥不要提交
```

每次发布：

```sh
export YDM_UPDATER_PUBKEY="$(cat ~/.tauri/ydm.key.pub)"       # 编译进 App
export TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/ydm.key)"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD='…'
# 再加上第 2、3 节的签名/公证变量
./scripts/bundle.sh --universal
```

有私钥时会额外生成 `YDM.app.tar.gz` 和 `.sig`。在 GitHub 新建 Release（tag 如 `v0.2.0`，先把 `app/src-tauri/tauri.conf.json` 和 `Cargo.toml` 的版本号改成同一个），上传 DMG、`YDM.app.tar.gz`，以及按下面格式写的 `latest.json`：

```json
{
  "version": "0.2.0",
  "notes": "更新说明",
  "pub_date": "2026-12-20T00:00:00Z",
  "platforms": {
    "darwin-aarch64": { "url": "https://github.com/yukunliu110100001111/YDM/releases/download/v0.2.0/YDM.app.tar.gz", "signature": "<YDM.app.tar.gz.sig 的内容>" },
    "darwin-x86_64":  { "url": "https://github.com/yukunliu110100001111/YDM/releases/download/v0.2.0/YDM.app.tar.gz", "signature": "<同上>" }
  }
}
```

App 读取 `https://github.com/yukunliu110100001111/YDM/releases/latest/download/latest.json`，所以**仓库或 Release 必须公开**才能更新；私有仓库可以改 `tauri.conf.json` 里 `plugins.updater.endpoints` 指向别的公开地址。没有设置 `YDM_UPDATER_PUBKEY` 编译的版本不会自动更新（"立即检查"会提示去 Releases 页面下载）。

## 6. 钥匙串

在 macOS 上，任务的登录密码存进钥匙串（服务名 `YDM`，账户 `task-<编号>`），数据库里只留用户名；删除任务时一并删除。钥匙串不可用时会退回存数据库并在日志里警告。Phase 6 期间加的任务仍按原样存在数据库里。
