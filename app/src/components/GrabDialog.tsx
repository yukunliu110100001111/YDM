import { useState } from "react";
import { api, type GrabResult, type QueueInfo, type Settings } from "../api";
import { parseExtensions } from "../format";
import { useT } from "../i18n";
import Modal from "./Modal";

/** Site grabber: find links to files of chosen types on a page and add them. */
export default function GrabDialog({
  settings,
  queues,
  onClose,
  onAdded,
}: {
  settings: Settings;
  queues: QueueInfo[];
  onClose(): void;
  onAdded(): void;
}) {
  const t = useT();
  const [page, setPage] = useState("");
  const [exts, setExts] = useState("zip, pdf");
  const [depth, setDepth] = useState(0);
  const [sameHost, setSameHost] = useState(false);
  const [result, setResult] = useState<GrabResult | null>(null);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [dir, setDir] = useState("");
  const [queue, setQueue] = useState(1);
  const [error, setError] = useState<string | null>(null);

  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await api.grabSite(page.trim(), {
        extensions: parseExtensions(exts),
        depth,
        same_host: true,
        same_host_files: sameHost,
        max_pages: 50,
        headers: [],
      });
      setResult(r);
      setPicked(new Set(r.files.map((f) => f.url)));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const add = async () => {
    try {
      await api.addBatch([...picked], { url: "", dir: dir || null, queue, start: true });
      onAdded();
    } catch (e) {
      setError(String(e));
    }
  };

  const toggle = (u: string) => {
    const next = new Set(picked);
    if (next.has(u)) next.delete(u);
    else next.add(u);
    setPicked(next);
  };

  return (
    <Modal
      title={t("grab")}
      onClose={onClose}
      wide
      footer={
        <>
          <button onClick={onClose}>{t("cancel")}</button>
          <button className="primary" disabled={picked.size === 0} onClick={add}>
            {t("addSelected").replace("{n}", String(picked.size))}
          </button>
        </>
      }
    >
      <label>
        {t("grabPage")}
        <input autoFocus value={page} placeholder="https://" spellCheck={false} onChange={(e) => setPage(e.target.value)} />
      </label>
      <div className="row">
        <label className="grow">
          {t("grabExt")}
          <input value={exts} onChange={(e) => setExts(e.target.value)} />
        </label>
        <label>
          {t("grabDepth")}
          <input
            type="number"
            min={0}
            max={3}
            value={depth}
            onChange={(e) => setDepth(Math.max(0, Math.min(3, Number(e.target.value) || 0)))}
          />
        </label>
        <button className="primary" disabled={busy || !/^https?:\/\//i.test(page.trim())} onClick={run}>
          {t("grabRun")}
        </button>
      </div>
      <label className="check">
        <input type="checkbox" checked={sameHost} onChange={(e) => setSameHost(e.target.checked)} />
        {t("grabSameHost")}
      </label>
      {busy && <p className="muted">{t("probing")}</p>}
      {error && <p className="error">{error}</p>}
      {result && (
        <>
          <p className="muted row">
            <span className="grow">
              {t("grabFound").replace("{n}", String(result.files.length)).replace("{p}", String(result.pages_visited))}
            </span>
            <label className="check">
              <input
                type="checkbox"
                checked={picked.size === result.files.length && result.files.length > 0}
                onChange={(e) => setPicked(e.target.checked ? new Set(result.files.map((f) => f.url)) : new Set())}
              />
              {t("selectAll")}
            </label>
          </p>
          <ul className="grab-list">
            {result.files.map((f) => (
              <li key={f.url}>
                <label className="check" title={f.page}>
                  <input type="checkbox" checked={picked.has(f.url)} onChange={() => toggle(f.url)} />
                  <span className="grow">{decodeURIComponent(f.url.split("?")[0].split("/").pop() || f.url)}</span>
                  <span className="muted">{f.text ?? ""}</span>
                </label>
              </li>
            ))}
          </ul>
          <div className="row">
            <label className="grow">
              {t("saveTo")}
              <input value={dir} placeholder={settings.download_dir} onChange={(e) => setDir(e.target.value)} />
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
        </>
      )}
    </Modal>
  );
}
