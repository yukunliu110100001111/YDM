import { useState } from "react";
import type { TaskProgress } from "../api";
import { formatBytes, formatSpeed, parseRate, type Row } from "../format";
import { useT, type Key } from "../i18n";
import SegmentBar from "./SegmentBar";

interface Props {
  row?: Row;
  progress?: TaskProgress;
  onOpen(id: number): void;
  onReveal(id: number): void;
  onRefresh(id: number): void;
  onRestart(id: number): void;
  onRateLimit(id: number, bps: number): void;
}

export default function DetailPanel({ row, progress, onOpen, onReveal, onRefresh, onRestart, onRateLimit }: Props) {
  const t = useT();
  const [limit, setLimit] = useState("");
  if (!row) return <section className="details empty">{t("noSelection")}</section>;
  const task = row.task;
  const total = row.total ?? 0;
  return (
    <section className="details">
      <div className="details-head">
        <strong className="ellipsis">{row.name}</strong>
        <span className={`pill st-${task.status}`}>{t(task.status as Key)}</span>
        <span className="spacer" />
        {task.status === "completed" && (
          <>
            <button onClick={() => onOpen(task.id)}>{t("openFile")}</button>
            <button onClick={() => onReveal(task.id)}>{t("reveal")}</button>
          </>
        )}
        {task.status === "needs_refresh" && <button onClick={() => onRefresh(task.id)}>{t("refreshUrl")}</button>}
        {(task.status === "failed" || task.status === "needs_refresh" || task.status === "completed") && (
          <button onClick={() => onRestart(task.id)} title={t("redownloadHint")}>
            {t("redownload")}
          </button>
        )}
      </div>
      <SegmentBar
        segments={progress?.segments ?? []}
        total={progress?.total ?? total}
        done={task.status === "completed"}
      />
      <dl className="grid">
        <dt>{t("address")}</dt>
        <dd className="ellipsis" title={task.url}>{task.url}</dd>
        <dt>{t("saveFolder")}</dt>
        <dd className="ellipsis">{task.target ?? task.dir}</dd>
        <dt>{t("downloadedOf")}</dt>
        <dd>
          {formatBytes(row.downloaded)} / {formatBytes(row.total)} {row.speed > 0 && `· ${formatSpeed(row.speed)}`}
        </dd>
        <dt>{t("segments")}</dt>
        <dd>
          {progress ? `${progress.active_connections} / ${task.connections}` : task.connections}
          {task.resumable === false && ` · ${t("notResumable")}`}
        </dd>
        {progress && progress.parts_total > 0 && (
          <>
            <dt>{t("mediaParts")}</dt>
            <dd>
              {progress.parts_done} / {progress.parts_total}
            </dd>
          </>
        )}
        {task.error && (
          <>
            <dt>{t("error")}</dt>
            <dd className="error">{task.error}</dd>
          </>
        )}
        <dt>{t("speedLimit")}</dt>
        <dd>
          <input
            className="small"
            placeholder={task.rate_limit ? formatSpeed(task.rate_limit) : t("unlimited")}
            value={limit}
            onChange={(e) => setLimit(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                const bps = limit.trim() === "" ? 0 : parseRate(limit);
                if (bps != null) {
                  onRateLimit(task.id, bps);
                  setLimit("");
                }
              }
            }}
          />
        </dd>
      </dl>
    </section>
  );
}
