import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type ProbeResult, type QueueInfo, type Settings, type TaskInfo } from "../api";
import { formatBytes } from "../format";
import { categoryLabel, useT } from "../i18n";
import Modal from "./Modal";

interface Props {
  urls: string[];
  settings: Settings;
  queues: QueueInfo[];
  onClose(): void;
  onAdded(): void;
}

export default function NewTaskDialog({ urls, settings, queues, onClose, onAdded }: Props) {
  const t = useT();
  const [url, setUrl] = useState(urls.join("\n"));
  const [name, setName] = useState("");
  const [dir, setDir] = useState("");
  const [category, setCategory] = useState("");
  const [connections, setConnections] = useState(settings.connections);
  const [queue, setQueue] = useState(1);
  const [start, setStart] = useState(true);
  const [probe, setProbe] = useState<ProbeResult | null>(null);
  const [probing, setProbing] = useState(false);
  const [dups, setDups] = useState<TaskInfo[]>([]);
  const [error, setError] = useState<string | null>(null);

  const list = url.split(/\s+/).filter(Boolean);
  const single = list.length === 1 ? list[0] : null;

  // Probe a single URL to fill in name, size, category and folder.
  useEffect(() => {
    setProbe(null);
    setError(null);
    setDups([]);
    if (!single || !/^https?:\/\//i.test(single)) return;
    const timer = setTimeout(() => {
      setProbing(true);
      api.findDuplicates(single).then(setDups).catch(() => {});
      api
        .probeUrl(single)
        .then((p) => {
          setProbe(p);
          setName((n) => n || p.filename);
          setCategory((c) => c || p.category);
          setDir((d) => d || p.suggested_dir);
        })
        .catch((e) => setError(String(e)))
        .finally(() => setProbing(false));
    }, 400);
    return () => clearTimeout(timer);
  }, [single]);

  const submit = async () => {
    try {
      for (const u of list) {
        await api.addTask({
          url: u,
          dir: dir || null,
          file_name: single ? name || null : null,
          category: category || null,
          connections,
          queue,
          start,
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
          <button className="primary" disabled={list.length === 0} onClick={submit}>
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
      {probing && <p className="muted">{t("probing")}</p>}
      {probe && (
        <p className="muted">
          {formatBytes(probe.size)} · {probe.resumable ? t("resumable") : t("notResumable")}
        </p>
      )}
      {dups.length > 0 && <p className="warn">{t("duplicate")}</p>}
      {error && <p className="error">{error}</p>}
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
      <label className="check">
        <input type="checkbox" checked={start} onChange={(e) => setStart(e.target.checked)} />
        {t("startNow")}
      </label>
    </Modal>
  );
}
