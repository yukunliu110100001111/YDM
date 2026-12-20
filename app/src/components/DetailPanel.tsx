import { useState } from "react";
import type { QueueInfo, TaskInfo } from "../api";
import {
  canPause, canResume, formatBytes, formatDate, formatDuration, formatSpeed, parseRate,
  recoveryHint, sourceHost, type LiveProgress, type Row,
} from "../format";
import { useT } from "../i18n";
import Icon, { categoryIcon } from "./Icon";
import { LinkDetails } from "./Network";
import SegmentBar from "./SegmentBar";

interface Props {
  row?: Row;
  selected: TaskInfo[];
  queues: QueueInfo[];
  busy: boolean;
  progress?: LiveProgress;
  onOpen(id: number): void;
  onReveal(id: number): void;
  onRefresh(task: TaskInfo): void;
  onRestart(task: TaskInfo): void;
  onPause(): void;
  onResume(): void;
  onMove(id: number, queue: number): void;
  onRateLimit(id: number, bps: number): void;
}

export default function DetailPanel(p: Props) {
  const t = useT();
  const [limit, setLimit] = useState("");
  const { row, progress } = p;
  if (!row) return <section className="details empty">
    {p.selected.length ? t("picked")
      .replace("{n}", String(p.selected.length))
      .replace("{size}", formatBytes(p.selected.reduce((sum, task) => sum + (task.size ?? 0), 0)))
      .replace("{pause}", String(p.selected.filter(canPause).length))
      .replace("{resume}", String(p.selected.filter(canResume).length))
      : t("noSelection")}
  </section>;
  const task = row.task;
  const links = progress?.linkRows ?? [];
  const done = task.status === "completed";
  const hint = recoveryHint(task);
  const remaining = row.total == null ? null : Math.max(0, row.total - row.downloaded);
  return (
    <section className="details">
      <div className="details-head">
        <div className={"file-tile cat-" + task.category}>
          <Icon name={categoryIcon(task.category)} size={20} />
        </div>
        <div className="details-title">
          <strong className="ellipsis" title={row.name}>{row.name}</strong>
          <span className="ellipsis muted" title={task.target ?? task.dir}>
            {sourceHost(task.url)} · {task.target ?? task.dir}
          </span>
        </div>
        <span className="spacer" />
        {done && <>
          <button onClick={() => p.onOpen(task.id)}>{t("openFile")}</button>
          <button onClick={() => p.onReveal(task.id)}>{t("reveal")}</button>
        </>}
        {(done || hint) && <button onClick={() => p.onRestart(task)}>{t("redownload")}</button>}
        {canPause(task) && <button onClick={p.onPause}>{t("pause")}</button>}
        {canResume(task) && <button className="primary" onClick={p.onResume}>
          {t(task.status === "failed" ? "retryNow" : "resume")}
        </button>}
        {task.status === "needs_refresh" && <button className="primary" onClick={() => p.onRefresh(task)}>
          {t("refreshUrl")}
        </button>}
      </div>
      <SegmentBar segments={progress?.segments ?? []} total={row.total ?? 0} downloaded={row.downloaded} done={done} />
      <div className="metrics">
        <span>{t("saved")} <b>{formatBytes(row.downloaded)} / {formatBytes(row.total)}</b></span>
        {remaining != null && !done && <span>{t("remaining")} <b>{formatBytes(remaining)}</b></span>}
        {links.length ? (
          <span>{t("totalSpeed")} <b>{formatSpeed(row.speed) || (links.some(link => link.speed != null) ? "0 B/s" : "—")}
            {Number.isFinite(row.eta) && " · " + formatDuration(row.eta)}</b></span>
        ) : row.speed > 0 && <b>{formatSpeed(row.speed)} · {formatDuration(row.eta)}</b>}
        {progress && <span>{t("connections")} <b>{progress.active_connections} / {task.connections}</b></span>}
        {task.resumable === false && !done && <span>{t("notResumable")}</span>}
        {!!progress?.parts_total && <span>{t("mediaParts")} {progress.parts_done} / {progress.parts_total}</span>}
      </div>
      {!!links.length && <LinkDetails rows={links} />}
      {hint && <div className="diagnosis">
        <Icon name={task.retry_at != null ? "clock" : "warning"} size={16} />
        <div>{t(hint).replace("{time}", formatDate(task.retry_at ?? 0))}
          {task.error && <details className="diagnostic-text">
            <summary>{t("showIssue")}</summary>
            {task.error.replace(/https?:\/\/\S+/gi, sourceHost)}
          </details>}
        </div>
      </div>}
      <div className="detail-controls">
        <label>{t("queue")}
          <select aria-label={t("moveTo")} disabled={p.busy || p.queues.length < 2}
            value={task.queue} onChange={e => p.onMove(task.id, Number(e.target.value))}>
            {p.queues.map(q => <option key={q.id} value={q.id}>{q.name}</option>)}
          </select>
        </label>
        {!done && <label>{t("speedLimit")}
          <input className="small" title={t("adjustRate")}
            placeholder={task.rate_limit ? formatSpeed(task.rate_limit) : t("unlimited")}
            value={limit} aria-invalid={!!limit && parseRate(limit) == null}
            onChange={e => setLimit(e.target.value)}
            onKeyDown={e => {
              if (e.key !== "Enter") return;
              const bps = limit.trim() === "" ? 0 : parseRate(limit);
              if (bps != null) {
                p.onRateLimit(task.id, bps);
                setLimit("");
              }
            }}
          />
        </label>}
        <span className="spacer" />
        <span>{t("added")} {formatDate(task.created_at)}</span>
      </div>
    </section>
  );
}
