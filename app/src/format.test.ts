import { describe, expect, it } from "vitest";
import {
  displayName, sourceHost, queueAnchor, canPause, canResume, recoveryHint,
  SpeedTracker,
  extractUrls,
  formatBytes,
  formatDuration,
  loginOrigin,
  matchesView,
  parseRate,
  rangeIds,
  sortRows,
  taskFields,
  visibleSelection,
  type Row,
} from "./format";
import { emptyKind, matchesSearch, percentLabel, summarize } from "./format";
import { isBatchTemplate, parseExtensions, streamLabel, validChecksum, validTime, videoFileName } from "./format";
import type { Capture, MediaProbe, ProbeResult, TaskInfo } from "./api";

const task = (over: Partial<TaskInfo>): TaskInfo => ({
  id: 1,
  url: "http://x/a.zip",
  dir: "/tmp",
  file_name: null,
  target: null,
  queue: 1,
  position: 1,
  status: "queued",
  connections: 8,
  rate_limit: 0,
  size: null,
  downloaded: 0,
  resumable: null,
  error: null,
  created_at: 0,
  completed_at: null,
  category: "compressed",
  media: null,
  ...over,
});

describe("format", () => {
  it("binds login to a single scheme, host and port", () => {
    const a = "https://files.example.test/a";
    expect(loginOrigin([a, "https://FILES.example.test:443/b"])).toBe("https://files.example.test");
    for (const other of ["http://files.example.test/b", "https://files.example.test:444/b",
      "https://files.example.test.evil.test/", "ftp://files.example.test/", "file:///tmp", "broken"]) {
      expect(loginOrigin([a, other])).toBeNull();
    }
    expect(loginOrigin([])).toBeNull();
    expect(loginOrigin(["ftp://example.test/file"])).toBe("ftp://example.test");
  });
  it("bytes", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(200 * 1024 * 1024)).toBe("200 MB");
    expect(formatBytes(null)).toBe("—");
  });
  it("duration", () => {
    expect(formatDuration(5)).toBe("5s");
    expect(formatDuration(65)).toBe("1m 05s");
    expect(formatDuration(3725)).toBe("1h 02m");
    expect(formatDuration(Infinity)).toBe("");
  });
  it("rate parsing", () => {
    expect(parseRate("512K")).toBe(512 * 1024);
    expect(parseRate("1.5 MB/s")).toBe(Math.round(1.5 * 1024 * 1024));
    expect(parseRate("0")).toBe(0);
    expect(parseRate("fast")).toBeNull();
  });
});

describe("SpeedTracker", () => {
  it("computes moving average and forgets finished tasks", () => {
    const s = new SpeedTracker(3000);
    const p = (b: number) => [{ id: 1, total: 100, downloaded: b, segments: [], active_connections: 1, parts_done: 0, parts_total: 0 }];
    s.update(p(0), 0);
    expect(s.update(p(1000), 1000).get(1)).toBe(1000);
    expect(s.update(p(3000), 2000).get(1)).toBe(1500);
    expect(s.update([], 3000).size).toBe(0);
  });
});

describe("sorting and views", () => {
  const rows: Row[] = [
    { task: task({ id: 1, status: "completed", created_at: 3 }), name: "b", downloaded: 10, total: 10, speed: 0, eta: Infinity },
    { task: task({ id: 2, status: "downloading", created_at: 1 }), name: "A", downloaded: 5, total: 20, speed: 9, eta: 2 },
    { task: task({ id: 3, status: "paused", created_at: 2 }), name: "c", downloaded: 0, total: null, speed: 0, eta: Infinity },
  ];
  it("sorts by columns", () => {
    expect(sortRows(rows, "name", true).map((r) => r.task.id)).toEqual([2, 1, 3]);
    expect(sortRows(rows, "added", false).map((r) => r.task.id)).toEqual([1, 3, 2]);
    expect(sortRows(rows, "progress", false).map((r) => r.task.id)).toEqual([1, 2, 3]);
    expect(sortRows(rows, "status", true).map((r) => r.task.id)).toEqual([2, 3, 1]);
  });
  it("filters views", () => {
    const t = task({ status: "completed", category: "video", queue: 2 });
    expect(matchesView(t, { kind: "finished" })).toBe(true);
    expect(matchesView(t, { kind: "unfinished" })).toBe(false);
    expect(matchesView(t, { kind: "category", id: "video" })).toBe(true);
    expect(matchesView(t, { kind: "queue", id: 1 })).toBe(false);
  });
});

describe("extractUrls", () => {
  it("finds http(s) links in dropped text", () => {
    expect(
      extractUrls("# comment\nhttps://a.com/x.zip\nftp://no\nhttp://b.com/y  https://a.com/x.zip"),
    ).toEqual(["https://a.com/x.zip", "http://b.com/y"]);
  });
});

describe("video helpers", () => {
  it("labels streams", () => {
    expect(streamLabel({ height: 1080, bandwidth: 4_500_000, name: null, language: null })).toBe("1080p · 4.5 Mbps");
    expect(streamLabel({ height: null, bandwidth: 0, name: "English", language: "en" })).toBe("English");
    expect(streamLabel({ height: null, bandwidth: 0, name: null, language: null })).toBe("—");
  });
  it("names video files", () => {
    expect(videoFileName("My Trip: Day 1 / part 2", "https://h/x/master.m3u8")).toBe("My Trip Day 1 part 2.mp4");
    expect(videoFileName(null, "https://h/x/lecture-03.m3u8?t=1")).toBe("lecture-03.mp4");
    expect(videoFileName("", "https://h/x/master.m3u8")).toBe("video-master.mp4");
    expect(videoFileName(null, "not a url")).toBe("video.mp4");
  });
});

describe("phase 6 helpers", () => {
  it("detects batch templates", () => {
    expect(isBatchTemplate("https://x/img[001-120].jpg")).toBe(true);
    expect(isBatchTemplate("https://x/[a-z]/[0-100:5]")).toBe(true);
    expect(isBatchTemplate("http://[::1]:8080/x")).toBe(false);
    expect(isBatchTemplate("https://x/a.zip")).toBe(false);
  });
  it("parses extensions", () => {
    expect(parseExtensions("zip, .PDF  mp4,zip")).toEqual(["zip", "pdf", "mp4"]);
    expect(parseExtensions("  ")).toEqual([]);
  });
  it("validates times and checksums", () => {
    expect(validTime("02:30")).toBe(true);
    expect(validTime("")).toBe(true);
    expect(validTime("24:00")).toBe(false);
    expect(validTime("7")).toBe(false);
    expect(validChecksum("d41d8cd98f00b204e9800998ecf8427e")).toBe(true);
    expect(validChecksum(`SHA-256:${"a".repeat(64)}`)).toBe(true);
    expect(validChecksum(`md5:${"a".repeat(64)}`)).toBe(false);
    expect(validChecksum("xyz")).toBe(false);
    expect(validChecksum("")).toBe(true);
  });
});

describe("toolbar and list helpers", () => {
  it("searches name and address, all words must match", () => {
    expect(matchesSearch("Big_Buck_Bunny.mp4", "https://cdn.example.com/v/1", "")).toBe(true);
    expect(matchesSearch("Big_Buck_Bunny.mp4", "https://cdn.example.com/v/1", "bunny")).toBe(true);
    expect(matchesSearch("Big_Buck_Bunny.mp4", "https://cdn.example.com/v/1", "  EXAMPLE  bunny ")).toBe(true);
    expect(matchesSearch("Big_Buck_Bunny.mp4", "https://cdn.example.com/v/1", "bunny zip")).toBe(false);
  });
  it("summarizes active downloads", () => {
    const tasks = [
      task({ id: 1, status: "downloading" }),
      task({ id: 2, status: "downloading" }),
      task({ id: 3, status: "paused" }),
    ];
    const speeds = new Map([
      [1, 100],
      [3, 50],
    ]);
    expect(summarize(tasks, speeds)).toEqual({ total: 3, active: 2, speed: 100 });
    expect(summarize([], speeds)).toEqual({ total: 0, active: 0, speed: 0 });
  });
  it("picks the empty-list message", () => {
    expect(emptyKind(0, 0, "")).toBe("noTasks");
    expect(emptyKind(0, 0, "x")).toBe("noTasks");
    expect(emptyKind(5, 0, "")).toBe("emptyView");
    expect(emptyKind(5, 0, " zip ")).toBe("noResults");
    expect(emptyKind(5, 2, "zip")).toBe("none");
  });
  it("labels progress", () => {
    expect(percentLabel(386, 1000, false)).toBe("38.6%");
    expect(percentLabel(1000, 1000, false)).toBe("100%");
    expect(percentLabel(5, null, true)).toBe("100%");
    expect(percentLabel(5, null, false)).toBe("");
  });
});

describe("task selection after filtering or sorting", () => {
  const rows = [3, 5, 2, 1].map((id) => ({ task: task({ id }) }));

  it("only keeps IDs shown in the current view, even for an empty search result", () => {
    const selected = new Set([1, 5, 4]);
    expect(visibleSelection(rows, selected)).toEqual(new Set([1, 5]));
    expect(visibleSelection([], selected)).toEqual(new Set());
    expect(visibleSelection(rows.slice(0, 1), selected)).toEqual(new Set());
  });

  it("uses the current positions of the anchor and clicked ID", () => {
    expect(rangeIds(rows, 5, 1)).toEqual([5, 2, 1]);
    expect(rangeIds([...rows].reverse(), 5, 1)).toEqual([1, 2, 5]);
  });

  it("starts a new range at the click when the previous anchor disappeared", () => {
    expect(rangeIds(rows.slice(0, 1), 1, 3)).toEqual([3]);
    expect(rangeIds(rows, null, 2)).toEqual([2]);
  });
});

describe("new download suggestions", () => {
  const old = "https://example.test/first.zip";
  const url = "https://example.test/second.pdf";
  const capture = { url: old, file_name: "first.zip", title: "First" } as Capture;
  const probe = { filename: "second.pdf", category: "documents", suggested_dir: "/docs" } as ProbeResult;
  const media = { title: "Film", suggested_dir: "/videos" } as MediaProbe;

  it("discards suggestions and media results that belong to another URL", () => {
    expect(taskFields(url, capture, { url: old, media }, {})).toMatchObject({
      name: "", category: "", dir: "", media: undefined,
    });
    expect(taskFields(url, capture, { url, probe }, {})).toMatchObject({
      name: "second.pdf", category: "documents", dir: "/docs",
    });
  });

  it("uses the matching capture or media suggestions and keeps deliberate overrides", () => {
    expect(taskFields(old, capture, null, {}).name).toBe("first.zip");
    expect(taskFields(url, capture, { url, media }, {}).name).toBe("Film.mp4");
    const edits = { name: "notes.pdf", dir: "/manual", category: "own" };
    expect(taskFields(url, capture, { url, probe }, edits)).toMatchObject(edits);
    expect(taskFields(url, capture, { url, media }, edits)).toMatchObject(edits);
  });
});

describe("workspace", () => {
  it("uses the queue's saved position, with stable IDs for either direction", () => {
    const rows = [90, 12, 31, 4].map((id, i) => ({ task: task({ id, position: 4 - i }) }) as Row);
    const ordered = sortRows(rows, "position", true);
    expect(ordered.map(r => r.task.id)).toEqual([4, 31, 12, 90]);
    expect(queueAnchor(ordered, 0, 1)).toBe(12);
    expect(queueAnchor(ordered, 2, 0)).toBe(4);
    expect(queueAnchor(ordered, 1, 3)).toBeNull();
    expect(queueAnchor(ordered, 1, 1)).toBeUndefined();
    expect(queueAnchor(ordered, -1, 1)).toBeUndefined();
  });
  it("separates active, retrying and actionable downloads", () => {
    const waiting = task({ status: "failed", retry_at: 90210 });
    expect(canPause(waiting)).toBe(true);
    expect(canResume(waiting)).toBe(true);
    expect(matchesView(waiting, { kind: "attention" })).toBe(false);
    expect(matchesView(task({ status: "failed" }), { kind: "attention" })).toBe(true);
    const expired = task({ status: "needs_refresh" });
    expect(matchesView(expired, { kind: "attention" })).toBe(true);
    expect(canResume(expired)).toBe(false);
    expect(matchesView(task({}), { kind: "downloading" })).toBe(false);
    expect(matchesView(task({ status: "downloading" }), { kind: "downloading" })).toBe(true);
  });
  it("displays portable file names and never includes credentials in source labels", () => {
    expect(displayName(task({ target: "C:\\Users\\a\\video.mp4" }))).toBe("video.mp4");
    expect(sourceHost("https://user:pass@files.test:443/a?secret=1#data")).toBe("files.test");
    expect(sourceHost("secret")).toBe("—");
  });
  it("recommends specific recovery steps", () => {
    expect(recoveryHint(task({ status: "failed", error: "checksum mismatch" }))).toBe("checkFailed");
    expect(recoveryHint(task({ status: "failed", error: "No space left on device" }))).toBe("checkDisk");
    expect(recoveryHint(task({ status: "failed", error: "credential_store_unavailable" }))).toBe("unlockStore");
    expect(recoveryHint(task({ status: "needs_refresh" }))).toBe("refreshHint");
  });
});
