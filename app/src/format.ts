// Pure helpers (unit-tested in format.test.ts).
import type { Capture, LinkProgress, MediaProbe, ProbeResult, TaskInfo, TaskProgress } from "./api";

export function formatBytes(n: number | null | undefined): string {
  if (n == null) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n;
  let u = 0;
  while (v >= 1024 && u < units.length - 1) {
    v /= 1024;
    u++;
  }
  return u === 0 ? `${n} B` : `${v.toFixed(v >= 100 ? 0 : 1)} ${units[u]}`;
}

export function formatSpeed(bps: number): string {
  return bps > 0 ? `${formatBytes(Math.round(bps))}/s` : "";
}

export function formatDuration(secs: number): string {
  if (!isFinite(secs) || secs < 0) return "";
  const s = Math.round(secs);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
  const h = Math.floor(s / 3600);
  return `${h}h ${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
}

export function formatDate(epochSecs: number): string {
  const d = new Date(epochSecs * 1000);
  const pad = (x: number) => String(x).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** Parse "512K", "2M", "1.5 MB", "0" into bytes per second. */
export function parseRate(s: string): number | null {
  const m = s.trim().match(/^(\d+(?:\.\d+)?)\s*([kmg]?)b?(?:\/s)?$/i);
  if (!m) return null;
  const mult = { "": 1, k: 1024, m: 1024 ** 2, g: 1024 ** 3 }[m[2].toLowerCase()] ?? 1;
  return Math.round(parseFloat(m[1]) * mult);
}

export function displayName(t: TaskInfo): string {
  if (t.target) return t.target.split(/[\\/]/).pop() || t.target;
  if (t.file_name) return t.file_name;
  try {
    const u = new URL(t.url);
    const last = u.pathname.split("/").filter(Boolean).pop();
    return last ? decodeURIComponent(last) : u.host;
  } catch {
    return t.url;
  }
}

export interface LinkRow extends LinkProgress {
  speed: number | null;
  share: number | null;
}

export interface LiveProgress extends TaskProgress {
  linkRows: LinkRow[];
}

/** Moving-window speed per task from successive progress samples. */
export class SpeedTracker {
  private samples = new Map<number, { t: number; b: number; links?: LinkProgress[] }[]>();
  constructor(private windowMs = 3000) {}

  update(progress: TaskProgress[], now = Date.now()): Map<number, number> {
    const speeds = new Map<number, number>();
    const live = new Set<number>();
    for (const p of progress) {
      live.add(p.id);
      const list = this.samples.get(p.id) ?? [];
      const previous = list.at(-1);
      if (previous && (previous.b > p.downloaded || previous.t > now)) list.length = 0;
      list.push({ t: now, b: p.downloaded, links: p.links });
      while (list.length > 2 && now - list[0].t > this.windowMs) list.shift();
      this.samples.set(p.id, list);
      const first = list[0];
      const last = list[list.length - 1];
      const dt = (last.t - first.t) / 1000;
      speeds.set(p.id, dt > 0 ? Math.max(0, (last.b - first.b) / dt) : 0);
    }
    for (const id of [...this.samples.keys()]) if (!live.has(id)) this.samples.delete(id);
    return speeds;
  }

  /** Keep each rate within one continuous run, even if the interface list changes. */
  linkRows(id: number): LinkRow[] {
    const samples = this.samples.get(id) ?? [];
    const last = samples.at(-1);
    if (!last?.links?.length) return [];
    const total = last.links.reduce((sum, link) => sum + link.bytes, 0);
    return last.links.map(link => {
      let start = last.t;
      let bytes = link.bytes;
      for (let i = samples.length - 2; i >= 0; i--) {
        const previous = samples[i].links?.find(item => item.name === link.name);
        if (!previous || previous.bytes > bytes) break;
        start = samples[i].t;
        bytes = previous.bytes;
      }
      return {
        ...link,
        speed: last.t > start ? (link.bytes - bytes) * 1000 / (last.t - start) : null,
        share: total > 0 ? 100 * link.bytes / total : null,
      };
    });
  }
}

export type SortKey = "position" | "name" | "size" | "progress" | "speed" | "eta" | "status" | "added";

export interface Row {
  task: TaskInfo;
  name: string;
  downloaded: number;
  total: number | null;
  speed: number;
  eta: number;
}

/** Only filtered rows can be acted on. Virtual scrolling does not change this list. */
export function visibleSelection(rows: Pick<Row, "task">[], selected: Set<number>): Set<number> {
  if (!selected.size) return selected;
  const ids = new Set<number>();
  for (const { task } of rows) if (selected.has(task.id)) ids.add(task.id);
  return ids.size === selected.size ? selected : ids;
}

/** Shift-click anchors are task IDs, since row indices change under sorting and filtering. */
export function rangeIds(rows: Pick<Row, "task">[], anchor: number | null, id: number): number[] {
  const from = rows.findIndex((r) => r.task.id === anchor);
  const to = rows.findIndex((r) => r.task.id === id);
  if (to < 0) return [];
  if (from < 0) return [id];
  return rows.slice(Math.min(from, to), Math.max(from, to) + 1).map((r) => r.task.id);
}

const statusOrder: Record<string, number> = {
  downloading: 0,
  queued: 1,
  needs_refresh: 2,
  failed: 3,
  paused: 4,
  completed: 5,
};

export function sortRows(rows: Row[], key: SortKey, asc: boolean): Row[] {
  const pct = (r: Row) => (r.total ? r.downloaded / r.total : r.task.status === "completed" ? 1 : 0);
  const val = (r: Row): number | string => {
    switch (key) {
      case "position":
        return r.task.position;
      case "name":
        return r.name.toLowerCase();
      case "size":
        return r.total ?? -1;
      case "progress":
        return pct(r);
      case "speed":
        return r.speed;
      case "eta":
        return isFinite(r.eta) ? r.eta : Number.MAX_SAFE_INTEGER;
      case "status":
        return statusOrder[r.task.status] ?? 9;
      case "added":
        return r.task.created_at;
    }
  };
  const sorted = [...rows].sort((a, b) => {
    const x = val(a);
    const y = val(b);
    const c = x < y ? -1 : x > y ? 1 : a.task.id - b.task.id;
    return asc ? c : -c;
  });
  return sorted;
}

/** Sidebar view filter. */
export type View =
  | { kind: "all" }
  | { kind: "downloading" }
  | { kind: "attention" }
  | { kind: "unfinished" }
  | { kind: "finished" }
  | { kind: "category"; id: string }
  | { kind: "queue"; id: number };

export function matchesView(t: TaskInfo, v: View): boolean {
  switch (v.kind) {
    case "all":
      return true;
    case "downloading":
      return t.status === "downloading";
    case "attention":
      return t.status === "needs_refresh" || (t.status === "failed" && t.retry_at == null);
    case "unfinished":
      return t.status !== "completed";
    case "finished":
      return t.status === "completed";
    case "category":
      return t.category === v.id;
    case "queue":
      return t.queue === v.id;
  }
}

/** Toolbar search: every word must appear in the file name or the address. */
export function matchesSearch(name: string, url: string, query: string): boolean {
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return true;
  const hay = `${name}\n${url}`.toLowerCase();
  return words.every((w) => hay.includes(w));
}

/** Counts shown under the toolbar title. */
export interface Summary {
  total: number;
  active: number;
  /** Combined speed of the active downloads, bytes per second. */
  speed: number;
}

export function summarize(tasks: TaskInfo[], speeds: Map<number, number>): Summary {
  let active = 0;
  let speed = 0;
  for (const t of tasks) {
    if (t.status !== "downloading") continue;
    active++;
    speed += speeds.get(t.id) ?? 0;
  }
  return { total: tasks.length, active, speed };
}

/** Which empty-list message to show, if any. */
export type EmptyKind = "none" | "noTasks" | "emptyView" | "noResults";

export function emptyKind(totalTasks: number, rowsShown: number, query: string): EmptyKind {
  if (rowsShown > 0) return "none";
  if (totalTasks === 0) return "noTasks";
  return query.trim() ? "noResults" : "emptyView";
}

/** Percentage label for the progress column. */
export function percentLabel(downloaded: number, total: number | null, completed: boolean): string {
  if (completed) return "100%";
  if (!total) return "";
  const pct = Math.min(100, (downloaded / total) * 100);
  return pct >= 100 ? "100%" : `${pct.toFixed(1)}%`;
}

/** Extract downloadable links from dropped/pasted text. */
export function extractUrls(text: string): string[] {
  const out: string[] = [];
  for (const line of text.split(/[\r\n\s]+/)) {
    const s = line.trim();
    if (!s || s.startsWith("#")) continue;
    try {
      const u = new URL(s);
      if (u.protocol === "http:" || u.protocol === "https:") out.push(u.toString());
    } catch {
      /* not a URL */
    }
  }
  return [...new Set(out)];
}

/** "1080p · 4.5 Mbps" / "English · en". */
export function streamLabel(o: {
  height: number | null;
  bandwidth: number;
  name: string | null;
  language: string | null;
}): string {
  const parts: string[] = [];
  if (o.height) parts.push(`${o.height}p`);
  if (o.name) parts.push(o.name);
  else if (o.language) parts.push(o.language);
  if (o.bandwidth > 0) parts.push(`${(o.bandwidth / 1e6).toFixed(1)} Mbps`);
  return parts.join(" · ") || "—";
}

/** File name for a video: page title or URL stem, with .mp4. */
export function videoFileName(title: string | null | undefined, url: string): string {
  const clean = (s: string) =>
    s.replace(/[/\\:*?"<>|\u0000-\u001f]/g, " ").replace(/\s+/g, " ").trim().slice(0, 150);
  let base = title ? clean(title) : "";
  if (!base) {
    try {
      const last = decodeURIComponent(new URL(url).pathname.split("/").pop() || "");
      base = clean(last.replace(/\.[^.]*$/, ""));
    } catch {
      base = "";
    }
  }
  if (!base || base === "index" || base === "master" || base === "playlist" || base === "manifest") {
    base = base ? `video-${base}` : "video";
  }
  return `${base}.mp4`;
}

export interface Inspection {
  url: string;
  probe?: ProbeResult;
  media?: MediaProbe;
  mediaError?: boolean;
}

export interface TaskEdits {
  name?: string;
  category?: string;
  dir?: string;
}

/** Suggestions belong to one address. Only explicit edits survive a URL change. */
export function taskFields(
  url: string | null,
  capture: Capture | undefined,
  result: Inspection | null,
  edits: TaskEdits,
) {
  const source = capture?.url === url ? capture : undefined;
  const current = result?.url === url ? result : null;
  const probe = current?.probe;
  const media = current?.media;
  const suggested = source?.file_name || probe?.filename || "";
  const videoName = media && url && !suggested.endsWith(".mp4")
    ? videoFileName(source?.title ?? media.title, url)
    : suggested;
  return {
    probe,
    media,
    mediaError: current?.mediaError,
    name: edits.name ?? videoName,
    category: edits.category ?? (media ? "video" : probe?.category ?? ""),
    dir: edits.dir ?? media?.suggested_dir ?? probe?.suggested_dir ?? "",
  };
}

/** A manually entered login is valid for a single, unambiguous origin. */
export function loginOrigin(urls: string[]): string | null {
  let origin: string | null = null;
  try {
    for (const value of urls) {
      const url = new URL(value);
      if (!["https:", "http:", "ftp:"].includes(url.protocol) || url.origin === "null") return null;
      if (origin && url.origin !== origin) return null;
      origin = url.origin;
    }
  } catch {
    return null;
  }
  return origin;
}

/** Does the URL contain a batch range like `[001-120]` or `[a-z]`? */
export function isBatchTemplate(url: string): boolean {
  return /\[(\d+-\d+|[a-zA-Z]-[a-zA-Z])(:\d+)?\]/.test(url);
}

/** Lower-case extensions from "zip, .PDF  mp4" (comma/space separated). */
export function parseExtensions(s: string): string[] {
  return Array.from(
    new Set(
      s
        .split(/[\s,;]+/)
        .map((e) => e.trim().replace(/^\./, "").toLowerCase())
        .filter(Boolean),
    ),
  );
}

/** "HH:MM" validation for schedule times ("" = not set). */
export function validTime(s: string): boolean {
  if (s === "") return true;
  const m = s.match(/^(\d{1,2}):(\d{2})$/);
  return !!m && Number(m[1]) < 24 && Number(m[2]) < 60;
}

/** Recognisable checksum: md5/sha256 hex with optional "algo:" prefix. */
export function validChecksum(s: string): boolean {
  const v = s.trim();
  if (v === "") return true;
  const m = v.match(/^(?:(md5|sha-?256):)?([0-9a-f]+)$/i);
  if (!m) return false;
  const algo = m[1]?.toLowerCase().replace("-", "");
  const len = m[2].length;
  return algo === "md5" ? len === 32 : algo === "sha256" ? len === 64 : len === 32 || len === 64;
}

export function sourceHost(url: string): string {
  try {
    return new URL(url).host || "—";
  } catch {
    return "—";
  }
}

/** Resolve a visible drop position to a stable neighbour before sending it to the engine. */
export function queueAnchor(rows: Pick<Row, "task">[], from: number, to: number) {
  if (!rows[from] || !rows[to] || from === to) return undefined;
  return rows[from < to ? to + 1 : to]?.task.id ?? null;
}

export const canPause = (t: TaskInfo) =>
  t.status === "downloading" || t.status === "queued" || (t.status === "failed" && t.retry_at != null);
export const canResume = (t: TaskInfo) => t.status === "paused" || t.status === "failed";

export function recoveryHint(task: TaskInfo) {
  if (task.status === "needs_refresh") return "refreshHint";
  if (task.status !== "failed") return null;
  if (task.retry_at != null) return "autoRetry";
  const reason = task.error ?? "";
  if (reason.includes("credential_store_unavailable")) return "unlockStore";
  if (/checksum|hash mismatch|remote (file |resource )?changed/i.test(reason)) return "checkFailed";
  if (/space left|disk full|os error 112\b/i.test(reason)) return "checkDisk";
  if (/permission|access is denied|read.only/i.test(reason)) return "checkPermission";
  if (/already exists|target.*(taken|changed)|partial.*changed/i.test(reason)) return "checkTarget";
  return "checkNetwork";
}
