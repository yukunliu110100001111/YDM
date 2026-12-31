import { test } from "node:test";
import assert from "node:assert/strict";
import {
  DEFAULT_RULES,
  baseName,
  cookieHeader,
  domainMatches,
  envelope,
  extensionOf,
  isAltBypassed,
  replyStatus,
  shouldCapture,
  uniqueLinks,
} from "../src/rules.js";

test("extension and base name", () => {
  assert.equal(extensionOf("/Users/me/Downloads/a.ZIP"), "zip");
  assert.equal(extensionOf("https://h/dl/file.tar.gz?x=1#y"), "gz");
  assert.equal(extensionOf("https://h/download?id=3"), "");
  assert.equal(extensionOf(".hidden"), "");
  assert.equal(baseName("https://h/a%20b.pdf"), "a b.pdf");
  assert.equal(baseName("C:\\x\\y.exe"), "y.exe");
});

test("domain matching", () => {
  assert.ok(domainMatches("dl.example.com", "example.com"));
  assert.ok(domainMatches("example.com", "*.example.com"));
  assert.ok(domainMatches("example.com", "https://example.com/path"));
  assert.ok(!domainMatches("badexample.com", "example.com"));
  assert.ok(!domainMatches("example.com", ""));
});

test("capture decisions", () => {
  const r = DEFAULT_RULES;
  assert.deepEqual(shouldCapture({ url: "https://h/a.zip" }, r), { capture: true, reason: "match" });
  assert.equal(shouldCapture({ url: "https://h/page.html" }, r).reason, "extension");
  assert.equal(shouldCapture({ url: "blob:https://h/1" }, r).reason, "scheme");
  assert.equal(shouldCapture({ url: "data:text/plain,hi" }, r).reason, "scheme");
  // Name from the browser / content-disposition wins over the URL.
  assert.ok(shouldCapture({ url: "https://h/get?id=1", filename: "/tmp/x.dmg" }, r).capture);
  // MIME fallback.
  assert.ok(shouldCapture({ url: "https://h/get?id=1", mime: "application/zip; charset=binary" }, r).capture);
  // Redirected URL.
  assert.ok(shouldCapture({ url: "https://h/go", finalUrl: "https://cdn/x.iso" }, r).capture);
  assert.equal(shouldCapture({ url: "https://h/a.zip" }, { ...r, enabled: false }).reason, "disabled");
});

test("size and domain rules", () => {
  const r = { ...DEFAULT_RULES, min_size: 1000 };
  assert.equal(shouldCapture({ url: "https://h/a.zip", totalBytes: 10 }, r).reason, "too_small");
  assert.ok(shouldCapture({ url: "https://h/a.zip", totalBytes: 5000 }, r).capture);
  assert.ok(shouldCapture({ url: "https://h/a.zip", totalBytes: -1 }, r).capture);

  const b = { ...DEFAULT_RULES, blocked_domains: ["example.com"] };
  assert.equal(shouldCapture({ url: "https://dl.example.com/a.zip" }, b).reason, "blocked");
  assert.equal(
    shouldCapture({ url: "https://cdn.net/a.zip", referrer: "https://example.com/p" }, b).reason,
    "blocked",
  );
  const a = { ...DEFAULT_RULES, allowed_domains: ["good.org"] };
  assert.equal(shouldCapture({ url: "https://other.net/a.zip" }, a).reason, "not_allowed");
  assert.ok(shouldCapture({ url: "https://files.good.org/a.zip" }, a).capture);
  // App-provided extensions may carry dots / capitals.
  const e = { ...DEFAULT_RULES, extensions: [".BIN"] };
  assert.ok(shouldCapture({ url: "https://h/fw.bin" }, e).capture);
  assert.ok(!shouldCapture({ url: "https://h/a.zip" }, e).capture);
});

test("option-click bypass", () => {
  const now = 100000;
  assert.ok(isAltBypassed({ url: "https://h/a.zip", time: now - 3000 }, { url: "https://h/a.zip" }, now));
  assert.ok(!isAltBypassed({ url: "https://h/a.zip", time: now - 6000 }, { url: "https://h/a.zip" }, now));
  // Redirected: accept any URL right after the click only.
  assert.ok(isAltBypassed({ url: "https://h/go", time: now - 500 }, { url: "https://cdn/x" }, now));
  assert.ok(!isAltBypassed({ url: "https://h/go", time: now - 3000 }, { url: "https://cdn/x" }, now));
  assert.ok(!isAltBypassed(null, { url: "x" }, now));
});

test("helpers", () => {
  assert.equal(cookieHeader([{ name: "a", value: "1" }, { name: "b", value: "2" }]), "a=1; b=2");
  assert.equal(cookieHeader([]), "");
  assert.deepEqual(
    uniqueLinks([
      { url: "https://h/a.zip#x", text: " A " },
      { url: "https://h/a.zip" },
      { url: "javascript:void(0)" },
      { url: "mailto:x@y" },
    ]),
    [{ url: "https://h/a.zip", text: "A", ext: "zip" }],
  );
  assert.deepEqual(envelope({ type: "hello" }), { v: 1, type: "hello" });
});

test("reply status", () => {
  assert.equal(replyStatus({ ok: true, v: 1, app_version: "0.1.0" }).state, "ok");
  assert.equal(replyStatus({ ok: false, v: 2, code: "version_mismatch" }).state, "mismatch");
  assert.equal(replyStatus({ ok: true, v: 2 }).state, "mismatch");
  assert.equal(replyStatus({ ok: false, v: 1, code: "app_unavailable" }).state, "app_unavailable");
  assert.equal(replyStatus({ ok: false, v: 1, error: "x" }).error, "x");
  assert.equal(replyStatus(undefined).state, "error");
});

import { addSniffed, classifyMedia, pickVideoSource } from "../src/rules.js";

test("media classification", () => {
  assert.deepEqual(classifyMedia({ url: "https://h/v/master.m3u8?t=1" }), { kind: "hls", type: "stream" });
  assert.deepEqual(classifyMedia({ url: "https://h/play", mime: "application/vnd.apple.mpegurl" }), {
    kind: "hls",
    type: "stream",
  });
  assert.equal(classifyMedia({ url: "https://h/m.mpd" }).kind, "dash");
  assert.equal(classifyMedia({ url: "https://h/p", mime: "application/dash+xml" }).kind, "dash");
  assert.deepEqual(classifyMedia({ url: "https://h/a.mp4", mime: "video/mp4", size: 10e6 }), {
    kind: "file",
    type: "video",
  });
  assert.equal(classifyMedia({ url: "https://h/a.mp3", mime: "audio/mpeg" }).type, "audio");
  assert.equal(classifyMedia({ url: "https://h/click.mp3", mime: "audio/mpeg", size: 2000 }), null);
  assert.equal(classifyMedia({ url: "https://h/seg12.ts", mime: "video/mp2t" }), null);
  assert.equal(classifyMedia({ url: "https://h/chunk.m4s", mime: "video/mp4" }), null);
  assert.equal(classifyMedia({ url: "https://h/page", mime: "text/html" }), null);
  assert.equal(classifyMedia({ url: "blob:https://h/1", mime: "video/mp4" }), null);
});

test("sniffed list and video source choice", () => {
  let l = [];
  l = addSniffed(l, { url: "a", kind: "hls" });
  l = addSniffed(l, { url: "b", kind: "hls" });
  l = addSniffed(l, { url: "a", kind: "hls" });
  assert.deepEqual(l.map((x) => x.url), ["b", "a"]);
  assert.equal(addSniffed(l, { url: "c" }, 2).length, 2);

  const sniffed = [
    { url: "https://h/v.mp4", kind: "file", type: "video" },
    { url: "https://h/master.m3u8", kind: "hls" },
    { url: "https://h/720.m3u8", kind: "hls" },
  ];
  assert.deepEqual(pickVideoSource("https://cdn/x.mp4", sniffed), { url: "https://cdn/x.mp4", kind: "file" });
  assert.deepEqual(pickVideoSource("blob:https://h/1", sniffed), { url: "https://h/master.m3u8", kind: "hls" });
  assert.deepEqual(pickVideoSource("blob:https://h/1", [sniffed[0]]), { url: "https://h/v.mp4", kind: "file" });
  assert.equal(pickVideoSource("blob:x", []), null);
});

test("safari click capture: config and decision", async () => {
  const { clickCaptureConfig, linkClickDecision, DEFAULT_RULES } = await import("../src/rules.js");
  const rules = { ...DEFAULT_RULES, extensions: ["ZIP", ".dmg"], blocked_domains: ["bad.com"] };
  assert.deepEqual(clickCaptureConfig(true, true, rules, false), { active: false, extensions: [] });
  assert.deepEqual(clickCaptureConfig(false, true, rules, false), { active: true, extensions: ["zip", "dmg"] });
  assert.equal(clickCaptureConfig(false, false, rules, false).active, false);
  assert.equal(clickCaptureConfig(false, true, rules, true).active, false);
  assert.equal(linkClickDecision("https://x.com/a.zip?x=1", "https://x.com/", rules).capture, true);
  assert.equal(linkClickDecision("https://bad.com/a.zip", "https://bad.com/", rules).capture, false);
  assert.equal(linkClickDecision("https://x.com/page.html", "https://x.com/", rules).capture, false);
});

test("referrers keep only a safe origin or same-origin path", async () => {
  const { sourceUrl } = await import("../src/rules.js");
  const page = "https://user:password@a.example.test/path?token=secret#private";
  assert.equal(sourceUrl(page, "https://a.example.test/file"), "https://a.example.test/path");
  assert.equal(sourceUrl(page, "https://a.example.test:444/file"), "https://a.example.test/");
  assert.equal(sourceUrl(page, "http://a.example.test/file"), null);
  assert.equal(sourceUrl("file:///tmp/test", "https://b.example.test/file"), null);
});
