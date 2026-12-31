// Typed wrappers around the Tauri commands in src-tauri/src/commands.rs.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type TaskStatus =
  | "queued"
  | "downloading"
  | "paused"
  | "completed"
  | "failed"
  | "needs_refresh";

export interface TaskInfo {
  id: number;
  url: string;
  dir: string;
  file_name: string | null;
  target: string | null;
  queue: number;
  position: number;
  status: TaskStatus;
  connections: number;
  retry_at?: number | null;
  rate_limit: number;
  size: number | null;
  downloaded: number;
  resumable: boolean | null;
  error: string | null;
  created_at: number;
  completed_at: number | null;
  category: string;
  media: MediaSpec | null;
  auth_user?: string | null;
  checksum?: string | null;
  overwrite?: boolean;
}

export type MediaKind = "hls" | "dash" | "ytdlp";

export interface MediaSpec {
  kind: MediaKind;
  video?: string | null;
  audio?: string | null;
}

export interface StreamOption {
  id: string;
  bandwidth: number;
  width: number | null;
  height: number | null;
  codecs: string | null;
  language: string | null;
  name: string | null;
}

export interface MediaProbe {
  kind: MediaKind;
  video: StreamOption[];
  audio: StreamOption[];
  duration: number | null;
  title?: string | null;
  suggested_dir: string;
}

export interface ToolStatus {
  path: string | null;
  version: string | null;
}

export interface SegmentState {
  start: number;
  pos: number;
  end: number;
}

export interface NetworkLink {
  name: string;
  address: string;
}

export interface LinkProgress {
  name: string;
  /** Bytes written on this interface since the current run started. */
  bytes: number;
  active: number;
  failures: number;
  cooling: boolean;
}

export interface TaskProgress {
  links?: LinkProgress[];
  id: number;
  total: number | null;
  downloaded: number;
  segments: SegmentState[];
  active_connections: number;
  parts_done: number;
  parts_total: number;
}

export interface RefreshPreview {
  usable: boolean;
  resumable_bytes: number;
  reason: string | null;
  server_size: number | null;
}

export interface QueueInfo {
  id: number;
  name: string;
  max_concurrent: number;
}

export interface Category {
  id: string;
  name: string;
  extensions: string[];
  dir: string | null;
}

export interface CaptureRules {
  enabled: boolean;
  extensions: string[];
  min_size: number;
  blocked_domains: string[];
  allowed_domains: string[];
  show_dialog: boolean;
}

export interface Settings {
  download_dir: string;
  connections: number;
  max_connections_per_host: number;
  global_rate_limit: number;
  max_concurrent_downloads: number;
  max_retries: number;
  categories: Category[];
  capture: CaptureRules;
  appearance: "system" | "light" | "dark";
  language: string;
  notify_on_complete: boolean;
  notify_on_error: boolean;
  clipboard_monitor: boolean;
  ffmpeg_path: string;
  use_ytdlp: boolean;
  ytdlp_path: string;
  multipath: boolean;
  proxy: ProxySettings;
  proxy_password_saved?: boolean;
  schedules: Schedule[];
  on_conflict: ConflictPolicy;
  check_updates: boolean;
}

export interface UpdateInfo {
  version: string;
  current_version: string;
  notes: string | null;
}

export type ProxyMode = "system" | "none" | "manual";

export interface ProxySettings {
  mode: ProxyMode;
  url: string;
  username: string;
  password: string;
}

export type AfterDone = "nothing" | "sleep" | "shutdown" | "quit";

export interface Schedule {
  enabled: boolean;
  queue: number;
  /** "HH:MM" or "" */
  start: string;
  stop: string;
  /** 0 = Monday … 6 = Sunday; empty = every day */
  days: number[];
  when_done: AfterDone;
}

export type ConflictPolicy = "rename" | "overwrite" | "ask";

export interface Login {
  origin: string;
  user: string;
  password: string;
}

export interface GrabRules {
  extensions: string[];
  depth: number;
  same_host: boolean;
  same_host_files: boolean;
  max_pages: number;
  headers: [string, string][];
}

export interface GrabbedFile {
  url: string;
  page: string;
  text: string | null;
}

export interface GrabResult {
  files: GrabbedFile[];
  pages_visited: number;
}

export interface PowerCountdown {
  action: AfterDone;
  seconds: number;
}

export interface ProbeResult {
  final_url: string;
  size: number | null;
  accepts_ranges: boolean;
  etag: string | null;
  last_modified: string | null;
  filename: string;
  resumable: boolean;
  category: string;
  suggested_dir: string;
}

export interface AddTask {
  url: string;
  dir?: string | null;
  file_name?: string | null;
  category?: string | null;
  connections?: number | null;
  queue?: number | null;
  start?: boolean;
  headers?: [string, string][];
  media?: MediaSpec | null;
  login?: Login | null;
  checksum?: string | null;
  overwrite?: boolean;
  keep_existing?: boolean;
}

/** A download captured from the browser, waiting for the dialog. */
export interface Capture {
  request_id?: string | null;
  expires_at?: number | null;
  url: string;
  file_name: string | null;
  file_size: number | null;
  headers: [string, string][];
  page_url: string | null;
  media: MediaKind | null;
  mime: string | null;
  title: string | null;
}

export interface BrowserStatus {
  browser: string;
  manifest: string;
  status: "ok" | "installed" | "missing_browser" | "needs_repair" | "failed";
  detail: string | null;
}

export type TaskEvent =
  | { type: "added"; id: number }
  | { type: "status"; id: number; status: TaskStatus; error: string | null }
  | { type: "removed"; id: number };

export const api = {
  getTasks: () => invoke<TaskInfo[]>("get_tasks"),
  getProgress: () => invoke<TaskProgress[]>("get_progress"),
  probeUrl: (url: string, headers?: [string, string][], login?: Login | null) =>
    invoke<ProbeResult>("probe_url", { url, headers: headers ?? null, login: login ?? null }),
  addTask: (task: AddTask) => invoke<number>("add_task", { task }),
  submitCapture: (requestId: string, task: AddTask) => invoke<number>("submit_capture", { requestId, task }),
  cancelCapture: (requestId: string) => invoke<void>("cancel_capture", { requestId }),
  refreshCapture: (requestId: string, id: number, url: string, headers?: [string, string][]) =>
    invoke<void>("refresh_capture", { requestId, id, url, headers: headers ?? null }),
  pauseTask: (id: number) => invoke<void>("pause_task", { id }),
  resumeTask: (id: number) => invoke<void>("resume_task", { id }),
  removeTask: (id: number, deleteFile: boolean) =>
    invoke<void>("remove_task", { id, deleteFile }),
  previewRefresh: (id: number, url: string, headers?: [string, string][]) =>
    invoke<RefreshPreview>("preview_refresh", { id, url, headers: headers ?? null }),
  refreshTaskUrl: (id: number, url: string, headers?: [string, string][]) =>
    invoke<void>("refresh_task_url", { id, url, headers: headers ?? null }),
  restartTask: (id: number) => invoke<void>("restart_task", { id }),
  setTaskRateLimit: (id: number, bps: number) => invoke<void>("set_task_rate_limit", { id, bps }),
  setTaskCategory: (id: number, category: string) =>
    invoke<void>("set_task_category", { id, category }),
  moveBefore: (id: number, queue: number, before: number | null) =>
    invoke<void>("move_task_before", { id, queue, before }),
  startQueue: (id: number) => invoke<number>("start_queue", { id }),
  stopQueue: (id: number) => invoke<number>("stop_queue", { id }),
  pauseAll: () => invoke<void>("pause_all"),
  resumeAll: () => invoke<void>("resume_all"),
  getQueues: () => invoke<QueueInfo[]>("get_queues"),
  createQueue: (name: string, maxConcurrent: number) =>
    invoke<number>("create_queue", { name, maxConcurrent }),
  renameQueue: (id: number, name: string) => invoke<void>("rename_queue", { id, name }),
  deleteEmptyQueue: (id: number) => invoke<void>("delete_empty_queue", { id }),
  setQueueLimit: (id: number, maxConcurrent: number) =>
    invoke<void>("set_queue_limit", { id, maxConcurrent }),
  networkLinks: () => invoke<NetworkLink[]>("network_links"),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings, clearProxyPassword = false) =>
    invoke<Settings>("save_settings", { settings, clearProxyPassword }),
  defaultCategories: () => invoke<Category[]>("default_categories"),
  findDuplicates: (url: string) => invoke<TaskInfo[]>("find_duplicates", { url }),
  openFile: (id: number) => invoke<void>("open_file", { id }),
  revealFile: (id: number) => invoke<void>("reveal_file", { id }),
  inspectMedia: (url: string, mime?: string | null, headers?: [string, string][]) =>
    invoke<MediaProbe | null>("inspect_media", { url, mime: mime ?? null, headers: headers ?? null }),
  ffmpegStatus: () => invoke<ToolStatus>("ffmpeg_status"),
  takeCaptures: () => invoke<Capture[]>("take_captures"),
  browserStatus: () => invoke<BrowserStatus[]>("browser_integration_status"),
  repairBrowsers: () => invoke<BrowserStatus[]>("repair_browser_integration"),
  expandBatch: (template: string) => invoke<string[]>("expand_batch", { template }),
  addBatch: (urls: string[], task: AddTask) => invoke<number[]>("add_batch", { urls, task }),
  grabSite: (url: string, rules: GrabRules) => invoke<GrabResult>("grab_site", { url, rules }),
  fileExists: (dir: string, name: string) => invoke<boolean>("file_exists", { dir, name }),
  checkUpdate: () => invoke<UpdateInfo | null>("check_update"),
  installUpdate: () => invoke<void>("install_update"),
  onUpdateAvailable: (cb: (u: UpdateInfo) => void): Promise<UnlistenFn> =>
    listen<UpdateInfo>("update-available", (e) => cb(e.payload)),
  cancelPowerAction: () => invoke<boolean>("cancel_power_action"),
  onPowerCountdown: (cb: (c: PowerCountdown | null) => void): Promise<UnlistenFn[]> =>
    Promise.all([
      listen<PowerCountdown>("power-countdown", (e) => cb(e.payload)),
      listen("power-countdown-end", () => cb(null)),
    ]),
  onCapture: (cb: () => void): Promise<UnlistenFn> => listen("capture", () => cb()),
  onCaptureEnded: (cb: (requestId: string) => void): Promise<UnlistenFn> =>
    listen<string>("capture-ended", e => cb(e.payload)),
  onTaskEvent: (cb: (e: TaskEvent) => void): Promise<UnlistenFn> =>
    listen<TaskEvent>("task-event", (e) => cb(e.payload)),
};
