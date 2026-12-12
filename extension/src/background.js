// YDM background (service worker in Chrome, event page in Firefox).
//
// Takes over browser downloads that match the app's rules, adds the
// context menu entries and talks to YDM through the native host.

import {
  DEFAULT_RULES,
  HOST_NAME,
  baseName,
  cookieHeader,
  envelope,
  isAltBypassed,
  isHttp,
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
// is the only event in Firefox, where the name is known too).
ext.downloads.onCreated.addListener((item) => {
  onCreated(item).catch((e) => console.warn("YDM:", e));
});

if (ext.downloads.onDeterminingFilename) {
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
  else if (info.menuItemId === "ydm-media") downloadOne(info.srcUrl, info.pageUrl);
  else if (info.menuItemId === "ydm-all" && tab) openLinkPicker(tab);
});

// ---- messages from the content script, popup and link picker ----

ext.runtime.onMessage.addListener((msg, sender, respond) => {
  switch (msg?.type) {
    case "altClick":
      altClick = { url: msg.url, time: Date.now() };
      return false;
    case "status":
      getState().then((s) => respond({ enabled: s.enabled, status: s.status, rules: s.rules }));
      return true;
    case "hello":
      hello().then(respond);
      return true;
    case "setEnabled":
      local.set({ enabled: !!msg.enabled }).then(() => respond({ ok: true }));
      return true;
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
