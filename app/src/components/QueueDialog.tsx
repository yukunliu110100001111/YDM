import { useState } from "react";
import type { QueueInfo } from "../api";
import { useT } from "../i18n";
import Modal from "./Modal";

interface Props {
  queue?: QueueInfo;
  queues: QueueInfo[];
  removable: boolean;
  onClose(): void;
  onSave(name: string): void;
  onDelete(): void;
}

export default function QueueDialog(p: Props) {
  const t = useT();
  const [name, setName] = useState(p.queue?.name ?? "");
  const [confirm, setConfirm] = useState(false);
  const clean = name.trim();
  const invalid = !clean || clean === "main" || p.queues.some(q => q.id !== p.queue?.id && q.name.trim() === clean);
  const removing = confirm && p.removable;
  return (
    <Modal title={t(p.queue ? "editQueue" : "newQueue")} onClose={p.onClose} footer={<>
      {p.queue && !removing && <button className="danger" disabled={!p.removable}
        onClick={() => setConfirm(true)}>{t("removeQueue")}</button>}
      <span className="spacer" />
      <button onClick={p.onClose} autoFocus={removing}>{t("cancel")}</button>
      {removing
        ? <button className="danger" onClick={p.onDelete}>{t("removeQueue")}</button>
        : <button className="primary" disabled={invalid} onClick={() => p.onSave(clean)}>{t("ok")}</button>}
    </>}>
      {removing ? <p>{t("confirmQueue")} · {p.queue?.name}</p> : <>
        <label>{t("queueName")}
          <input autoFocus maxLength={64} value={name} onChange={e => setName(e.target.value)}
            onKeyDown={e => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing && !invalid) p.onSave(clean);
            }} />
        </label>
        {invalid && name && <p className="warn">{t("queueInvalid")}</p>}
        {p.queue && <p className="muted">{t("removeQueueHint")}</p>}
      </>}
    </Modal>
  );
}
