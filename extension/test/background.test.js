// Exercise the real event handlers with local mocks. No browser, requests
// or native process are involved.
import { test } from "node:test";
import assert from "node:assert/strict";
import { DEFAULT_RULES, PROTOCOL_VERSION } from "../src/rules.js";

const zip = "https://example.test/a.zip";
const ok = { ok: true, v: PROTOCOL_VERSION };
const saved = m => ({ ...ok, request_id: m.request_id, task_ids: [1] });
const flush = () => new Promise((resolve) => setImmediate(resolve));
let instance = 0;

function event() {
  const listeners = [];
  return {
    addListener: (fn) => listeners.push(fn),
    fire: (...args) => listeners.map((fn) => fn(...args)).at(-1),
  };
}

async function setup(t, { safari = false } = {}) {
  const calls = [];
  const state = { enabled: true, rules: DEFAULT_RULES, rulesAt: Date.now() };
  const downloads = {
    onCreated: event(),
    onDeterminingFilename: event(),
    pause: async (id) => calls.push(["pause", id]),
    cancel: async (id) => calls.push(["cancel", id]),
    resume: async (id) => calls.push(["resume", id]),
    erase: async ({ id }) => calls.push(["erase", id]),
    download: async (d) => calls.push(["replay", d.url]),
  };
  const host = { reply: m => ({ ...saved(m), rules: DEFAULT_RULES }) };
  const runtime = {
    id: "ydm", getManifest: () => ({ version: "0.1.0" }),
    onInstalled: event(), onStartup: event(), onMessage: event(),
    sendNativeMessage: async (_, m) => {
      calls.push([m.type, m.item?.url]);
      return host.reply(m);
    },
  };
  const webRequest = { onHeadersReceived: event() };
  const previous = globalThis.browser;
  globalThis.browser = {
    storage: { local: { get: async (defaults) => ({ ...defaults, ...state }), set: async (s) => Object.assign(state, s) } },
    action: { setBadgeText: async () => {}, setBadgeBackgroundColor: async () => {} },
    cookies: { getAll: async () => [] },
    tabs: { onUpdated: event(), onRemoved: event() },
    contextMenus: { onClicked: event() },
    runtime, webRequest, downloads: safari ? undefined : downloads,
  };
  t.after(() => { globalThis.browser = previous; });
  t.mock.timers.enable({ apis: ["setTimeout"] });
  await import(`../src/background.js?test=${++instance}`);
  const observe = (url, method = "GET", requestId = "1", statusCode = 200) =>
    webRequest.onHeadersReceived.fire({ tabId: -1, url, method, requestId, statusCode });
  const create = (item) => downloads.onCreated.fire(item);
  const filename = (item) =>
    downloads.onDeterminingFilename.fire(item, () => calls.push(["suggest", item.id]));
  const message = (msg) => new Promise((resolve) => runtime.onMessage.fire(msg, {}, resolve));
  const manual = (linkUrl) => globalThis.browser.contextMenus.onClicked.fire({ menuItemId: "ydm-link", linkUrl });
  return { calls, state, host, downloads, observe, create, filename, message, manual };
}

test("the browser download is cancelled only after a positive native acknowledgment", async (t) => {
  const { calls, host, observe, create, filename } = await setup(t);
  let accept;
  host.reply = m => new Promise((resolve) => { accept = () => resolve(saved(m)); });
  const item = { id: 1, url: zip };
  observe(zip);
  create(item);
  assert.equal(filename(item), true);
  await flush();
  assert.deepEqual(calls, [["pause", 1], ["take_over", zip]]);
  accept();
  await flush();
  assert.deepEqual(calls, [["pause", 1], ["take_over", zip], ["cancel", 1], ["erase", 1], ["suggest", 1]]);
});

test("an IPC failure resumes the original id, respects cooldown and permits a later retry", async (t) => {
  const { calls, host, state, observe, create, filename, message } = await setup(t);
  host.reply = () => ({ ok: false, code: "app_unavailable", v: PROTOCOL_VERSION });
  observe(zip);
  create({ id: 2, url: zip });
  filename({ id: 2, url: zip });
  await flush();
  assert.deepEqual(calls.splice(0), [["pause", 2], ["take_over", zip], ["capture_status", undefined]]);
  t.mock.timers.tick(21_000);
  await flush();
  assert.deepEqual(calls.splice(0), [["resume", 2], ["suggest", 2]]);
  assert.equal(state.status.state, "app_unavailable");
  observe(zip);
  create({ id: 3, url: zip });
  await flush();
  assert.deepEqual(calls, []);
  host.reply = m => ({ ...saved(m), rules: DEFAULT_RULES });
  await message({ type: "hello" });
  observe(zip);
  create({ id: 4, url: zip });
  await flush();
  assert.deepEqual(calls, [["hello", undefined], ["pause", 4], ["take_over", zip], ["cancel", 4], ["erase", 4]]);
});

test("missing host and invalid or incompatible replies leave the original intact", async (t) => {
  const { calls, host, state, observe, create } = await setup(t);
  let id = 0;
  for (const reply of [() => { throw Error("offline"); }, () => null, () => ({ ...ok, v: 42 }), () => ({ ok: true })]) {
    state.status = null;
    host.reply = reply;
    observe(zip);
    create({ id: ++id, url: zip });
    await flush();
    if (id === 2 || id === 4) {
      t.mock.timers.tick(21_000);
      await flush();
    }
    assert.deepEqual(calls.splice(0), [["pause", id], ["take_over", zip],
      ...(id === 3 ? [] : [["capture_status", undefined]]), ["resume", id]]);
  }
});

test("a hung host releases the original and a late acknowledgment cannot cancel it", async (t) => {
  const { calls, host, observe, create } = await setup(t);
  let accept;
  host.reply = m => m.cancel ? { ...ok, ok: false, code: "cancelled" } :
    new Promise((resolve) => { accept = () => resolve(saved(m)); });
  observe(zip);
  create({ id: 1, url: zip });
  await flush();
  t.mock.timers.tick(50_000);
  await flush();
  accept();
  await flush();
  assert.deepEqual(calls, [["pause", 1], ["take_over", zip], ["capture_status", undefined], ["resume", 1]]);
});

test("an ambiguous GET and POST to the same URL is left alone until the conflict expires", async (t) => {
  const { calls, observe, create, state } = await setup(t);
  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  observe(zip, "POST", "p");
  observe(zip, "GET", "g");
  create({ id: 1, url: zip });
  await flush();
  assert.deepEqual(calls, []);
  now += 61_000;
  state.rulesAt = now;
  observe(zip);
  create({ id: 2, url: zip });
  await flush();
  assert.deepEqual(calls, [["pause", 2], ["take_over", zip], ["cancel", 2], ["erase", 2]]);
});

test("manual handoff stays available even when automatic capture is disabled", async (t) => {
  const { calls, state, manual } = await setup(t);
  state.enabled = false;
  const url = zip + "?single_use=1";
  manual(url);
  await flush();
  assert.deepEqual(calls, [["download", url]]);
});

test("a completed or already paused download is never forwarded", async (t) => {
  const { calls, downloads, observe, create } = await setup(t);
  observe(zip);
  create({ id: 1, url: zip, paused: true });
  create({ id: 2, url: zip, state: "complete" });
  downloads.pause = async (id) => { calls.push(["pause", id]); throw Error("already finished"); };
  create({ id: 3, url: zip });
  await flush();
  assert.deepEqual(calls, [["pause", 3]]);
});

test("no auto handoff for POST, unknown method, one-use links or redirects from POST", async (t) => {
  const { calls, observe, create } = await setup(t);
  create({ id: 1, url: zip });
  observe(zip + "?a=2", "POST");
  create({ id: 2, url: zip + "?a=2" });
  observe(zip + "?single_use=true");
  create({ id: 3, url: zip + "?single_use=true" });
  observe(zip + "?a=4", "POST", "4", 303);
  observe(zip + "?a=5", "GET", "4");
  create({ id: 4, url: zip + "?a=4", finalUrl: zip + "?a=5" });
  await flush();
  assert.deepEqual(calls, []);
});

test("a signed GET can match a late filename and still reach YDM only once", async (t) => {
  const { calls, observe, create, filename } = await setup(t);
  const url = "https://example.test/get?token=abcd&X-Amz-Signature=efgh";
  observe(url);
  create({ id: 1, url });
  filename({ id: 1, url, filename: "archive.zip" });
  await flush();
  assert.deepEqual(calls, [["pause", 1], ["take_over", url], ["cancel", 1], ["erase", 1], ["suggest", 1]]);
});

test("stale capture rules cannot override a newly disabled app", async (t) => {
  const { calls, host, state, observe, create } = await setup(t);
  state.rulesAt = 0;
  host.reply = () => ({ ...ok, rules: { ...DEFAULT_RULES, enabled: false } });
  observe(zip);
  create({ id: 1, url: zip });
  await flush();
  assert.deepEqual(calls, [["hello", undefined]]);
});

test("a cold-start handshake is shared with the first download", async (t) => {
  const { calls, host, state, observe, create, message } = await setup(t);
  state.rulesAt = 0;
  let accept;
  const handshake = new Promise((resolve) => { accept = resolve; });
  host.reply = (m) => m.type === "hello" ? handshake : saved(m);
  const status = message({ type: "hello" });
  observe(zip);
  create({ id: 1, url: zip });
  await flush();
  assert.deepEqual(calls, [["hello", undefined]]);
  accept({ ...ok, rules: DEFAULT_RULES });
  assert.equal((await status).state, "ok");
  await flush();
  assert.deepEqual(calls, [["hello", undefined], ["pause", 1], ["take_over", zip], ["cancel", 1], ["erase", 1]]);
});

test("Safari held clicks respect the current toggle and a negative native acknowledgment", async (t) => {
  const { calls, host, state, message } = await setup(t, { safari: true });
  const click = { type: "linkClick", url: zip };
  state.enabled = false;
  assert.deepEqual(await message(click), { taken: false });
  state.enabled = true;
  assert.deepEqual(await message({ ...click, url: zip + "?one-time=1" }), { taken: false });
  assert.deepEqual(calls, []);
  host.reply = m => ({ ok: false, code: m.cancel ? "cancelled" : "app_unavailable", v: PROTOCOL_VERSION });
  assert.deepEqual(await message(click), { taken: false });
  assert.deepEqual(calls, [["take_over", zip], ["capture_status", undefined]]);
});

test("a dialog ACK alone never releases the original download", async (t) => {
  const { calls, host, observe, create } = await setup(t);
  for (const [index, reply] of [
    () => ({ ...ok, task_ids: [] }),
    () => ({ ...ok, task_ids: [1], request_id: "wrong" }),
    m => ({ ...saved(m), task_ids: [0] }),
  ].entries()) {
    host.reply = m => m.cancel ? { ...ok, ok: false, code: "cancelled" } : reply(m);
    observe(zip);
    create({ id: index, url: zip });
    await flush();
    assert.deepEqual(calls.splice(0), [["pause", index], ["take_over", zip], ["capture_status", undefined], ["resume", index]]);
  }
});

test("a held browser download follows the correlated dialog decision", async (t) => {
  const { calls, host, observe, create } = await setup(t);
  for (const commit of [false, true]) {
    const id = commit ? 100 : 99;
    let decision, request;
    host.reply = m => {
      if (m.type === "take_over") {
        request = m.request_id;
        return { ...ok, request_id: request, task_ids: [], code: "pending" };
      }
      assert.equal(m.request_id, request);
      return new Promise(resolve => {
        decision = () => resolve(commit ? saved(m) : { ...ok, ok: false, code: "cancelled" });
      });
    };
    observe(zip);
    create({ id, url: zip });
    await flush();
    assert.deepEqual(calls.splice(0), [["pause", id], ["take_over", zip], ["capture_status", undefined]]);
    decision();
    await flush();
    assert.deepEqual(calls.splice(0), commit ? [["cancel", id], ["erase", id]] : [["resume", id]]);
  }
});

test("batch splits on encoded bytes and keeps failed indices in input order", async (t) => {
  const { host, message } = await setup(t);
  const urls = Array.from({ length: 140 }, (_, index) => zip + "?index=" + index);
  const bytes = [], failures = [];
  globalThis.browser.cookies.getAll = async () => [{ name: "fake", value: "中".repeat(5200) }];
  host.reply = m => {
    bytes.push(Buffer.byteLength(JSON.stringify(m)));
    const first = Number(new URL(m.items[0].url).searchParams.get("index"));
    failures.push(first);
    assert.equal(m.items[0].referrer, "https://source.test/");
    assert.equal(m.items[0].page_url, "https://source.test/");
    return { ...ok, code: "failed", task_ids: m.items.slice(1).map((_, n) => n + 1), failed_indices: [0] };
  };
  const outcome = await message({ type: "downloadMany", urls, pageUrl: "https://source.test/path?private=1#secret" });
  assert.equal(outcome.ok, false);
  assert.ok(bytes.length >= 3);
  assert.ok(bytes.every(length => length <= 1024 * 1024));
  assert.deepEqual(outcome.failed_indices, failures);
  assert.equal(outcome.task_ids.length, urls.length - failures.length);
});

test("an unconfirmed partial batch is never counted as entirely successful", async (t) => {
  const { host, message } = await setup(t);
  host.reply = () => ({ ...ok, code: "failed", task_ids: [1] });
  const reply = await message({ type: "downloadMany", urls: [zip, zip + "?b"] });
  assert.equal(reply.ok, false);
  assert.deepEqual(reply.uncertain_indices, [0, 1]);
});

test("lost contact with a live dialog waits for expiry before restoring the browser", async t => {
  const { calls, host, observe, create } = await setup(t);
  const start = Date.now();
  t.mock.method(Date, "now", () => start);
  host.reply = m => m.type === "take_over"
    ? { ...ok, code: "pending", request_id: m.request_id }
    : { ...ok, ok: false, code: "app_unavailable" };
  observe(zip);
  create({ id: 42, url: zip });
  await flush();
  assert.deepEqual(calls.splice(0), [
    ["pause", 42], ["take_over", zip], ["capture_status", undefined], ["capture_status", undefined],
  ]);
  t.mock.timers.tick(120_000);
  await flush();
  assert.deepEqual(calls, [["resume", 42]]);
});

test("a lost reply after task creation is resolved by request ID", async t => {
  const { calls, host, observe, create } = await setup(t);
  let original;
  host.reply = m => {
    if (m.type === "take_over") {
      original = m.request_id;
      return { ...ok, code: "pending", request_id: original };
    }
    if (m.cancel && m.request_id === original) return saved(m);
    throw Error("lost reply");
  };
  observe(zip);
  create({ id: 42, url: zip });
  await flush();
  assert.deepEqual(calls, [
    ["pause", 42], ["take_over", zip], ["capture_status", undefined], ["capture_status", undefined],
    ["cancel", 42], ["erase", 42],
  ]);
});

test("a failed initial IPC reply can hide a committed automatic download", async t => {
  const { calls, host, observe, create } = await setup(t);
  const requests = [];
  host.reply = m => {
    requests.push(m);
    return m.type === "take_over" ? { ...ok, ok: false, code: "app_unavailable" } : saved(m);
  };
  observe(zip);
  create({ id: 43, url: zip });
  await flush();
  assert.deepEqual(calls, [
    ["pause", 43], ["take_over", zip], ["capture_status", undefined], ["cancel", 43], ["erase", 43],
  ]);
  assert.equal(requests[1].request_id, requests[0].request_id);
  assert.equal(requests[1].cancel, true);
  assert.equal(requests[1].item, undefined);
});

test("a save claimed before expiry owns the decision until commit or failure", async t => {
  const { calls, host, observe, create, state } = await setup(t);
  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  for (const commit of [true, false]) {
    const id = commit ? 44 : 45;
    const requests = [];
    let finish;
    host.reply = m => {
      requests.push(m);
      const response = { ...ok, request_id: m.request_id, task_ids: [] };
      if (m.type === "take_over") return { ...response, code: "pending" };
      if (!m.cancel) {
        now = requests[0].expires_at + 1;
        return { ...response, code: "pending" };
      }
      if (requests.length === 3) return { ...response, code: "saving" };
      return new Promise(resolve => {
        finish = () => resolve(commit ? saved(m) : { ...ok, ok: false, code: "cancelled" });
      });
    };
    state.rulesAt = now;
    observe(zip);
    create({ id, url: zip });
    await flush();
    assert.deepEqual(calls.splice(0), [
      ["pause", id], ["take_over", zip], ["capture_status", undefined],
      ["capture_status", undefined], ["capture_status", undefined],
    ]);
    assert.ok(requests.every(m => m.request_id === requests[0].request_id));
    assert.deepEqual(requests.slice(1).map(m => m.cancel), [false, true, true]);
    finish();
    await flush();
    assert.deepEqual(calls.splice(0), commit ? [["cancel", id], ["erase", id]] : [["resume", id]]);
  }
});
