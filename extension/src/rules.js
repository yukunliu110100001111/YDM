// Pure capture logic, shared by the background script and the tests.
// No browser APIs in this file.

/** Must match native_host::protocol::PROTOCOL_VERSION. */
export const PROTOCOL_VERSION = 1;
export const HOST_NAME = "app.ydm.host";

/** Used until the app has sent its own rules. */
export const DEFAULT_RULES = {
  enabled: true,
  extensions: [
    "7z", "aac", "apk", "avi", "bz2", "deb", "dmg", "doc", "docx", "epub", "exe", "flac",
    "gz", "img", "iso", "m4a", "m4v", "mkv", "mov", "mp3", "mp4", "msi", "ogg", "pdf",
    "pkg", "ppt", "pptx", "rar", "rpm", "tar", "tgz", "wav", "webm", "wmv", "xls", "xlsx",
    "xz", "zip", "zst",
  ],
  min_size: 0,
  blocked_domains: [],
  allowed_domains: [],
};

/** Extensions for common download MIME types when the name has none. */
const MIME_EXT = {
  "application/zip": "zip",
  "application/x-zip-compressed": "zip",
  "application/x-7z-compressed": "7z",
  "application/vnd.rar": "rar",
  "application/x-rar-compressed": "rar",
  "application/gzip": "gz",
  "application/x-gzip": "gz",
  "application/x-tar": "tar",
  "application/x-xz": "xz",
  "application/x-bzip2": "bz2",
  "application/pdf": "pdf",
  "application/x-apple-diskimage": "dmg",
  "application/x-iso9660-image": "iso",
  "application/vnd.android.package-archive": "apk",
  "application/x-msdownload": "exe",
  "application/x-msi": "msi",
  "video/mp4": "mp4",
  "video/webm": "webm",
  "video/x-matroska": "mkv",
  "video/quicktime": "mov",
  "audio/mpeg": "mp3",
  "audio/flac": "flac",
  "audio/mp4": "m4a",
};

export function hostOf(url) {
  try {
    return new URL(url).hostname.toLowerCase();
  } catch {
    return "";
  }
}

export function isHttp(url) {
  return /^https?:\/\//i.test(url || "");
}

/** `example.com` matches itself and any subdomain. Accepts `*.x`, URLs. */
export function domainMatches(host, pattern) {
  let p = String(pattern || "").trim().toLowerCase();
  if (!p || !host) return false;
  if (p.includes("://")) p = hostOf(p);
  p = p.replace(/^\*\./, "").replace(/^\./, "").replace(/\/.*$/, "");
  return host === p || host.endsWith("." + p);
}

/** Last path component of a path or URL, without query/fragment. */
export function baseName(nameOrUrl) {
  if (!nameOrUrl) return "";
  let s = String(nameOrUrl);
  if (isHttp(s)) {
    try {
      s = decodeURIComponent(new URL(s).pathname);
    } catch {
      return "";
    }
  }
  return s.split(/[\\/]/).pop() || "";
}

/** Lower-case extension without the dot ("tar.gz" counts as "gz"). */
export function extensionOf(name) {
  const b = baseName(name);
  const i = b.lastIndexOf(".");
  if (i <= 0 || i === b.length - 1) return "";
  return b.slice(i + 1).toLowerCase();
}

function normalizeExt(e) {
  return String(e).trim().replace(/^\./, "").toLowerCase();
}

/**
 * Decide whether to take over a browser download.
 * @param {{url: string, finalUrl?: string, filename?: string, mime?: string,
 *          totalBytes?: number, referrer?: string}} dl
 * @param {typeof DEFAULT_RULES} rules
 * @returns {{capture: boolean, reason: string}}
 */
export function shouldCapture(dl, rules) {
  const r = { ...DEFAULT_RULES, ...(rules || {}) };
  const url = dl.finalUrl || dl.url;
  if (!r.enabled) return { capture: false, reason: "disabled" };
  if (!isHttp(url)) return { capture: false, reason: "scheme" };

  const hosts = [hostOf(dl.url), hostOf(url), hostOf(dl.referrer)].filter(Boolean);
  if (r.blocked_domains.some((p) => hosts.some((h) => domainMatches(h, p)))) {
    return { capture: false, reason: "blocked" };
  }
  if (
    r.allowed_domains.length > 0 &&
    !r.allowed_domains.some((p) => hosts.some((h) => domainMatches(h, p)))
  ) {
    return { capture: false, reason: "not_allowed" };
  }

  const ext =
    extensionOf(dl.filename) ||
    extensionOf(url) ||
    extensionOf(dl.url) ||
    MIME_EXT[String(dl.mime || "").split(";")[0].trim().toLowerCase()] ||
    "";
  const exts = r.extensions.map(normalizeExt);
  if (!ext || !exts.includes(ext)) return { capture: false, reason: "extension" };

  // Unknown size (-1/0/undefined) is captured; the app can handle it.
  if (r.min_size > 0 && dl.totalBytes > 0 && dl.totalBytes < r.min_size) {
    return { capture: false, reason: "too_small" };
  }
  return { capture: true, reason: "match" };
}

/** `Cookie` header from `cookies.getAll` results. */
export function cookieHeader(cookies) {
  return (cookies || []).map((c) => `${c.name}=${c.value}`).join("; ");
}

/**
 * Option/Alt-click bypass: the user held Option on a link within `windowMs`
 * before this download started (any link if the URL changed via redirect).
 */
export function isAltBypassed(alt, dl, now, windowMs = 5000) {
  if (!alt || now - alt.time > windowMs) return false;
  if (alt.url === dl.url || alt.url === dl.finalUrl) return true;
  return now - alt.time <= 1500;
}

/** Links from a page for "download all links": http(s) only, de-duplicated. */
export function uniqueLinks(links) {
  const seen = new Set();
  const out = [];
  for (const l of links || []) {
    if (!isHttp(l.url)) continue;
    const u = l.url.split("#")[0];
    if (seen.has(u)) continue;
    seen.add(u);
    out.push({ url: u, text: (l.text || "").trim().slice(0, 200), ext: extensionOf(u) });
  }
  return out;
}

/** Wire message to the host. */
export function envelope(msg) {
  return { v: PROTOCOL_VERSION, ...msg };
}

/** Classify a host/app reply into a status the popup can show. */
export function replyStatus(reply) {
  if (!reply) return { state: "error", error: "no reply" };
  if (reply.code === "version_mismatch" || (reply.v && reply.v !== PROTOCOL_VERSION)) {
    return { state: "mismatch", error: reply.error || `protocol ${reply.v}`, app: reply.app_version };
  }
  if (reply.code === "app_unavailable") return { state: "app_unavailable", error: reply.error };
  if (!reply.ok) return { state: "error", error: reply.error || reply.code || "error" };
  return { state: "ok", app: reply.app_version };
}
