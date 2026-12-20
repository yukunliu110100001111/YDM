import type { QueueInfo, TaskInfo } from "../api";
import { canPause } from "../format";
import { useT } from "../i18n";
import Icon from "./Icon";

interface Props {
  queue: QueueInfo;
  tasks: TaskInfo[];
  filtered: boolean;
  manual: boolean;
  busy: boolean;
  onManual(): void;
  onEdit(): void;
  onStart(): void;
  onStop(): void;
  onLimit(n: number): void;
}

export default function QueueBar(p: Props) {
  const t = useT();
  return (
    <div className="queue-bar">
      <button disabled={p.busy || !p.tasks.some(x => x.status === "paused")} onClick={p.onStart}>
        <Icon name="play" size={14} />{t("startQueue")}
      </button>
      <button disabled={p.busy || !p.tasks.some(canPause)} onClick={p.onStop}>
        <Icon name="pause" size={14} />{t("stopQueue")}
      </button>
      <label>{t("limit")}
        <select value={p.queue.max_concurrent} disabled={p.busy}
          onChange={e => p.onLimit(Number(e.target.value))}>
          {Array.from({ length: 32 }, (_, i) => <option key={i}>{i + 1}</option>)}
        </select>
      </label>
      {p.queue.id !== 1 && <button disabled={p.busy} onClick={p.onEdit}>{t("editQueue")}</button>}
      <span className="spacer" />
      {p.manual && <span className="muted">{t("remainingQueue").replace("{n}", String(p.tasks.filter(x => x.status === "queued").length))}</span>}
      {p.filtered ? <span className="muted">{t("filteredOrder")}</span> :
        !p.manual && <button onClick={p.onManual}>{t("manualOrder")}</button>}
    </div>
  );
}
