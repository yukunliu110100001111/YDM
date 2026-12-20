# app/

YDM 桌面应用（Tauri 2）。`src/` 是 React 前端，`src-tauri/` 是 Rust 后端（crate `ydm-app`）。

```sh
npm ci && npm run build   # 或 ../scripts/frontend.sh
npx tauri dev
```

跨平台构建入口和运行边界见[桌面工作区验证记录](../docs/workspace.md)。使用默认参数启动应用会访问当前用户的任务库和浏览器配置。

## 隔离的界面回归

在本目录先执行 `npm run build`。提供已有的 `playwright-core` 模块和 Chromium 可执行文件后运行以下命令。测试使用内存中的任务、替代的 Tauri 命令和临时浏览器上下文，拦截页面网络请求。可用 `YDM_SCREENSHOTS` 指定截图输出目录。

```sh
NODE_PATH=/path/to/node_modules CHROMIUM=/path/to/chromium node e2e/workspace.cjs
```

这组测试覆盖中英文、820 × 480 最小窗口、筛选与键盘选择、调序、换链预检和独立下载。真实引擎和 WebView 验证另见上方记录。
