// End-to-end check in real Chromium (Playwright): loads dist/chrome, installs
// the native host manifest into the profile, runs a fake YDM socket and a
// local web server, then clicks download links.
//
//   cargo build -p ydm-native-host && extension/build.sh
//   node extension/e2e/chromium.cjs [path/to/ydm-native-host]
//
// Linux only (Chromium looks for user-level host manifests inside the
// profile directory there).
const { chromium } = require("playwright");
const fs = require("fs");
const http = require("http");
const net = require("net");
const os = require("os");
const path = require("path");

const root = path.resolve(__dirname, "..");
const host = path.resolve(process.argv[2] || path.join(root, "../target/debug/ydm-native-host"));
const EXT_ID = "lpodeephbkfgjiopgblfpplemlimfoia";

function fail(msg) {
  console.error("FAIL:", msg);
  process.exit(1);
}

(async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ydm-e2e-"));
  const profile = path.join(tmp, "profile");
  const sock = path.join(tmp, "s.sock");
  fs.mkdirSync(path.join(profile, "NativeMessagingHosts"), { recursive: true });
  // Wrapper so the host sees our socket path.
  const wrapper = path.join(tmp, "host.sh");
  fs.writeFileSync(wrapper, `#!/bin/sh\nYDM_SOCKET='${sock}' YDM_APP_COMMAND=true YDM_LAUNCH_TIMEOUT_MS=500 exec '${host}' "$@"\n`);
  fs.chmodSync(wrapper, 0o755);
  fs.writeFileSync(
    path.join(profile, "NativeMessagingHosts", "app.ydm.host.json"),
    JSON.stringify({
      name: "app.ydm.host",
      description: "YDM",
      path: wrapper,
      type: "stdio",
      allowed_origins: [`chrome-extension://${EXT_ID}/`],
    }),
  );

  // Fake YDM app.
  const received = [];
  const app = net.createServer((c) => {
    let buf = "";
    c.on("data", (d) => {
      buf += d;
      let i;
      while ((i = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, i);
        buf = buf.slice(i + 1);
        const msg = JSON.parse(line);
        received.push(msg);
        const reply = { ok: true, v: 1, app_version: "0.0.0-e2e", task_ids: [] };
        if (msg.type === "hello" || msg.type === "get_rules") {
          reply.rules = { enabled: true, extensions: ["zip", "bin"], min_size: 0, blocked_domains: [], allowed_domains: [] };
        }
        if (msg.type === "download") reply.task_ids = [received.length];
        c.write(JSON.stringify(reply) + "\n");
      }
    });
  });
  await new Promise((r) => app.listen(sock, r));

  // Web server with a page, a capturable file and a non-capturable one.
  const web = http.createServer((req, res) => {
    if (req.url === "/") {
      res.setHeader("Set-Cookie", "session=abc123; Path=/");
      res.setHeader("Content-Type", "text/html");
      res.end(`<a id="zip" href="/files/a.zip">zip</a> <a id="txt" href="/files/notes.txt" download>txt</a>
               <a id="alt" href="/files/b.zip">alt</a> <a href="/files/c.bin">c</a>`);
    } else if (req.url.startsWith("/files/")) {
      res.setHeader("Content-Type", "application/octet-stream");
      res.setHeader("Content-Disposition", "attachment");
      res.end(Buffer.alloc(1024, 1));
    } else {
      res.statusCode = 404;
      res.end();
    }
  });
  await new Promise((r) => web.listen(0, "127.0.0.1", r));
  const base = `http://127.0.0.1:${web.address().port}`;

  const dist = path.join(root, "dist/chrome");
  const ctx = await chromium.launchPersistentContext(profile, {
    headless: true,
    channel: "chromium",
    acceptDownloads: true,
    args: [`--disable-extensions-except=${dist}`, `--load-extension=${dist}`],
  });
  let [sw] = ctx.serviceWorkers();
  if (!sw) sw = await ctx.waitForEvent("serviceworker");
  if (!sw.url().includes(EXT_ID)) fail(`unexpected extension id: ${sw.url()}`);

  const wait = async (pred, what, ms = 8000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      if (pred()) return;
      await new Promise((r) => setTimeout(r, 100));
    }
    fail(`timed out waiting for ${what}; got ${JSON.stringify(received)}`);
  };
  await wait(() => received.some((m) => m.type === "hello"), "hello");
  if (received[0].v !== 1) fail("missing protocol version");

  const page = await ctx.newPage();
  await page.goto(base + "/");
  const browserDownloads = [];
  page.on("download", (d) => browserDownloads.push(d.suggestedFilename()));

  // 1. A .zip link is taken over, with cookie and referrer.
  sw.on("console", (m) => console.log("[sw]", m.text()));
  await page.click("#zip");
  await wait(() => received.some((m) => m.type === "download"), "captured download");
  const dl = received.find((m) => m.type === "download");
  if (!dl.item.url.endsWith("/files/a.zip")) fail("wrong url " + dl.item.url);
  if (dl.item.cookies !== "session=abc123") fail("cookie missing: " + dl.item.cookies);
  if (dl.item.referrer !== base + "/") fail("referrer missing: " + dl.item.referrer);
  if (!dl.item.user_agent) fail("user agent missing");
  // Chrome has no name yet at onCreated; the app probes for it.
  if (dl.item.filename && dl.item.filename !== "a.zip") fail("filename: " + dl.item.filename);

  // 2. A .txt link is left to the browser.
  await page.click("#txt");
  await new Promise((r) => setTimeout(r, 1500));
  if (received.filter((m) => m.type === "download").length !== 1) fail("txt was captured");

  // 3. Option/Alt-click is left to the browser.
  await page.click("#alt", { modifiers: ["Alt"] });
  await new Promise((r) => setTimeout(r, 1500));
  if (received.some((m) => m.type === "download" && m.item.url.endsWith("b.zip"))) fail("alt-click was captured");

  // 4. App down: the download goes back to the browser.
  app.close();
  fs.rmSync(sock, { force: true });
  await page.evaluate(() => {
    const a = document.querySelector('a[href="/files/c.bin"]');
    a.click();
  });
  await new Promise((r) => setTimeout(r, 3000));
  const items = await sw.evaluate(() => chrome.downloads.search({}));
  if (!items.some((i) => i.url.endsWith("/files/c.bin"))) fail("fallback download missing: " + JSON.stringify(items.map((i) => i.url)));
  if (items.some((i) => i.url.endsWith("/files/a.zip"))) fail("captured download not erased");

  console.log("OK", { messages: received.map((m) => m.type), browserDownloads: items.map((i) => i.url.split("/").pop()) });
  await ctx.close();
  web.close();
  fs.rmSync(tmp, { recursive: true, force: true });
})().catch((e) => fail(e.stack || e));
