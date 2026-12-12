import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type BrowserStatus, type Settings, type ToolStatus } from "../api";
import { formatBytes, parseRate } from "../format";
import { categoryLabel, useT, type Key } from "../i18n";
import Modal from "./Modal";

type Tab = "general" | "speedTab" | "categoriesTab" | "captureTab" | "videoTab" | "appearanceTab";

export default function SettingsDialog({
  settings,
  onClose,
  onSaved,
}: {
  settings: Settings;
  onClose(): void;
  onSaved(s: Settings): void;
}) {
  const t = useT();
  const [s, setS] = useState<Settings>(structuredClone(settings));
  const [tab, setTab] = useState<Tab>("general");
  const [rate, setRate] = useState(s.global_rate_limit ? formatBytes(s.global_rate_limit) : "0");
  const [error, setError] = useState<string | null>(null);
  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => setS({ ...s, [k]: v });
  const lines = (v: string[]) => v.join("\n");
  const unlines = (v: string) => v.split("\n").map((x) => x.trim()).filter(Boolean);

  const save = () => {
    const bps = parseRate(rate);
    if (bps == null) {
      setError(t("globalLimit"));
      return;
    }
    api
      .saveSettings({ ...s, global_rate_limit: bps })
      .then(onSaved)
      .catch((e) => setError(String(e)));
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
        {(["general", "speedTab", "categoriesTab", "captureTab", "videoTab", "appearanceTab"] as Tab[]).map((x) => (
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
                        value={c.extensions.join(" ")}
                        onChange={(e) => upd({ extensions: e.target.value.split(/[\s,]+/).filter(Boolean) })}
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
            <button onClick={() => api.defaultCategories().then((c) => set("categories", c))}>{t("resetDefaults")}</button>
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
              value={s.capture.extensions.join(" ")}
              onChange={(e) =>
                set("capture", { ...s.capture, extensions: e.target.value.split(/[\s,]+/).filter(Boolean) })
              }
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
              value={lines(s.capture.blocked_domains)}
              onChange={(e) => set("capture", { ...s.capture, blocked_domains: unlines(e.target.value) })}
            />
          </label>
          <label>
            {t("allowed")}
            <textarea
              rows={3}
              value={lines(s.capture.allowed_domains)}
              onChange={(e) => set("capture", { ...s.capture, allowed_domains: unlines(e.target.value) })}
            />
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
