// Static checks on the manifests and pages: referenced files exist, the
// Chrome key gives the extension ID the native host allows, every message
// key used in code exists in all locales.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (p) => readFileSync(join(root, p), "utf8");
const json = (p) => JSON.parse(read(p));
const chrome = json("manifest.json");
const firefox = json("manifest.firefox.json");

function chromeId(keyB64) {
  const hex = createHash("sha256").update(Buffer.from(keyB64, "base64")).digest("hex").slice(0, 32);
  return [...hex].map((c) => String.fromCharCode(97 + parseInt(c, 16))).join("");
}

test("chrome key matches the ID allowed by the native host manifest", () => {
  const rs = readFileSync(join(root, "../native-host/src/install.rs"), "utf8");
  const id = rs.match(/CHROME_EXTENSION_ID: &str = "([a-p]{32})"/)[1];
  assert.equal(chromeId(chrome.key), id);
  const gecko = rs.match(/FIREFOX_EXTENSION_ID: &str = "([^"]+)"/)[1];
  assert.equal(firefox.browser_specific_settings.gecko.id, gecko);
});

test("protocol version matches the Rust side", () => {
  const rs = readFileSync(join(root, "../native-host/src/protocol.rs"), "utf8");
  const v = Number(rs.match(/PROTOCOL_VERSION: u32 = (\d+)/)[1]);
  assert.match(read("src/rules.js"), new RegExp(`PROTOCOL_VERSION = ${v};`));
  const host = rs.match(/HOST_NAME: &str = "([^"]+)"/)[1];
  assert.match(read("src/rules.js"), new RegExp(`HOST_NAME = "${host}"`));
});

test("manifests agree and reference existing files", () => {
  for (const m of [chrome, firefox]) {
    assert.equal(m.manifest_version, 3);
    for (const p of ["downloads", "cookies", "contextMenus", "nativeMessaging", "storage"]) {
      assert.ok(m.permissions.includes(p), p);
    }
    const files = [
      ...Object.values(m.icons),
      m.action.default_popup,
      ...m.content_scripts.flatMap((c) => c.js),
      ...(m.background.scripts ?? [m.background.service_worker]),
    ];
    for (const f of files) assert.ok(existsSync(join(root, f)), f);
  }
  assert.equal(chrome.version, firefox.version);
  assert.equal(firefox.key, undefined);
});

test("pages reference existing files", () => {
  for (const page of ["src/popup.html", "src/links.html"]) {
    for (const [, ref] of read(page).matchAll(/(?:src|href)="([^"]+)"/g)) {
      assert.ok(existsSync(join(root, "src", ref)), `${page}: ${ref}`);
    }
  }
});

test("all message keys exist in every locale", () => {
  const used = new Set();
  for (const f of readdirSync(join(root, "src"))) {
    const text = read(`src/${f}`);
    for (const [, k] of text.matchAll(/data-i18n="(\w+)"/g)) used.add(k);
    for (const [, k] of text.matchAll(/\bt\("(\w+)"/g)) used.add(k);
    for (const [, k] of text.matchAll(/getMessage\("(\w+)"/g)) used.add(k);
  }
  for (const v of Object.values(chrome)) {
    const m = typeof v === "string" && v.match(/^__MSG_(\w+)__$/);
    if (m) used.add(m[1]);
  }
  assert.ok(used.size > 10);
  for (const loc of readdirSync(join(root, "_locales"))) {
    const msgs = json(`_locales/${loc}/messages.json`);
    for (const k of used) assert.ok(msgs[k], `${loc} missing ${k}`);
  }
});

test("safari manifest mirrors chrome without downloads or key", () => {
  const safari = json("manifest.safari.json");
  assert.equal(safari.manifest_version, 3);
  assert.equal(safari.version, chrome.version);
  assert.equal(safari.key, undefined);
  assert.ok(!safari.permissions.includes("downloads"));
  for (const p of ["nativeMessaging", "cookies", "contextMenus", "storage"]) assert.ok(safari.permissions.includes(p), p);
  assert.deepEqual(safari.content_scripts, chrome.content_scripts);
  assert.equal(safari.background.service_worker, chrome.background.service_worker);
});
