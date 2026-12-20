// Exercise the built UI in a fresh Chromium context. No Tauri process, real
// downloads, browser profile or network requests. See app/README.md.
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright-core");

function fixtures(lang) {
  const names = lang === "zh"
    ? ["山川与海 · 摄影素材集.zip", "年度研究报告 2026.pdf", "自然影像 · 冰岛篇 4K.mp4", "夜间电台 04.mp3",
       "图像编辑工具 2.4.dmg", "设计资源 · 字体包.zip", "远程协作手册.pdf", "海岸线 · 延时摄影.mp4"]
    : ["Mountain photography.zip", "Annual review 2026.pdf", "Iceland in 4K.mp4", "Night radio 04.mp3",
       "Image editor 2.4.dmg", "Design resources.zip", "Team handbook.pdf", "Coastline in motion.mp4"];
  const folder = lang === "zh" ? "/演示/下载" : "/Demo/Downloads";
  const categories = ["compressed", "documents", "video", "music", "programs"].map(id =>
    ({ id, name: id, dir: folder, extensions: [] }));
  const settings = { language: lang, appearance: "light", connections: 8, max_concurrent_downloads: 3,
    download_dir: folder, categories, schedules: [], use_ytdlp: false, on_conflict: "overwrite",
    proxy_password_saved: true, global_rate_limit: 0, max_connections_per_host: 16, max_retries: 8,
    proxy: { mode: "manual", url: "http://127.0.0.1:8000", username: "test", password: "" } };
  const tasks = names.map((name, i) => {
    const host = ["archive", "research", "video", "audio", "apps", "assets", "files", "media"][i];
    const status = ["downloading", "downloading", "needs_refresh", "paused", "queued", "completed", "failed", "completed"][i];
    const size = [1892, 67, 3490, 104, 780, 304, 16, 1120][i] * 1024 ** 2;
    return {
      id: 20 - i, url: "https://" + host + ".example.test/file?token=private", dir: folder,
      file_name: name, target: folder + "/" + name, queue: 1, position: i, status, connections: 8,
      rate_limit: 0, size, downloaded: Math.floor(size * [.62, .27, .71, .14, 0, 1, .48, 1][i]),
      resumable: true, error: i === 6 ? "HTTP 404" : null, created_at: 1797738000 - i * 120,
      category: categories[i % 5].id, media: null,
    };
  });
  const primary = tasks[2];
  const callbacks = [];
  window.actions = [];
  let tick = 0;
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  window.__TAURI_INTERNALS__ = {
    transformCallback: cb => callbacks.push(cb) - 1,
    async invoke(key, args) {
      switch (key) {
        case "plugin:event|listen": return args.handler;
        case "get_settings": return settings;
        case "save_settings":
          window.actions.push({ key, args });
          return { ...args.settings, proxy_password_saved: !args.clearProxyPassword };
        case "get_tasks": return [...tasks].reverse();
        case "get_queues": return [
          { id: 1, name: "main", max_concurrent: 3 },
          { id: 2, name: lang === "zh" ? "晚间" : "Overnight", max_concurrent: 2 },
        ];
        case "get_progress":
          tick++;
          return tasks.slice(0, 2).map((t, i) => {
            const downloaded = Math.min(t.size, t.downloaded + tick * (i ? .5 : 5) * 1024 ** 2);
            const chunk = t.size / 8;
            return { id: t.id, total: t.size, downloaded, active_connections: 8,
              segments: Array.from({ length: 8 }, (_, j) =>
                ({ start: j * chunk, end: (j + 1) * chunk, pos: j * chunk + downloaded / 8 })) };
          });
        case "preview_refresh": {
          const locked = args.url.endsWith("version=locked");
          if (locked && args.headers == null) throw new Error("credential_store_unavailable");
          const usable = locked || args.url === "https://video.example.test/file?version=2";
          return { usable, server_size: primary.size, resumable_bytes: usable ? primary.downloaded : 0,
            reason: usable ? null : "remote_changed" };
        }
        case "take_captures":
        case "find_duplicates": return [];
        case "probe_url": return { filename: "new.mp4", category: "video", suggested_dir: folder, size: primary.size };
        case "inspect_media": return null;
        default: window.actions.push({ key, args });
      }
    },
  };
}

async function run(browser, lang) {
  const app = "http://ydm.test/";
  const context = await browser.newContext({ viewport: { width: 1120, height: 720 }, serviceWorkers: "block",
    reducedMotion: "reduce", timezoneId: "Asia/Shanghai" });
  await context.route("**/*", route => {
    const url = route.request().url();
    if (!url.startsWith(app)) return route.abort();
    const file = url.slice(app.length) || "index.html";
    if (file !== "index.html" && !/^assets\/[A-Za-z0-9._-]+$/.test(file)) return route.abort();
    return route.fulfill({ path: path.join(__dirname, "../dist", file) });
  });
  await context.addInitScript(fixtures, lang);
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  page.setDefaultTimeout(5000);
  const find = css => page.locator(css);
  const shot = async name => {
    if (process.env.YDM_SCREENSHOTS) await page.screenshot({
      path: path.join(process.env.YDM_SCREENSHOTS, name + "-" + lang + ".png"), animations: "disabled" });
  };
  const actions = () => page.evaluate(() => window.actions);
  await page.goto(app);
  await find(".tr").nth(2).click();
  await page.waitForFunction(() => document.querySelector(".tr .num + .td + .num")?.textContent.includes("/s"));
  await shot("workspace");
  assert.doesNotMatch(await find(".content").innerText(), /private/);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Shift+ArrowUp");
  assert.equal(await find(".tr.selected").count(), 2);
  await find("#toolbar-search").fill("archive");
  assert.equal(await find(".tr.selected").count(), 0);
  await find("#toolbar-search").press("Tab");
  await page.keyboard.press("Delete");
  assert.equal(await find(".modal").count(), 0);
  await find("#toolbar-search").fill("");
  await find(".source.attention").click();
  assert.equal(await find(".tr").count(), 2);
  await find(".tr").first().click();
  await find(".details .primary").click();
  await find(".modal input").fill("https://video.example.test/file?version=other");
  await find(".modal .primary").click();
  await find(".modal .warn").waitFor();
  assert.deepEqual(await actions(), []);
  await find(".modal button").first().click();
  await find(".modal textarea").waitFor();
  await find(".modal .primary").click();
  await page.waitForFunction(() => window.actions.some(a => a.key === "add_task"));
  const added = (await actions()).find(a => a.key === "add_task").args.task;
  assert.equal(added.keep_existing, true);
  assert.equal(added.overwrite, false);
  await find(".details .primary").click();
  await find(".modal input").fill("https://video.example.test/file?version=2");
  await find(".modal .primary").click();
  await find(".modal .verified").waitFor();
  await shot("verified");
  await find(".modal input").fill("https://video.example.test/file?version=3");
  assert.equal(await find(".modal .verified").count(), 0);
  assert.ok(!(await actions()).some(a => a.key === "refresh_task_url"));
  await find(".modal input").fill("https://video.example.test/file?version=locked");
  await find(".modal .primary").click();
  await find(".modal .warn").waitFor();
  await find('.modal input[type="checkbox"]').check();
  await find(".modal .primary").click();
  await find(".modal .verified").waitFor();
  await find(".modal .primary").click();
  await page.waitForFunction(() => window.actions.some(a => a.key === "refresh_task_url"));
  assert.deepEqual((await actions()).at(-1).args.headers, []);
  await find(".source.queue").first().click();
  const buttons = find(".tr").first().locator(".order-buttons button");
  await buttons.last().click();
  assert.deepEqual((await actions()).at(-1), { key: "move_task_before", args: { id: 20, queue: 1, before: 18 } });
  await find("#toolbar-search").fill("archive");
  assert.equal(await buttons.count(), 0);
  await find("#toolbar-search").fill("");
  await find(".th").first().click();
  assert.equal(await buttons.count(), 0);
  await find(".queue-bar button").last().click();
  await find(".tr").first().click();
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "dark"));
  await shot("queue");
  await page.setViewportSize({ width: 820, height: 480 });
  await page.waitForFunction(() => document.querySelectorAll(".th").length === 5);
  assert.ok(await find(".tbody").evaluate(el => el.scrollWidth <= el.clientWidth));
  await page.getByRole("button", { name: lang === "zh" ? "紧凑列表" : "Compact rows" }).click();
  assert.equal(await find(".tr").first().evaluate(el => el.offsetHeight), 32);
  await page.getByRole("button", { name: lang === "zh" ? "设置" : "Settings", exact: true }).click();
  await page.getByRole("button", { name: lang === "zh" ? "网络" : "Network", exact: true }).click();
  const password = find('.modal input[type="password"]');
  assert.equal(await password.inputValue(), "");
  assert.ok(await password.getAttribute("placeholder"));
  const endpoint = find('.modal input[placeholder^="socks5h"]');
  await endpoint.fill("http://127.0.0.1:8001");
  await find(".modal .warn").waitFor();
  assert.equal(await password.getAttribute("placeholder"), "");
  await endpoint.fill("http://127.0.0.1:8000");
  await page.getByRole("checkbox", { name: lang === "zh" ? "清除已保存的密码" : "Remove saved password" }).check();
  assert.ok(await password.isDisabled());
  await find(".modal .primary").click();
  await page.waitForFunction(() => window.actions.some(a => a.key === "save_settings"));
  const saved = (await actions()).find(a => a.key === "save_settings").args;
  assert.equal(saved.clearProxyPassword, true);
  assert.equal(saved.settings.proxy.password, "");
  assert.deepEqual(errors, []);
  await context.close();
  console.log("Workspace passed", lang);
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM, headless: true,
    args: ["--disable-background-networking", "--disable-sync", "--host-resolver-rules=MAP * ~NOTFOUND"] });
  try {
    await run(browser, "zh");
    await run(browser, "en");
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
