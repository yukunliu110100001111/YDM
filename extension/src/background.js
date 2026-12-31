// YDM background (service worker in Chrome, event page in Firefox).
//
// Takes over browser downloads that match the app's rules, adds the
// context menu entries and talks to YDM through the native host.

import {
  HOST_NAME,
  PROTOCOL_VERSION,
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
  sourceUrl,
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

/** Last Option/Alt-click on a link, reported by the content script. */
let altClick = null;

// ---- native host ----

async function send(msg, timeoutMs = 50_000) {
  let timeout;
  try {
    // The host normally gives up after 15s for launch + 30s for IPC. Guard
    // against a hung host too, so no download stays paused indefinitely.
    const reply = await Promise.race([
      ext.runtime.sendNativeMessage(HOST_NAME, envelope(msg)),
      new Promise((_, reject) => {
        timeout = setTimeout(() => reject(new Error("YDM host timeout")), timeoutMs);
      }),
    ]);
    if (reply?.ok === false) return reply;
    if (reply?.ok !== true || reply.v !== PROTOCOL_VERSION) {
      const mismatch = reply?.v != null && reply.v !== PROTOCOL_VERSION;
      return { ok: false, code: mismatch ? "version_mismatch" : "bad_reply", error: "Invalid YDM reply" };
    }
    return reply;
  } catch (e) {
    // Host not installed / crashed.
    return { ok: false, code: "host_unavailable", error: String(e?.message ?? e) };
  } finally {
    clearTimeout(timeout);
  }
}

async function setStatus(status) {
  await local.set({ status: { ...status, at: Date.now() } });
  const bad = status.state === "mismatch";
  await ext.action.setBadgeText({ text: bad ? "!" : "" });
  if (bad) await ext.action.setBadgeBackgroundColor({ color: "#d93025" });
}

// Installation, popup and first download can race while the app starts.
// Share one native process and one attempt to launch the app.
let pendingHello;
function hello() {
  pendingHello ??= handshake().finally(() => { pendingHello = null; });
  return pendingHello;
}

async function handshake() {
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

/** Wait for the app's capture preferences before pausing a browser download. */
async function currentRules(state) {
  if (!state.enabled || appDown(state)) return null;
  if (state.rules && Date.now() - state.rulesAt <= RULES_MAX_AGE && (!state.status || state.status.state === "ok")) {
    return state.rules;
  }
  if ((await hello()).state !== "ok") return null;
  const fresh = await getState();
  return fresh.enabled && Date.now() - fresh.rulesAt <= RULES_MAX_AGE ? fresh.rules : null;
}

/** YDM looked unreachable very recently: let the browser download. */
function appDown(state) {
  const s = state.status;
  if (!s || s.state === "ok") return false;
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
    referrer: sourceUrl(extra.referrer, url),
    user_agent: navigator.userAgent,
    cookies: cookies || null,
    file_size: extra.fileSize > 0 ? extra.fileSize : null,
    mime: extra.mime || null,
    page_url: sourceUrl(extra.pageUrl, url),
    title: extra.title || null,
  };
}

// ---- download capture ----

const ownId = ext.runtime.id;

// Only explicit single-use markers. Signatures and tokens by themselves are
// common on ordinary CDN links and say nothing about replayability.
function singleUse(url) {
  try {
    const u = new URL(url);
    const marker = /^(?:one[-_]?(?:time|use|shot)|single[-_]?use|use[-_]?once)(?:[-_]?(?:url|link|token|key|download))?$/i;
    if (decodeURIComponent(u.pathname).split("/").some((part) => marker.test(part))) return true;
    for (const [key, value] of u.searchParams) {
      if (marker.test(key) && !/^(?:false|0|no|off)$/i.test(value)) return true;
      if (/^max[-_]?(?:uses|downloads)$/i.test(key) && value === "1") return true;
    }
    return false;
  } catch {
    return true;
  }
}

// DownloadItem usually lacks the request method. Keep a small, short-lived
// memory-only index of responses; an unobserved request stays in the browser.
const responses = new Map();
const unsafeRedirects = new Map();
const RESPONSE_MAX_AGE = 60_000;
const requestKey = (url) => url.split("#")[0];
function remember(map, key, value) {
  map.delete(key);
  map.set(key, value);
  if (map.size > 512) map.delete(map.keys().next().value);
}

if (ext.downloads) {
  ext.webRequest?.onHeadersReceived.addListener((d) => {
    const now = Date.now();
    for (const [url, entry] of responses) {
      if (now - entry.at < RESPONSE_MAX_AGE) break;
      responses.delete(url);
    }
    const key = requestKey(d.url);
    const redirect = d.statusCode >= 300 && d.statusCode < 400;
    const safe = d.method === "GET" && d.statusCode < 400 && !unsafeRedirects.has(d.requestId) && !singleUse(key);
    if (redirect && !safe) remember(unsafeRedirects, d.requestId, true);
    if (!redirect) unsafeRedirects.delete(d.requestId);
    // DownloadItem does not expose requestId. If GET and POST race to the
    // same URL we cannot tell which one became a download.
    const blockedUntil = safe ? responses.get(key)?.blockedUntil ?? 0 : now + RESPONSE_MAX_AGE;
    remember(responses, key, { blockedUntil, requestId: d.requestId, at: now });
  }, { urls: ["http://*/*", "https://*/*"] });
}

function replayable(item) {
  if (item.method && item.method !== "GET") return false;
  const from = responses.get(requestKey(item.url));
  const to = responses.get(requestKey(item.finalUrl || item.url));
  const now = Date.now();
  return from && to && from.requestId === to.requestId &&
    now >= Math.max(from.blockedUntil, to.blockedUntil) &&
    now - Math.min(from.at, to.at) < RESPONSE_MAX_AGE;
}

/** Return true only if a later Content-Disposition filename may change the decision. */
async function tryCapture(item) {
  if (item.byExtensionId === ownId || item.paused || (item.state && item.state !== "in_progress")) {
    return false;
  }
  if (!replayable(item) || isAltBypassed(altClick, item, Date.now())) return false;
  const rules = await currentRules(await getState());
  if (!rules) return false;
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
  if (d.capture) await takeOver(item);
  return d.reason === "extension";
}

// The app only confirms a takeover once add/refresh has committed. A dialog
// alone is not an acknowledgement. The app long-polls in a blocking pool.
async function handoff(item) {
  const request_id = crypto.randomUUID();
  const expires_at = Date.now() + 120_000;
  const committed = r => r.ok && r.request_id === request_id && !r.code &&
    Array.isArray(r.task_ids) && r.task_ids.length === 1 &&
    Number.isSafeInteger(r.task_ids[0]) && r.task_ids[0] > 0;
  const inState = (r, code) => r.ok && r.request_id === request_id &&
    r.code === code && !r.task_ids?.length;
  const check = (cancel, timeoutMs) =>
    send({ type: "capture_status", request_id, cancel }, timeoutMs);
  let reply = await send({ type: "take_over", item, request_id, expires_at });
  let polls = 0;
  while (inState(reply, "pending") && Date.now() < expires_at && polls < 30) {
    polls++;
    reply = await check(false, Math.max(1, Math.min(50_000, expires_at - Date.now())));
  }
  if (committed(reply)) return reply;
  if (!reply.ok && (reply.code === "cancelled" ||
      (!polls && ["version_mismatch", "bad_request"].includes(reply.code)))) return reply;
  // Even the initial app_unavailable can mean that the host wrote the
  // request and then lost the reply. Reconcile that ID, never resend item.
  let last = inState(reply, "saving") ? reply : await check(true, polls ? 50_000 : 10_000);
  // The deadline only applies to claiming the dialog. Once the user has
  // submitted, a credential prompt or link verification can outlast it.
  // A live server long-polls for 8 s and cannot cancel an in-flight save.
  // Keep the original intact until we know which side owns the download.
  while (inState(last, "saving")) {
    last = await check(true);
    if (!last.ok && last.code !== "cancelled") last = await check(true, 10_000);
  }
  if (committed(last)) return last;
  // An unreachable app could still have the dialog open. Let its 20-second
  // lease (browser/handoff.rs) lapse before restoring the original.
  if ((polls || reply.code !== "host_unavailable") &&
      last.code !== "cancelled" && Date.now() < expires_at) {
    await new Promise(resolve => setTimeout(resolve, Math.min(21_000, expires_at - Date.now())));
  }
  return reply.ok ? { ok: false, code: "cancelled" } : reply;
}

async function takeOver(item) {
  const url = item.finalUrl || item.url;
  if (!ext.downloads.pause || !ext.downloads.resume) return;
  const dl = await buildItem(url, {
    filename: baseName(item.filename) || null,
    referrer: item.referrer,
    fileSize: item.totalBytes ?? item.fileSize,
    mime: item.mime,
    pageUrl: item.referrer,
  });
  try {
    await ext.downloads.pause(item.id);
  } catch {
    return; // finished, gone, or cannot be paused safely
  }
  const reply = await handoff(dl).catch(() => ({ ok: false, code: "host_unavailable" }));
  if (!reply.ok) {
    // Keep the original request, cookies, file location and browser history.
    try {
      await ext.downloads.resume(item.id);
    } catch (e) {
      console.warn("YDM: browser resume failed", e);
    }
    if (reply.code === "cancelled") return;
    await setStatus(
      reply.code === "host_unavailable" ? { state: "host_unavailable", error: reply.error } : replyStatus(reply),
    );
    return;
  }
  // The host accepted the task. Never start a second request if cancellation fails.
  try {
    await ext.downloads.cancel(item.id);
    await ext.downloads.erase({ id: item.id });
  } catch (e) {
    console.warn("YDM: browser cleanup failed", e);
  }
}

/** Chrome may fire both events while the same handoff is pending. */
const decisions = new Map();

function decide(item, withFilename = false) {
  const earlier = decisions.get(item.id);
  if (earlier && !withFilename) return earlier;
  const p = (async () => {
    if (earlier && !(await earlier)) return false;
    return tryCapture(item);
  })().catch((e) => {
    console.warn("YDM:", e);
    return false;
  });
  decisions.set(item.id, p);
  p.then(() => setTimeout(() => {
    if (decisions.get(item.id) === p) decisions.delete(item.id);
  }, 60_000));
  return p;
}

// Decide as soon as the download exists (URL, type and size are known; this
// is the only event in Firefox, where the name is known too). Safari has no
// downloads API: there the content script captures link clicks instead.
ext.downloads?.onCreated.addListener((item) => {
  decide(item);
});

if (ext.downloads?.onDeterminingFilename) {
  // Chrome: the real file name (Content-Disposition) arrives later. Downloads
  // that only match by that name are taken over here.
  ext.downloads.onDeterminingFilename.addListener((item, suggest) => {
    decide(item, true).then(() => suggest());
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

// Stay below the 1 MiB native framing limit, allowing headroom for browser
// serializers. Build and release one batch at a time, preserving input indices.
async function downloadMany(urls, pageUrl) {
  const encoder = new TextEncoder();
  const bytes = value => encoder.encode(JSON.stringify(value)).byteLength;
  const limit = 960 * 1024;
  const base = bytes(envelope({ type: "download_many", items: [] }));
  const failed = [];
  const uncertain = [];
  const added = [];
  let batch = [];
  let size = base;
  async function flush() {
    if (!batch.length) return;
    const reply = await send({ type: "download_many", items: batch.map(row => row.item) });
    const ids = Array.isArray(reply.task_ids) ? reply.task_ids : [];
    const indices = Array.isArray(reply.failed_indices) ? reply.failed_indices : [];
    const valid = ids.every(id => Number.isSafeInteger(id) && id > 0) &&
      ids.length + indices.length === batch.length && new Set(indices).size === indices.length &&
      indices.every(i => Number.isInteger(i) && i >= 0 && i < batch.length);
    if (valid && (reply.ok || ids.length === 0)) {
      added.push(...ids);
      failed.push(...indices.map(i => batch[i].index));
    } else {
      // Lost reply or an old app reporting only a partial task count.
      // Do not silently retry items that may already have been queued.
      uncertain.push(...batch.map(row => row.index));
    }
    batch = [];
    size = base;
  }
  for (const [index, url] of urls.entries()) {
    if (!isHttp(url)) {
      failed.push(index);
      continue;
    }
    const item = await buildItem(url, { referrer: pageUrl, pageUrl });
    const length = bytes(item);
    if (length + base > limit) {
      failed.push(index);
      continue;
    }
    if (batch.length >= 100 || size + length + 1 > limit) await flush();
    size += length + (batch.length ? 1 : 0);
    batch.push({ item, index });
  }
  await flush();
  return {
    ok: !failed.length && !uncertain.length,
    task_ids: added, failed_indices: failed, uncertain_indices: uncertain,
  };
}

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
        const rules = await currentRules(await getState());
        if (!rules || singleUse(msg.url) || !linkClickDecision(msg.url, msg.pageUrl, rules).capture) {
          return respond({ taken: false });
        }
        const item = await buildItem(msg.url, { referrer: msg.pageUrl, pageUrl: msg.pageUrl });
        const reply = await handoff(item);
        if (!reply.ok && reply.code !== "cancelled") {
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
      downloadMany(msg.urls || [], msg.pageUrl).then(respond).catch(() => respond({ ok: false }));
      return true;
    default:
      return false;
  }
});
