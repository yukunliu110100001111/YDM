import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type Capture, type MediaProbe, type ProbeResult, type QueueInfo, type Settings, type TaskInfo } from "../api";
import {
  displayName,
  formatBytes,
  formatDuration,
  isBatchTemplate,
  streamLabel,
  validChecksum,
  videoFileName,
} from "../format";
import { categoryLabel, useT } from "../i18n";
import Modal from "./Modal";

interface Props {
  urls: string[];
  /** Set when the browser handed this download over. */
  capture?: Capture;
  /** All tasks, to offer "refresh address" for an expired one. */
  tasks?: TaskInfo[];
  settings: Settings;
  queues: QueueInfo[];
  onClose(): void;
  onAdded(): void;
  onRefresh?(id: number, url: string): void;
}

export default function NewTaskDialog({
  urls,
  capture,
  tasks = [],
  settings,
  queues,
  onClose,
  onAdded,
  onRefresh,
}: Props) {
  const t = useT();
  const [url, setUrl] = useState(capture ? capture.url : urls.join("\n"));
  const [name, setName] = useState(capture?.file_name ?? "");
  const [dir, setDir] = useState("");
  const [category, setCategory] = useState("");
  const [connections, setConnections] = useState(settings.connections);
  const [queue, setQueue] = useState(1);
  const [start, setStart] = useState(true);
  const [probe, setProbe] = useState<ProbeResult | null>(null);
  const [probing, setProbing] = useState(false);
  const [dups, setDups] = useState<TaskInfo[]>([]);
  const [media, setMedia] = useState<MediaProbe | null>(null);
  const [video, setVideo] = useState("");
  const [audio, setAudio] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [showLogin, setShowLogin] = useState(false);
  const [needsLogin, setNeedsLogin] = useState(false);
  const [user, setUser] = useState("");
  const [password, setPassword] = useState("");
  const [checksum, setChecksum] = useState("");
  const [expanded, setExpanded] = useState<string[] | null>(null);
  const [conflict, setConflict] = useState(false);
  const [probeNonce, setProbeNonce] = useState(0);

  const typed = url.split(/\s+/).filter(Boolean);
  const template = typed.length === 1 && isBatchTemplate(typed[0]) ? typed[0] : null;
  const list = template && expanded ? expanded : typed;
  const single = list.length === 1 ? list[0] : null;
  const login = user.trim() ? { user: user.trim(), password } : null;

  // A batch template expands into many URLs.
  useEffect(() => {
    setExpanded(null);
    if (!template) return;
    api
      .expandBatch(template)
      .then((u) => setExpanded(u))
      .catch((e) => setError(String(e)));
  }, [template]);
  // Browser headers (cookies, referrer) only apply to the captured URL.
  const headers = capture && single === capture.url ? capture.headers : undefined;
  // Expired tasks for the same file: offer to refresh instead of re-downloading.
  const refreshable = capture
    ? tasks.filter((x) => x.status === "needs_refresh" && name && displayName(x) === name)
    : [];

  // Probe a single URL to fill in name, size, category and folder.
  useEffect(() => {
    setProbe(null);
    setMedia(null);
    setError(null);
    setDups([]);
    setNeedsLogin(false);
    if (!single || !/^(https?|ftp):\/\//i.test(single)) return;
    const timer = setTimeout(async () => {
      setProbing(true);
      api.findDuplicates(single).then(setDups).catch(() => {});
      try {
        // A playlist (HLS/DASH) becomes a video task with a quality choice.
        const mime = single === capture?.url ? capture.mime : null;
        const m = /^ftp:/i.test(single) ? null : await api.inspectMedia(single, mime, headers);
        if (m) {
          setMedia(m);
          setVideo(m.video[0]?.id ?? "");
          setAudio(m.audio[0]?.id ?? "");
          setName((n) => (n && n.endsWith(".mp4") ? n : videoFileName(capture?.title ?? m.title, single)));
          setCategory("video");
          setDir((d) => d || m.suggested_dir);
          return;
        }
        const p = await api.probeUrl(single, headers, login);
        setProbe(p);
        setName((n) => n || p.filename);
        setCategory((c) => c || p.category);
        setDir((d) => d || p.suggested_dir);
      } catch (e) {
        const msg = String(e);
        // 401 (HTTP) or 530 login incorrect (FTP): ask for a login.
        if (/HTTP 401|login|530/i.test(msg)) {
          setNeedsLogin(true);
          setShowLogin(true);
        } else {
          setError(msg);
        }
      } finally {
        setProbing(false);
      }
    }, 400);
    return () => clearTimeout(timer);
  }, [single, probeNonce]);

  const submit = async (overwrite?: boolean) => {
    if (single && !validChecksum(checksum)) {
      setError(t("badChecksum"));
      return;
    }
    try {
      // Ask before replacing / renaming an existing file.
      const folder = dir || probe?.suggested_dir || settings.download_dir;
      if (overwrite === undefined && single && name && !media && settings.on_conflict === "ask") {
        if (await api.fileExists(folder, name)) {
          setConflict(true);
          return;
        }
      }
      if (list.length > 1) {
        await api.addBatch(list, {
          url: "",
          dir: dir || null,
          category: category || null,
          connections,
          queue,
          start,
          login,
        });
        onAdded();
        return;
      }
      for (const u of list) {
        await api.addTask({
          url: u,
          dir: dir || null,
          file_name: single ? name || null : null,
          category: category || null,
          connections,
          queue,
          start,
          headers: u === capture?.url ? capture.headers : [],
          media:
            single && media
              ? { kind: media.kind, video: video || null, audio: audio || null }
              : null,
          login,
          checksum: single ? checksum.trim() || null : null,
          overwrite: overwrite ?? false,
        });
      }
      onAdded();
    } catch (e) {
      setError(String(e));
    }
  };

  const chooseDir = async () => {
    const picked = await open({ directory: true, defaultPath: dir || settings.download_dir });
    if (typeof picked === "string") setDir(picked);
  };

  return (
    <Modal
      title={t("add")}
      onClose={onClose}
      wide
      footer={
        <>
          <button onClick={onClose}>{t("cancel")}</button>
          <button className="primary" disabled={list.length === 0} onClick={() => submit()}>
            {t("start")}
          </button>
        </>
      }
    >
      <label>
        {t("url")}
        <textarea
          autoFocus
          rows={list.length > 1 ? 4 : 2}
          value={url}
          onChange={(e) => setUrl(e.target.value)}
          spellCheck={false}
        />
      </label>
      {capture && (
        <p className="muted">
          {t("captured")}
          {capture.page_url ? ` · ${capture.page_url}` : ""}
        </p>
      )}
      {refreshable.map((x) => (
        <p key={x.id} className="warn row">
          <span className="grow">
            {t("needs_refresh")}: {displayName(x)}
          </span>
          <button onClick={() => single && onRefresh?.(x.id, single)}>{t("useToRefresh")}</button>
        </p>
      ))}
      {template && expanded && (
        <p className="muted" title={`${expanded[0]}\n…\n${expanded[expanded.length - 1]}`}>
          {t("batchCount").replace("{n}", String(expanded.length))}
        </p>
      )}
      {probing && <p className="muted">{t("probing")}</p>}
      {probe && (
        <p className="muted">
          {formatBytes(probe.size ?? capture?.file_size ?? null)} · {probe.resumable ? t("resumable") : t("notResumable")}
        </p>
      )}
      {media && (
        <div className="row">
          <label className="grow">
            {t("quality")}
            <select value={video} onChange={(e) => setVideo(e.target.value)}>
              {media.video.map((v) => (
                <option key={v.id} value={v.id}>
                  {streamLabel(v)}
                </option>
              ))}
            </select>
          </label>
          {media.audio.length > 0 && (
            <label className="grow">
              {t("audioTrack")}
              <select value={audio} onChange={(e) => setAudio(e.target.value)}>
                {media.audio.map((a) => (
                  <option key={a.id} value={a.id}>
                    {streamLabel(a)}
                  </option>
                ))}
              </select>
            </label>
          )}
          {media.duration != null && <span className="muted">{formatDuration(media.duration)}</span>}
        </div>
      )}
      {dups.length > 0 && <p className="warn">{t("duplicate")}</p>}
      {conflict && (
        <p className="warn row">
          <span className="grow">{t("fileExists")}</span>
          <button onClick={() => submit(false)}>{t("autoRename")}</button>
          <button onClick={() => submit(true)}>{t("overwrite")}</button>
          <button onClick={() => setConflict(false)}>{t("cancel")}</button>
        </p>
      )}
      {error && <p className="error">{error}</p>}
      {needsLogin && <p className="warn">{t("needsLogin")}</p>}
      {single && (
        <label>
          {t("fileName")}
          <input value={name} onChange={(e) => setName(e.target.value)} />
        </label>
      )}
      <div className="row">
        <label className="grow">
          {t("saveTo")}
          <input value={dir} placeholder={settings.download_dir} onChange={(e) => setDir(e.target.value)} />
        </label>
        <button onClick={chooseDir}>{t("browse")}</button>
      </div>
      <div className="row">
        <label>
          {t("category")}
          <select
            value={category}
            onChange={(e) => {
              const c = e.target.value;
              setCategory(c);
              const rule = settings.categories.find((x) => x.id === c);
              setDir(rule?.dir ?? settings.download_dir);
            }}
          >
            <option value="">—</option>
            {settings.categories.map((c) => (
              <option key={c.id} value={c.id}>
                {categoryLabel(t, c.id, c.name)}
              </option>
            ))}
            <option value="other">{t("other")}</option>
          </select>
        </label>
        <label>
          {t("connections")}
          <input
            type="number"
            min={1}
            max={32}
            value={connections}
            onChange={(e) => setConnections(Math.min(32, Math.max(1, Number(e.target.value) || 1)))}
          />
        </label>
        <label>
          {t("queue")}
          <select value={queue} onChange={(e) => setQueue(Number(e.target.value))}>
            {queues.map((q) => (
              <option key={q.id} value={q.id}>
                {q.name}
              </option>
            ))}
          </select>
        </label>
      </div>
      <details open={showLogin} onToggle={(e) => setShowLogin((e.target as HTMLDetailsElement).open)}>
        <summary>{t("login")}</summary>
        <div className="row">
          <label className="grow">
            {t("user")}
            <input value={user} autoComplete="off" onChange={(e) => setUser(e.target.value)} />
          </label>
          <label className="grow">
            {t("password")}
            <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} />
          </label>
          {single && (
            <button disabled={!user.trim()} onClick={() => setProbeNonce((n) => n + 1)}>
              {t("retryProbe")}
            </button>
          )}
        </div>
      </details>
      {single && !media && (
        <label>
          {t("checksum")}
          <input
            className={validChecksum(checksum) ? "" : "invalid"}
            value={checksum}
            spellCheck={false}
            placeholder="sha256:…"
            onChange={(e) => setChecksum(e.target.value)}
          />
        </label>
      )}
      <label className="check">
        <input type="checkbox" checked={start} onChange={(e) => setStart(e.target.checked)} />
        {t("startNow")}
      </label>
    </Modal>
  );
}
