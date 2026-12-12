// YDM background (service worker in Chrome, event page in Firefox).
//
// Takes over browser downloads that match the app's rules, adds the
// context menu entries and talks to YDM through the native host.

import {
  DEFAULT_RULES,
  HOST_NAME,
  addSniffed,
  baseName,
  classifyMedia,
  cookieHeader,
  envelope,
  isAltBypassed,
  clickCaptureConfig,
  isHttp,
  linkClickDecision,
  pickVideoSource,
  replyStatus,
  shouldCapture,
  uniqueLinks,
} from "./rules.js";

const ext = globalThis.browser ?? globalThis.chrome;
const RULES_MAX_AGE = 60_000;
/** After a failed hello, don't capture for this long (app not installed?). */
const RETRY_AFTER_FAILURE = 60_000;

// ---- state (service workers are short-lived: persist in storage) ----

const local = ext.storage.local;
const session = ext.storage.session ?? ext.storage.local;

async function getState() {
  const s = await local.get({ enabled: true, rules: null, rulesAt: 0, status: null });
  return s;
}

/** URLs we re-downloaded through the browser after YDM failed. */
const bypass = new Set();
/** Last Option/Alt-click on a link, reported by the content script. */
let altClick = null;

// ---- native host ----

async function send(msg) {
  try {
    return await ext.runtime.sendNativeMessage(HOST_NAME, envelope(msg));
  } catch (e) {
    // Host not installed / crashed.
    return { ok: false, code: "host_unavailable", error: String(e?.message ?? e) };
  }
}

async function setStatus(status) {
  await local.set({ status: { ...status, at: Date.now() } });
  const bad = status.state === "mismatch";
  await ext.action.setBadgeText({ text: bad ? "!" : "" });
  if (bad) await ext.action.setBadgeBackgroundColor({ color: "#d93025" });
}

/** Handshake: fetch rules and versions. */
async function hello() {
  const reply = await send({ type: "hello", ext_version: ext.runtime.getManifest().version });
  const status = reply.code === "host_unavailable"
    ? { state: "host_unavailable", error: reply.error }
    : replyStatus(reply);
  await setStatus(status);
  if (status.state === "ok" && reply.rules) {
    await local.set({ rules: reply.rules, rulesAt: Date.now() });
  }
  return status;
}

/** Rules for a capture decision; refreshes them in the background. */
async function currentRules(state) {
  const age = Date.now() - state.rulesAt;
  if (age > RULES_MAX_AGE) {
    const failedRecently =
      state.status && state.status.state !== "ok" && Date.now() - state.status.at < RETRY_AFTER_FAILURE;
    if (!failedRecently) hello(); // not awaited: decide with what we have
  }
  return state.rules ?? DEFAULT_RULES;
}

/** YDM looked unreachable very recently: let the browser download. */
function appDown(state) {
  const s = state.status;
  if (!s || s.state === "ok") return false;
  if (s.state === "mismatch") return true;
  return Date.now() - s.at < RETRY_AFTER_FAILURE;
}

async function buildItem(url, extra = {}) {
  let cookies = "";
  try {
    cookies = cookieHeader(await ext.cookies.getAll({ url }));
  } catch {
    // no host permission for this site
  }
  return {
    url,
    filename: extra.filename || null,
    referrer: extra.referrer || null,
    user_agent: navigator.userAgent,
    cookies: cookies || null,
    file_size: extra.fileSize > 0 ? extra.fileSize : null,
    mime: extra.mime || null,
    page_url: extra.pageUrl || null,
    title: extra.title || null,
  };
}

// ---- download capture ----

const ownId = ext.runtime.id;

async function decide(item) {
  if (item.byExtensionId === ownId || bypass.has(item.url) || bypass.has(item.finalUrl)) {
    return false;
  }
  const state = await getState();
  if (!state.enabled) return false;
  // Not cleared on use: Chrome asks twice per download; it expires anyway.
  if (isAltBypassed(altClick, item, Date.now())) return false;
  if (appDown(state)) {
    // Try to recover in the background for next time.
    if (state.status?.state !== "mismatch") currentRules({ ...state, rulesAt: 0, status: null });
    return false;
  }
  const rules = await currentRules(state);
  const d = shouldCapture(
    {
      url: item.url,
      finalUrl: item.finalUrl,
      filename: item.filename,
      mime: item.mime,
      totalBytes: item.totalBytes ?? item.fileSize,
      referrer: item.referrer,
    },
    rules,
  );
  return d.capture;
}

async function takeOver(item) {
  const url = item.finalUrl || item.url;
  try {
    await ext.downloads.cancel(item.id);
  } catch {
    // already finished or gone
  }
  try {
    await ext.downloads.erase({ id: item.id });
  } catch {
    // ignore
  }
  const dl = await buildItem(url, {
    filename: baseName(item.filename) || null,
    referrer: item.referrer,
    fileSize: item.totalBytes ?? item.fileSize,
    mime: item.mime,
    pageUrl: item.referrer,
  });
  const reply = await send({ type: "download", item: dl });
  if (reply.ok) return;
  await setStatus(
    reply.code === "host_unavailable" ? { state: "host_unavailable", error: reply.error } : replyStatus(reply),
  );
  // YDM failed: give the download back to the browser.
  bypass.add(url);
  bypass.add(item.url);
  try {
    await ext.downloads.download({ url: item.url });
  } catch (e) {
    console.warn("YDM: browser fallback failed", e);
  }
}

/** Download id -> promise of "was it taken over". */
const decisions = new Map();

function onCreated(item) {
  const p = decide(item).then((capture) => {
    if (capture) takeOver(item);
    return capture;
  });
  decisions.set(item.id, p);
  setTimeout(() => decisions.delete(item.id), 60_000);
  return p;
}

// Decide as soon as the download exists (URL, type and size are known; this
// is the only event in Firefox, where the name is known too). Safari has no
// downloads API: there the content script captures link clicks instead.
ext.downloads?.onCreated.addListener((item) => {
  onCreated(item).catch((e) => console.warn("YDM:", e));
});

if (ext.downloads?.onDeterminingFilename) {
  // Chrome: the real file name (Content-Disposition) arrives later. Downloads
  // that only match by that name are taken over here.
  ext.downloads.onDeterminingFilename.addListener((item, suggest) => {
    (async () => {
      const earlier = decisions.get(item.id);
      if (earlier && (await earlier)) return; // already cancelled
      if (await decide(item)) {
        decisions.set(item.id, Promise.resolve(true));
        takeOver(item);
      } else {
        suggest();
      }
    })().catch(() => suggest());
    return true; // suggest() is called asynchronously
  });
}

// ---- video sniffing (read-only webRequest) ----

const sniffKey = (tabId) => `media-${tabId}`;

async function sniffed(tabId) {
  const k = sniffKey(tabId);
  return (await session.get(k))[k] ?? [];
}

async function updateBadge(tabId, list) {
  const s = (await local.get({ status: null })).status;
  if (s?.state === "mismatch") return; // keep the "!" warning
  try {
    await ext.action.setBadgeText({ tabId, text: list.length ? String(list.length) : "" });
    await ext.action.setBadgeBackgroundColor({ tabId, color: "#0a66d8" });
  } catch {
    // tab closed
  }
}

ext.webRequest?.onHeadersReceived.addListener(
  (d) => {
    if (d.tabId < 0 || d.statusCode >= 400) return;
    const h = (name) => d.responseHeaders?.find((x) => x.name.toLowerCase() === name)?.value;
    const range = h("content-range");
    const size = range ? Number(range.split("/")[1]) || -1 : Number(h("content-length") || -1);
    const c = classifyMedia({ url: d.url, mime: h("content-type"), size });
    if (!c) return;
    (async () => {
      const list = addSniffed(await sniffed(d.tabId), {
        url: d.url,
        ...c,
        mime: h("content-type") || null,
        size: size > 0 ? size : null,
        time: Date.now(),
      });
      await session.set({ [sniffKey(d.tabId)]: list });
      updateBadge(d.tabId, list);
    })();
  },
  { urls: ["<all_urls>"], types: ["media", "xmlhttprequest", "other", "object"] },
  ["responseHeaders"],
);

// A new page starts a new list.
ext.tabs.onUpdated.addListener((tabId, info) => {
  if (info.status === "loading" && info.url) {
    session.remove(sniffKey(tabId));
    updateBadge(tabId, []);
  }
});
ext.tabs.onRemoved.addListener((tabId) => session.remove(sniffKey(tabId)));

/** Send a video (stream manifest or file) to YDM; the app shows qualities. */
async function downloadVideo(url, tab, mime) {
  const item = await buildItem(url, {
    referrer: tab?.url,
    pageUrl: tab?.url,
    title: tab?.title,
    mime,
  });
  const reply = await send({ type: "download", item, show_dialog: true });
  if (!reply.ok) {
    await setStatus(
      reply.code === "host_unavailable" ? { state: "host_unavailable", error: reply.error } : replyStatus(reply),
    );
  }
  return reply;
}

// ---- context menus ----

function t(key) {
  return ext.i18n.getMessage(key) || key;
}

function createMenus() {
  ext.contextMenus.removeAll(() => {
    ext.contextMenus.create({ id: "ydm-link", title: t("menuLink"), contexts: ["link"] });
    ext.contextMenus.create({ id: "ydm-media", title: t("menuMedia"), contexts: ["video", "audio"] });
    ext.contextMenus.create({ id: "ydm-all", title: t("menuAll"), contexts: ["page", "link", "selection"] });
  });
}

ext.runtime.onInstalled.addListener(() => {
  createMenus();
  hello();
});
ext.runtime.onStartup?.addListener(() => {
  createMenus();
  hello();
});

async function downloadOne(url, pageUrl) {
  if (!isHttp(url)) return;
  const item = await buildItem(url, { referrer: pageUrl, pageUrl });
  const reply = await send({ type: "download", item, show_dialog: true });
  if (!reply.ok) {
    await setStatus(
      reply.code === "host_unavailable" ? { state: "host_unavailable", error: reply.error } : replyStatus(reply),
    );
  }
}

async function openLinkPicker(tab) {
  let links = [];
  try {
    links = await ext.tabs.sendMessage(tab.id, { type: "collectLinks" });
  } catch {
    // content script not available on this page (e.g. chrome:// pages)
  }
  const token = String(Date.now());
  await session.set({ [`links-${token}`]: { pageUrl: tab.url, links: uniqueLinks(links) } });
  await ext.tabs.create({ url: ext.runtime.getURL(`src/links.html?t=${token}`), index: tab.index + 1 });
}

ext.contextMenus.onClicked.addListener((info, tab) => {
  if (info.menuItemId === "ydm-link") downloadOne(info.linkUrl, info.pageUrl);
  else if (info.menuItemId === "ydm-media" && tab) {
    sniffed(tab.id).then((list) => {
      const pick = pickVideoSource(info.srcUrl, list);
      if (pick) downloadVideo(pick.url, tab, list.find((x) => x.url === pick.url)?.mime);
    });
  }
  else if (info.menuItemId === "ydm-all" && tab) openLinkPicker(tab);
});

// ---- messages from the content script, popup and link picker ----

ext.runtime.onMessage.addListener((msg, sender, respond) => {
  switch (msg?.type) {
    case "altClick":
      altClick = { url: msg.url, time: Date.now() };
      return false;
    case "clickCaptureConfig":
      getState().then((s) => respond(clickCaptureConfig(!!ext.downloads, s.enabled, s.rules, appDown(s))));
      return true;
    case "linkClick":
      // Safari: a held link click. Reply {taken} so the page can fall back.
      (async () => {
        const state = await getState();
        const rules = await currentRules(state);
        if (!linkClickDecision(msg.url, msg.pageUrl, rules).capture) return respond({ taken: false });
        const item = await buildItem(msg.url, { referrer: msg.pageUrl, pageUrl: msg.pageUrl });
        const reply = await send({ type: "download", item });
        if (!reply.ok) {
          await setStatus(
            reply.code === "host_unavailable" ? { state: "host_unavailable", error: reply.error } : replyStatus(reply),
          );
        }
        respond({ taken: !!reply.ok });
      })().catch(() => respond({ taken: false }));
      return true;
    case "status":
      getState().then((s) => respond({ enabled: s.enabled, status: s.status, rules: s.rules }));
      return true;
    case "hello":
      hello().then(respond);
      return true;
    case "setEnabled":
      local.set({ enabled: !!msg.enabled }).then(() => respond({ ok: true }));
      return true;
    case "sniffed":
      sniffed(msg.tabId).then(respond);
      return true;
    case "downloadSniffed":
      ext.tabs.get(msg.tabId).then(async (tab) => {
        const item = (await sniffed(msg.tabId)).find((x) => x.url === msg.url);
        respond(await downloadVideo(msg.url, tab, item?.mime));
      });
      return true;
    case "downloadVideo": {
      // From the floating button on a page video.
      const tab = sender.tab;
      sniffed(tab.id).then(async (list) => {
        const pick = pickVideoSource(msg.src, list);
        if (!pick) {
          respond({ ok: false, error: "no_source" });
          return;
        }
        const item = list.find((x) => x.url === pick.url);
        respond(await downloadVideo(pick.url, tab, item?.mime));
      });
      return true;
    }
    case "downloadMany":
      (async () => {
        const items = [];
        for (const url of msg.urls || []) {
          if (isHttp(url)) items.push(await buildItem(url, { referrer: msg.pageUrl, pageUrl: msg.pageUrl }));
        }
        respond(await send({ type: "download_many", items }));
      })();
      return true;
    default:
      return false;
  }
});
