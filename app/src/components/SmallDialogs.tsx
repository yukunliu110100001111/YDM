import { useState } from "react";
import { useT } from "../i18n";
import Modal from "./Modal";

export function ConfirmRemoveDialog({
  count,
  onCancel,
  onConfirm,
}: {
  count: number;
  onCancel(): void;
  onConfirm(deleteFile: boolean): void;
}) {
  const t = useT();
  const [del, setDel] = useState(false);
  return (
    <Modal
      title={`${t("remove")} (${count})`}
      onClose={onCancel}
      footer={
        <>
          <button onClick={onCancel}>{t("cancel")}</button>
          <button className="danger" autoFocus onClick={() => onConfirm(del)}>
            {t("remove")}
          </button>
        </>
      }
    >
      <p>{t("confirmRemove")}</p>
      <label className="check">
        <input type="checkbox" checked={del} onChange={(e) => setDel(e.target.checked)} />
        {t("deleteFile")}
      </label>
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
