import { useState } from "react";
import type { TaskInfo } from "../api";
import { displayName } from "../format";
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
          <li key={task.id} title={task.target ?? task.url}>#{task.id} · {displayName(task)}</li>
        ))}
      </ul>
      {tasks.some((task) => task.status !== "completed") && <p className="warn">{t("removePartial")}</p>}
      {tasks.some((task) => task.status === "completed") && (
        <label className="check">
          <input type="checkbox" checked={del} onChange={(e) => setDel(e.target.checked)} />
          {t("deleteFile")}
        </label>
      )}
    </Modal>
  );
}

export function RefreshDialog({ onCancel, onConfirm }: { onCancel(): void; onConfirm(url: string): void }) {
  const t = useT();
  const [url, setUrl] = useState("");
  return (
    <Modal
      title={t("refreshUrl")}
      onClose={onCancel}
      footer={
        <>
          <button onClick={onCancel}>{t("cancel")}</button>
          <button className="primary" disabled={!/^https?:\/\//.test(url)} onClick={() => onConfirm(url.trim())}>
            {t("ok")}
          </button>
        </>
      }
    >
      <p className="muted">{t("refreshHint")}</p>
      <input autoFocus value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://" />
    </Modal>
  );
}
