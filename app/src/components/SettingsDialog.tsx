import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type AfterDone, type BrowserStatus, type QueueInfo, type Schedule, type Settings, type ToolStatus } from "../api";
import { formatBytes, parseExtensions, parseRate, validTime } from "../format";
import { categoryLabel, isMac, useT, type Key } from "../i18n";
import { NetworkSettings } from "./Network";
import Modal from "./Modal";

type Tab =
  | "general"
  | "speedTab"
  | "networkTab"
  | "categoriesTab"
  | "captureTab"
  | "videoTab"
  | "scheduleTab"
  | "appearanceTab";

const TABS: Tab[] = [
  "general",
  "speedTab",
  "networkTab",
  "categoriesTab",
  "captureTab",
  "videoTab",
  "scheduleTab",
  "appearanceTab",
];

export default function SettingsDialog({
  settings,
  queues = [],
  onClose,
  onSaved,
}: {
  settings: Settings;
  queues?: QueueInfo[];
  onClose(): void;
  onSaved(s: Settings): void;
}) {
  const t = useT();
  const [s, setS] = useState<Settings>(() => ({
    ...structuredClone(settings),
    multipath: settings.proxy.mode === "none" && settings.multipath === true,
  }));
  const [clearPassword, setClearPassword] = useState(false);
  const sameProxy = s.proxy.url.trim() === settings.proxy.url && s.proxy.username === settings.proxy.username;
  const [tab, setTab] = useState<Tab>("general");
  const [rate, setRate] = useState(s.global_rate_limit ? formatBytes(s.global_rate_limit) : "0");
  const [error, setError] = useState<string | null>(null);
  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => setS({ ...s, [k]: v });
  // Keep separators while typing, including a trailing space or newline.
  const [extensions, setExtensions] = useState(s.capture.extensions.join(" "));
  const [blocked, setBlocked] = useState(s.capture.blocked_domains.join("\n"));
  const [allowed, setAllowed] = useState(s.capture.allowed_domains.join("\n"));
  const [categoryEdits, setCategoryEdits] = useState<Record<string, string>>({});
  const unlines = (v: string) => v.split("\n").map((x) => x.trim()).filter(Boolean);

  const save = () => {
    const bps = parseRate(rate);
    if (bps == null) {
      setError(t("globalLimit"));
      return;
    }
    if (s.schedules.some((x) => !validTime(x.start) || !validTime(x.stop))) {
      setTab("scheduleTab");
      setError(t("badTime"));
      return;
    }
    api
      .saveSettings({
        ...s,
        global_rate_limit: bps,
        capture: {
          ...s.capture,
          extensions: parseExtensions(extensions),
          blocked_domains: unlines(blocked),
          allowed_domains: unlines(allowed),
        },
        categories: s.categories.map(c => categoryEdits[c.id] == null ? c :
          { ...c, extensions: parseExtensions(categoryEdits[c.id]) }),
      }, clearPassword)
      .then(onSaved)
      .catch((e) => setError(String(e).includes("credential_store_unavailable") ? t("unlockStore") : String(e)));
  };

  const num = (k: "connections" | "max_concurrent_downloads" | "max_connections_per_host" | "max_retries", max: number) => (
    <input
      type="number"
      min={k === "max_retries" ? 0 : 1}
      max={max}
      value={s[k]}
      onChange={(e) => set(k, Math.max(0, Math.min(max, Number(e.target.value) || 0)))}
    />
  );

  return (
    <Modal
      title={t("settings")}
      onClose={onClose}
      wide
      footer={
        <>
          {error && <span className="error grow">{error}</span>}
          <button onClick={onClose}>{t("cancel")}</button>
          <button className="primary" onClick={save}>
            {t("save")}
          </button>
        </>
      }
    >
      <div className="tabs">
        {TABS.map((x) => (
          <button key={x} className={tab === x ? "active" : ""} onClick={() => setTab(x)}>
            {t(x as Key)}
          </button>
        ))}
      </div>
      {tab === "general" && (
        <div className="form">
          <div className="row">
            <label className="grow">
              {t("downloadDir")}
              <input value={s.download_dir} onChange={(e) => set("download_dir", e.target.value)} />
            </label>
            <button
              onClick={async () => {
                const d = await open({ directory: true, defaultPath: s.download_dir });
                if (typeof d === "string") set("download_dir", d);
              }}
            >
              {t("browse")}
            </button>
          </div>
          <label>
            {t("connections")} {num("connections", 32)}
          </label>
          <label>
            {t("maxConcurrent")} {num("max_concurrent_downloads", 32)}
          </label>
          <label>
            {t("perHost")} {num("max_connections_per_host", 64)}
          </label>
          <label>
            {t("retries")} {num("max_retries", 100)}
          </label>
          <label>
            {t("onConflict")}
            <select value={s.on_conflict} onChange={(e) => set("on_conflict", e.target.value as Settings["on_conflict"])}>
              <option value="rename">{t("conflictRename")}</option>
              <option value="overwrite">{t("conflictOverwrite")}</option>
              <option value="ask">{t("conflictAsk")}</option>
            </select>
          </label>
          <Updates checked={s.check_updates} onChange={(v) => set("check_updates", v)} />
          <label className="check">
            <input type="checkbox" checked={s.notify_on_complete} onChange={(e) => set("notify_on_complete", e.target.checked)} />
            {t("notifyDone")}
          </label>
          <label className="check">
            <input type="checkbox" checked={s.notify_on_error} onChange={(e) => set("notify_on_error", e.target.checked)} />
            {t("notifyErr")}
          </label>
        </div>
      )}
      {tab === "speedTab" && (
        <div className="form">
          <label>
            {t("globalLimit")}
            <input value={rate} onChange={(e) => setRate(e.target.value)} />
          </label>
        </div>
      )}
      {tab === "networkTab" && (
        <div className="form">
          <fieldset>
            <legend>{t("proxy")}</legend>
            {(["system", "none", "manual"] as const).map((m) => (
              <label key={m} className="check">
                <input
                  type="radio"
                  name="proxy"
                  checked={s.proxy.mode === m}
                  onChange={() => setS({ ...s, multipath: false, proxy: { ...s.proxy, mode: m } })}
                />
                {t(m === "system" ? "proxySystem" : m === "none" ? "proxyNone" : "proxyManual")}
              </label>
            ))}
            {s.proxy.mode === "manual" && (
              <>
                <label>
                  {t("proxyUrl")}
                  <input
                    value={s.proxy.url}
                    placeholder="socks5h://127.0.0.1:1080"
                    spellCheck={false}
                    onChange={(e) => { setClearPassword(false); set("proxy", { ...s.proxy, url: e.target.value }); }}
                  />
                </label>
                <div className="row">
                  <label className="grow">
                    {t("user")}
                    <input value={s.proxy.username} onChange={(e) => { setClearPassword(false); set("proxy", { ...s.proxy, username: e.target.value }); }} />
                  </label>
                  <label className="grow">
                    {t("password")}
                    <input
                      type="password"
                      autoComplete="new-password"
                      disabled={clearPassword}
                      placeholder={sameProxy && s.proxy_password_saved && !clearPassword ? t("savedPassword") : ""}
                      value={s.proxy.password}
                      onChange={(e) => set("proxy", { ...s.proxy, password: e.target.value })}
                    />
                  </label>
                </div>
                {s.proxy_password_saved && (sameProxy ? (
                  <label>
                    <input type="checkbox" checked={clearPassword} onChange={(e) => {
                      setClearPassword(e.target.checked);
                      if (e.target.checked) set("proxy", { ...s.proxy, password: "" });
                    }} />
                    {t("clearPassword")}
                  </label>
                ) : <p className="warn">{t("changedProxy")}</p>)}
                <p className="muted">{t("proxyHint")}</p>
              </>
            )}
          </fieldset>
          <NetworkSettings mode={s.proxy.mode} enabled={s.multipath} onChange={(v) => set("multipath", v)} />
        </div>
      )}
      {tab === "scheduleTab" && (
        <Schedules schedules={s.schedules} queues={queues} onChange={(v) => set("schedules", v)} />
      )}
      {tab === "categoriesTab" && (
        <div className="form">
          <table className="cats">
            <thead>
              <tr>
                <th>{t("category")}</th>
                <th>{t("extensions")}</th>
                <th>{t("folder")}</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {s.categories.map((c, i) => {
                const upd = (patch: Partial<typeof c>) => {
                  const cats = [...s.categories];
                  cats[i] = { ...c, ...patch };
                  set("categories", cats);
                };
                return (
                  <tr key={i}>
                    <td>
                      <input value={categoryLabel(t, c.id, c.name)} onChange={(e) => upd({ name: e.target.value })} />
                    </td>
                    <td>
                      <input
                        value={categoryEdits[c.id] ?? c.extensions.join(" ")}
                        onChange={(e) => setCategoryEdits({ ...categoryEdits, [c.id]: e.target.value })}
                      />
                    </td>
                    <td>
                      <input
                        value={c.dir ?? ""}
                        placeholder={s.download_dir}
                        onChange={(e) => upd({ dir: e.target.value || null })}
                      />
                    </td>
                    <td>
                      <button onClick={() => set("categories", s.categories.filter((_, j) => j !== i))}>✕</button>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
          <div className="row">
            <button
              onClick={() =>
                set("categories", [
                  ...s.categories,
                  { id: `custom-${Date.now()}`, name: "New", extensions: [], dir: null },
                ])
              }
            >
              {t("addCategory")}
            </button>
            <button onClick={() => api.defaultCategories().then((c) => {
              setCategoryEdits({});
              set("categories", c);
            })}>{t("resetDefaults")}</button>
          </div>
        </div>
      )}
      {tab === "captureTab" && (
        <div className="form">
          <label className="check">
            <input
              type="checkbox"
              checked={s.capture.enabled}
              onChange={(e) => set("capture", { ...s.capture, enabled: e.target.checked })}
            />
            {t("captureEnabled")}
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={s.capture.show_dialog}
              onChange={(e) => set("capture", { ...s.capture, show_dialog: e.target.checked })}
            />
            {t("captureDialog")}
          </label>
          <label>
            {t("extensions")}
            <input
              value={extensions}
              onChange={(e) => setExtensions(e.target.value)}
            />
          </label>
          <label>
            {t("minSize")}
            <input
              type="number"
              min={0}
              value={s.capture.min_size}
              onChange={(e) => set("capture", { ...s.capture, min_size: Math.max(0, Number(e.target.value) || 0) })}
            />
          </label>
          <label>
            {t("blocked")}
            <textarea
              rows={3}
              value={blocked}
              onChange={(e) => setBlocked(e.target.value)}
            />
          </label>
          <label>
            {t("allowed")}
            <textarea
              rows={3}
              value={allowed}
              onChange={(e) => setAllowed(e.target.value)}
            />
          </label>
          <label className="check">
            <input type="checkbox" checked={s.clipboard_monitor} onChange={(e) => set("clipboard_monitor", e.target.checked)} />
            {t("clipboardMonitor")}
          </label>
          <BrowserIntegration />
        </div>
      )}
      {tab === "videoTab" && (
        <div className="form">
          <label>
            {t("ffmpegPath")}
            <input value={s.ffmpeg_path} placeholder={t("auto")} onChange={(e) => set("ffmpeg_path", e.target.value)} />
          </label>
          <FfmpegStatus />
          <label className="check">
            <input type="checkbox" checked={s.use_ytdlp} onChange={(e) => set("use_ytdlp", e.target.checked)} />
            {t("useYtdlp")}
          </label>
          <label>
            {t("ytdlpPath")}
            <input value={s.ytdlp_path} placeholder={t("auto")} onChange={(e) => set("ytdlp_path", e.target.value)} />
          </label>
          <p className="muted">{t("drmNote")}</p>
        </div>
      )}
      {tab === "appearanceTab" && (
        <div className="form">
          <label>
            {t("theme")}
            <select value={s.appearance} onChange={(e) => set("appearance", e.target.value as Settings["appearance"])}>
              <option value="system">{t("themeSystem")}</option>
              <option value="light">{t("themeLight")}</option>
              <option value="dark">{t("themeDark")}</option>
            </select>
          </label>
          <label>
            {t("language")}
            <select value={s.language} onChange={(e) => set("language", e.target.value)}>
              <option value="">{t("langSystem")}</option>
              <option value="zh">中文</option>
              <option value="en">English</option>
            </select>
          </label>
        </div>
      )}
    </Modal>
  );
}

const statusKey: Record<BrowserStatus["status"], Key> = {
  ok: "bsOk",
  installed: "bsInstalled",
  missing_browser: "bsMissing",
  needs_repair: "bsRepair",
  failed: "bsFailed",
};

/** Native-host manifest status per browser, with the "repair" button. */
function BrowserIntegration() {
  const t = useT();
  const [list, setList] = useState<BrowserStatus[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.browserStatus().then(setList).catch((e) => setError(String(e)));
  }, []);
  const repair = () =>
    api
      .repairBrowsers()
      .then((l) => {
        setList(l);
        setError(null);
      })
      .catch((e) => setError(String(e)));
  return (
    <fieldset className="browsers">
      <legend>{t("browserIntegration")}</legend>
      <p className="muted">{t("extensionHint")}</p>
      {list && (
        <table>
          <tbody>
            {list.map((b) => (
              <tr key={b.browser} title={b.detail ?? b.manifest}>
                <td>{b.browser}</td>
                <td className={b.status === "needs_repair" || b.status === "failed" ? "warn" : "muted"}>
                  {t(statusKey[b.status])}
                  {b.detail ? ` (${b.detail})` : ""}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {error && <p className="error">{error}</p>}
      <button onClick={repair}>{t("repair")}</button>
    </fieldset>
  );
}

/** Which ffmpeg will be used (after saving a new path, reopen to refresh). */
function FfmpegStatus() {
  const t = useT();
  const [st, setSt] = useState<ToolStatus | null>(null);
  useEffect(() => {
    api.ffmpegStatus().then(setSt).catch(() => setSt({ path: null, version: null }));
  }, []);
  if (!st) return null;
  return st.path ? (
    <p className="muted">
      {st.version ?? "ffmpeg"} — {st.path}
    </p>
  ) : (
    <p className="warn">{t("ffmpegMissing")}</p>
  );
}

const doneKey: Record<AfterDone, Key> = {
  nothing: "doneNothing",
  sleep: "doneSleep",
  shutdown: "doneShutdown",
  quit: "doneQuit",
};

/** Scheduled queues: start/stop times, weekdays, action when done. */
function Schedules({
  schedules,
  queues,
  onChange,
}: {
  schedules: Schedule[];
  queues: QueueInfo[];
  onChange(v: Schedule[]): void;
}) {
  const t = useT();
  const days = t("weekdays").split(",");
  const upd = (i: number, patch: Partial<Schedule>) =>
    onChange(schedules.map((x, j) => (j === i ? { ...x, ...patch } : x)));
  return (
    <div className="form">
      <h4>{t("schedules")}</h4>
      {schedules.map((sc, i) => (
        <fieldset key={i} className="schedule">
          <div className="row">
            <label className="check">
              <input type="checkbox" checked={sc.enabled} onChange={(e) => upd(i, { enabled: e.target.checked })} />
              {t("enabled")}
            </label>
            <label className="grow">
              {t("queue")}
              <select value={sc.queue} onChange={(e) => upd(i, { queue: Number(e.target.value) })}>
                {queues.map((q) => (
                  <option key={q.id} value={q.id}>
                    {q.name}
                  </option>
                ))}
              </select>
            </label>
            <button onClick={() => onChange(schedules.filter((_, j) => j !== i))}>✕</button>
          </div>
          <div className="row">
            <label>
              {t("startAt")}
              <input
                className={validTime(sc.start) ? "" : "invalid"}
                value={sc.start}
                placeholder="02:00"
                onChange={(e) => upd(i, { start: e.target.value.trim() })}
              />
            </label>
            <label>
              {t("stopAt")}
              <input
                className={validTime(sc.stop) ? "" : "invalid"}
                value={sc.stop}
                placeholder="07:00"
                onChange={(e) => upd(i, { stop: e.target.value.trim() })}
              />
            </label>
            <label className="grow">
              {t("whenDone")}
              <select value={sc.when_done} onChange={(e) => upd(i, { when_done: e.target.value as AfterDone })}>
                {(Object.keys(doneKey) as AfterDone[]).map((d) => (
                  <option key={d} value={d} disabled={!isMac && (d === "sleep" || d === "shutdown")}>
                    {t(doneKey[d])}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <div className="row days">
            <span className="muted">{t("days")}</span>
            {days.map((d, k) => (
              <label key={k} className="check">
                <input
                  type="checkbox"
                  checked={sc.days.includes(k)}
                  onChange={(e) =>
                    upd(i, {
                      days: e.target.checked ? [...sc.days, k].sort() : sc.days.filter((x) => x !== k),
                    })
                  }
                />
                {d}
              </label>
            ))}
          </div>
        </fieldset>
      ))}
      <div className="row">
        <button
          onClick={() =>
            onChange([
              ...schedules,
              { enabled: true, queue: queues[0]?.id ?? 1, start: "02:00", stop: "", days: [], when_done: "nothing" },
            ])
          }
        >
          {t("addSchedule")}
        </button>
      </div>
      <p className="muted">{t(isMac ? "powerNote" : "platformPower")}</p>
    </div>
  );
}

/** Startup update check toggle and a "check now" button. */
function Updates({ checked, onChange }: { checked: boolean; onChange(v: boolean): void }) {
  const t = useT();
  const [msg, setMsg] = useState<string | null>(null);
  const [version, setVersion] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const check = () => {
    setBusy(true);
    api
      .checkUpdate()
      .then((u) => {
        setVersion(u?.version ?? null);
        setMsg(u ? t("updateAvailable").replace("{v}", u.version) : t("upToDate"));
      })
      .catch((e) => setMsg(String(e)))
      .finally(() => setBusy(false));
  };
  return (
    <fieldset>
      <legend>{t("updates")}</legend>
      <label className="check">
        <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
        {t("checkUpdates")}
      </label>
      <div className="row">
        <button disabled={busy} onClick={check}>
          {t("checkNow")}
        </button>
        {version && (
          <button
            className="primary"
            disabled={busy}
            onClick={() => {
              setBusy(true);
              setMsg(t("installing"));
              api.installUpdate().catch((e) => {
                setMsg(String(e));
                setBusy(false);
              });
            }}
          >
            {t("installUpdate")}
          </button>
        )}
        {msg && <span className="muted">{msg}</span>}
      </div>
    </fieldset>
  );
}
