import { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type AddTask, type Capture, type Login, type QueueInfo, type Settings, type TaskInfo } from "../api";
import {
  displayName,
  formatBytes,
  formatDuration,
  isBatchTemplate,
  loginOrigin,
  streamLabel,
  taskFields,
  validChecksum,
  type Inspection,
  type TaskEdits,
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
  initialQueue?: number;
  keepExisting?: boolean;
  onClose(): void;
  onAdded(): void;
  onRefresh?(id: number, url: string, headers: [string, string][]): void;
}

export default function NewTaskDialog({
  urls,
  capture,
  tasks = [],
  settings,
  queues,
  initialQueue = 1,
  keepExisting = false,
  onClose,
  onAdded,
  onRefresh,
}: Props) {
  const t = useT();
  const [url, setUrl] = useState(capture ? capture.url : urls.join("\n"));
  const [edits, setEdits] = useState<TaskEdits>({});
  const [connections, setConnections] = useState(settings.connections);
  const [queue, setQueue] = useState(initialQueue);
  const [start, setStart] = useState(true);
  const [inspection, setInspection] = useState<Inspection | null>(null);
  const [dups, setDups] = useState<TaskInfo[]>([]);
  const [video, setVideo] = useState("");
  const [audio, setAudio] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [showLogin, setShowLogin] = useState(false);
  const [needsLogin, setNeedsLogin] = useState(false);
  const [credentials, setCredentials] = useState<Login | null>(null);
  const [checksum, setChecksum] = useState("");
  const [batch, setBatch] = useState<{ template: string; urls: string[] } | null>(null);
  const [conflict, setConflict] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const targetVersion = useRef(0);
  const [probeNonce, setProbeNonce] = useState(0);

  const typed = url.split(/\s+/).filter(Boolean);
  const requestId = capture?.request_id;
  const template = !requestId && typed.length === 1 && isBatchTemplate(typed[0]) ? typed[0] : null;
  const expanded = batch?.template === template ? batch.urls : null;
  const list = template ? expanded ?? [] : typed;
  const single = list.length === 1 ? list[0] : null;
  const origin = loginOrigin(list);
  const { user, password } = credentials?.origin === origin ? credentials : { user: "", password: "" };
  const login = origin && user.trim() ? { origin, user: user.trim(), password } : null;
  const { name, category, dir, probe, media, mediaError } = taskFields(single, capture, inspection, edits);
  const probing = !!single && /^(https?|ftp):\/\//i.test(single) && inspection?.url !== single;
  const canSubmit = list.length > 0 && (!requestId || single === capture?.url) && !probing && !mediaError && !submitting;
  const retryProbe = () => {
    setInspection(null);
    setProbeNonce((n) => n + 1);
  };

  // A batch template expands into many URLs.
  useEffect(() => {
    setBatch(null);
    setError(null);
    if (!template) return;
    let active = true;
    api
      .expandBatch(template)
      .then((urls) => {
        if (active) setBatch({ template, urls });
      })
      .catch((e) => {
        if (active) setError(String(e));
      });
    return () => {
      active = false;
    };
  }, [template]);
  // Browser headers (cookies, referrer) only apply to the captured URL.
  const source = capture && single === capture.url ? capture : undefined;
  const headers = source?.headers;
  // Expired tasks for the same file: offer to refresh instead of re-downloading.
  const refreshable = source
    ? tasks.filter((x) => x.status === "needs_refresh" && name && displayName(x) === name)
    : [];

  // Probe a single URL to fill in name, size, category and folder.
  useEffect(() => {
    setInspection(null);
    setError(null);
    setDups([]);
    setNeedsLogin(false);
    if (!single || !/^(https?|ftp):\/\//i.test(single)) return;
    let active = true;
    const timer = setTimeout(async () => {
      api.findDuplicates(single).then((d) => {
        if (active) setDups(d);
      }).catch(() => {});
      let inspectingMedia = !/^ftp:/i.test(single);
      try {
        // A playlist (HLS/DASH) becomes a video task with a quality choice.
        const m = inspectingMedia ? await api.inspectMedia(single, source?.mime, headers) : null;
        if (!active) return;
        if (m) {
          setInspection({ url: single, media: m });
          setVideo(m.video[0]?.id ?? "");
          setAudio(m.audio[0]?.id ?? "");
          return;
        }
        inspectingMedia = false;
        const p = await api.probeUrl(single, headers, login);
        if (active) setInspection({ url: single, probe: p });
      } catch (e) {
        if (!active) return;
        // A rejected media inspection must never silently turn a playlist into a file task.
        setInspection({ url: single, mediaError: inspectingMedia });
        const msg = String(e);
        // 401 (HTTP) or 530 login incorrect (FTP): ask for a login.
        if (/HTTP 401|login|530/i.test(msg)) {
          setNeedsLogin(true);
          setShowLogin(true);
        } else {
          setError(msg);
        }
      }
    }, 400);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [single, probeNonce]);

  // An overwrite decision only applies to the destination that was checked.
  useEffect(() => {
    setConflict(false);
    return () => {
      targetVersion.current++;
    };
  }, [url, name, dir, category]);

  const submit = async (overwrite?: boolean) => {
    if (!canSubmit) return;
    if (single && !media && !validChecksum(checksum)) {
      setError(t("badChecksum"));
      return;
    }
    setSubmitting(true);
    const version = targetVersion.current;
    try {
      // Ask before replacing / renaming an existing file.
      const folder = dir || probe?.suggested_dir || settings.download_dir;
      if (!keepExisting && overwrite === undefined && single && name && !media && settings.on_conflict === "ask") {
        const exists = await api.fileExists(folder, name);
        if (version !== targetVersion.current) return;
        if (exists) {
          setConflict(true);
          return;
        }
      }
      if (list.length > 1) {
        await api.addBatch(list, {
          url: list[0],
          dir: dir || null,
          category: category || null,
          connections,
          queue,
          keep_existing: keepExisting,
          start,
          login,
        });
        if (version === targetVersion.current) onAdded();
        return;
      }
      for (const u of list) {
        const task: AddTask = {
          url: u,
          dir: dir || null,
          file_name: single ? name || null : null,
          category: category || null,
          connections,
          queue,
          keep_existing: keepExisting,
          start,
          headers: u === capture?.url ? capture.headers : [],
          media:
            single && media
              ? { kind: media.kind, video: video || null, audio: audio || null }
              : null,
          login,
          checksum: single && !media ? checksum.trim() || null : null,
          overwrite: overwrite ?? false,
        };
        if (requestId) await api.submitCapture(requestId, task);
        else await api.addTask(task);
      }
      if (version === targetVersion.current) onAdded();
    } catch (e) {
      if (version === targetVersion.current) setError(String(e).includes("credential_store_unavailable") ? t("unlockStore") : String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const chooseDir = async () => {
    const picked = await open({ directory: true, defaultPath: dir || settings.download_dir });
    if (typeof picked === "string") setEdits((prev) => ({ ...prev, dir: picked }));
  };

  return (
    <Modal
      title={t("add")}
      onClose={onClose}
      wide
      footer={
        <>
          <button onClick={onClose}>{t("cancel")}</button>
          <button className="primary" disabled={!canSubmit} onClick={() => submit()}>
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
          readOnly={!!requestId || submitting}
          onChange={(e) => {
            const next = e.target.value;
            if (loginOrigin(next.split(/\s+/).filter(Boolean)) !== credentials?.origin || isBatchTemplate(next)) {
              setCredentials(null);
            }
            setUrl(next);
          }}
          spellCheck={false}
        />
      </label>
      {keepExisting && <p className="muted">{t("keepOriginal")}</p>}
      {requestId && <p className="muted">{t("browserPending")}</p>}
      {source && (
        <p className="muted">
          {t("captured")}
          {source.page_url ? ` · ${source.page_url}` : ""}
        </p>
      )}
      {refreshable.map((x) => (
        <p key={x.id} className="warn row">
          <span className="grow">
            {t("needs_refresh")}: {displayName(x)}
          </span>
          <button disabled={!canSubmit} onClick={() => single && onRefresh?.(x.id, single, headers ?? [])}>{t("useToRefresh")}</button>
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
          {formatBytes(probe.size ?? source?.file_size ?? null)} · {probe.resumable ? t("resumable") : t("notResumable")}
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
          <button disabled={!canSubmit} onClick={() => submit(false)}>{t("autoRename")}</button>
          <button disabled={!canSubmit} onClick={() => submit(true)}>{t("overwrite")}</button>
          <button onClick={() => setConflict(false)}>{t("cancel")}</button>
        </p>
      )}
      {error && <p className="error">{error}</p>}
      {needsLogin && <p className="warn">{t("needsLogin")}</p>}
      {mediaError && <button onClick={retryProbe}>{t("retryProbe")}</button>}
      {single && (
        <label>
          {t("fileName")}
          <input value={name} onChange={(e) => setEdits({ ...edits, name: e.target.value })} />
        </label>
      )}
      <div className="row">
        <label className="grow">
          {t("saveTo")}
          <input value={dir} placeholder={settings.download_dir} onChange={(e) => setEdits({ ...edits, dir: e.target.value })} />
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
              const rule = settings.categories.find((x) => x.id === c);
              setEdits({ ...edits, category: c, dir: rule?.dir ?? settings.download_dir });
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
        <p className="muted">{t("secureLogin")}</p>
        {!origin && <p className="muted">{t("singleOriginLogin")}</p>}
        <div className="row">
          <label className="grow">
            {t("user")}
            <input value={user} disabled={!origin} autoComplete="off"
              onChange={(e) => {
                const value = e.target.value;
                if (origin) setCredentials(old => ({ origin, user: value, password: old?.origin === origin ? old.password : "" }));
              }} />
          </label>
          <label className="grow">
            {t("password")}
            <input type="password" value={password} disabled={!origin}
              onChange={(e) => {
                const value = e.target.value;
                if (origin) setCredentials(old => ({ origin, user: old?.origin === origin ? old.user : "", password: value }));
              }} />
          </label>
          {single && !mediaError && (
            <button disabled={!user.trim()} onClick={retryProbe}>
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
