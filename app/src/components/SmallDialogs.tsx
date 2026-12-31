import { useEffect, useState } from "react";
import { api, type TaskInfo, type RefreshPreview } from "../api";
import { displayName, formatBytes, sourceHost } from "../format";
import { useT } from "../i18n";
import Modal from "./Modal";

export function ConfirmRemoveDialog({
  tasks,
  onCancel,
  onConfirm,
}: {
  tasks: TaskInfo[];
  onCancel(): void;
  onConfirm(deleteFile: boolean): void;
}) {
  const t = useT();
  const [del, setDel] = useState(false);
  const partial = tasks.reduce((n, x) => n + (x.status === "completed" ? 0 : x.downloaded), 0);
  return (
    <Modal
      title={`${t("remove")} (${tasks.length})`}
      onClose={onCancel}
      footer={
        <>
          <button autoFocus onClick={onCancel}>{t("cancel")}</button>
          <button className="danger" onClick={() => onConfirm(del)}>
            {t("remove")}
          </button>
        </>
      }
    >
      <p>{t("confirmRemove")}</p>
      <ul className="grab-list">
        {tasks.map((task) => (
          <li key={task.id} title={task.target ?? sourceHost(task.url)}>#{task.id} · {displayName(task)}</li>
        ))}
      </ul>
      {tasks.some((task) => task.status !== "completed") && <p className="warn">{t("removePartial")} {t("savedPartial")} {formatBytes(partial)}</p>}
      {tasks.some((task) => task.status === "completed") && (
        <label className="check">
          <input type="checkbox" checked={del} onChange={(e) => setDel(e.target.checked)} />
          {t("deleteFile")}
        </label>
      )}
    </Modal>
  );
}

export function RestartDialog({ task, onCancel, onConfirm }: {
  task: TaskInfo;
  onCancel(): void;
  onConfirm(): void;
}) {
  const t = useT();
  return (
    <Modal title={t("redownload")} onClose={onCancel} footer={<>
      <button autoFocus onClick={onCancel}>{t("cancel")}</button>
      <button className="danger" onClick={onConfirm}>{t("redownload")}</button>
    </>}>
      <strong className="ellipsis">{displayName(task)}</strong>
      {task.status !== "completed" && <p>{t("restartPartial")} · {formatBytes(task.downloaded)}</p>}
      {task.overwrite ? <p className="warn">{t("restartOverwrite")}</p> :
        task.status === "completed" && <p>{t("redownloadHint")}</p>}
    </Modal>
  );
}

export function RefreshDialog({ task, initial = "", headers, requestId, onCancel, onSaved, onSeparate }: {
  task: TaskInfo;
  initial?: string;
  headers?: [string, string][];
  requestId?: string | null;
  onCancel(): void;
  onSaved(): void;
  onSeparate(url: string): void;
}) {
  const t = useT();
  const [url, setUrl] = useState(initial);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<RefreshPreview>();
  const [linkOnly, setLinkOnly] = useState(false);
  const address = url.trim();
  const valid = /^https?:\/\/\S+$/i.test(address) && sourceHost(address) !== "—";
  const reason = result?.reason ?? "";
  const problem = reason === "credential_store_unavailable" ? "unlockStore" :
    reason === "partial_changed" ? "badPartial" :
    reason === "task_changed" ? "retryChanged" :
    ["remote_changed", "unverifiable"].includes(reason) ? "noMatch" : "badLink";

  useEffect(() => {
    const escape = (e: KeyboardEvent) => {
      if (!busy && e.key === "Escape") onCancel();
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [busy, onCancel]);

  const submit = async () => {
    if (busy || !valid) return;
    setBusy(true);
    // Browser credentials belong only to the exact captured address.
    const requestHeaders = linkOnly || (headers && address !== initial) ? [] : headers;
    try {
      if (result?.usable) {
        if (requestId) await api.refreshCapture(requestId, task.id, address, requestHeaders);
        else await api.refreshTaskUrl(task.id, address, requestHeaders);
        onSaved();
      } else {
        setResult(await api.previewRefresh(task.id, address, requestHeaders));
      }
    } catch (e) {
      // A transport failure or failed second check requires another preview.
      setResult({ usable: false, reason: String(e).match(/credential_store_unavailable|remote_changed|partial_changed|task_changed|unverifiable|http_\d+/)?.[0] ?? null, server_size: null, resumable_bytes: 0 });
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal title={t("refreshUrl")} onClose={() => !busy && onCancel()} footer={<>
      {result && !result.usable && ["remote_changed", "unverifiable", "partial_changed"].includes(reason) &&
        <button disabled={busy} onClick={() => onSeparate(address)}>{t("separateTask")}</button>}
      <button disabled={busy} onClick={onCancel}>{t("cancel")}</button>
      <button className="primary" disabled={!valid || busy} onClick={submit}>
        {t(busy ? "checking" : result?.usable ? "useLink" : "checkLink")}
      </button>
    </>}>
      <strong className="ellipsis">{displayName(task)}</strong>
      <div className="muted">{sourceHost(task.url)} · {t("saved")} {formatBytes(task.downloaded)} / {formatBytes(task.size)}</div>
      <p>{t("refreshHint")}</p>
      {requestId && <p className="muted">{t("browserPending")}</p>}
      <input autoFocus aria-label={t("url")} type="url" disabled={busy} readOnly={!!requestId} autoComplete="off" spellCheck={false}
        value={url} onChange={e => { setUrl(e.target.value); setResult(undefined); setLinkOnly(false); }} placeholder="https://" />
      {!headers && (linkOnly || reason === "credential_store_unavailable") && (
        <label>
          <input type="checkbox" checked={linkOnly} disabled={busy} onChange={e => {
            setLinkOnly(e.target.checked);
            setResult(undefined);
          }} />
          {t("linkOnly")}
        </label>
      )}
      {result && <div role="status" className={result.usable ? "verified" : "warn"}>
        <p>{sourceHost(address)}{result.server_size != null && " · " + formatBytes(result.server_size)}</p>
        {result.usable
          ? task.media ? t("mediaMatch") : !result.resumable_bytes ? t("newAddress") : t("match").replace("{size}", formatBytes(result.resumable_bytes))
          : t(problem) + (/^http_\d+$/.test(reason) ? " (HTTP " + reason.slice(5) + ")" : "")}
      </div>}
    </Modal>
  );
}
