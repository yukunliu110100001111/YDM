import { useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import type { TaskProgress } from "../api";
import {
  formatBytes,
  formatDate,
  formatDuration,
  formatSpeed,
  percentLabel,
  rangeIds,
  type EmptyKind,
  type Row,
  type SortKey,
} from "../format";
import { useT, type Key } from "../i18n";
import Icon, { categoryIcon, statusIcon } from "./Icon";

interface Props {
  rows: Row[];
  progress: Map<number, TaskProgress>;
  selected: Set<number>;
  onSelect(s: Set<number>): void;
  sort: { key: SortKey; asc: boolean };
  onSort(s: { key: SortKey; asc: boolean }): void;
  reorderQueue: number | null;
  onReorder(id: number, index: number): void;
  onOpen(r: Row): void;
  /** Message to show instead of rows. */
  empty: EmptyKind;
  query: string;
  onAdd(): void;
}

// Default widths fit the default 1120 px window; the name column also
// takes any spare width.
const COLUMNS: { key: SortKey; label: Key; width: number }[] = [
  { key: "name", label: "name", width: 250 },
  { key: "size", label: "size", width: 70 },
  { key: "progress", label: "progress", width: 140 },
  { key: "speed", label: "speed", width: 84 },
  { key: "eta", label: "eta", width: 68 },
  { key: "status", label: "status", width: 126 },
  { key: "added", label: "added", width: 150 },
];
const ROW_INSET = 8;

const ROW_HEIGHT = 24;
const HEAD_HEIGHT = 28;
/** Gap between the header and the first row. */
const LIST_GAP = 4;
const NUMERIC = new Set<SortKey>(["size", "speed", "eta"]);

function loadWidths(): number[] {
  try {
    const w = JSON.parse(localStorage.getItem("ydm.columns") ?? "null");
    if (Array.isArray(w) && w.length === COLUMNS.length) return w;
  } catch {
    /* ignore */
  }
  return COLUMNS.map((c) => c.width);
}

export default function TaskTable(p: Props) {
  const t = useT();
  const parent = useRef<HTMLDivElement>(null);
  const [widths, setWidths] = useState(loadWidths);
  const [anchorId, setAnchorId] = useState<number | null>(null);
  const [dragId, setDragId] = useState<number | null>(null);
  const virt = useVirtualizer({
    count: p.rows.length,
    getScrollElement: () => parent.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12,
    // Rows start below the sticky header inside the same scroller.
    scrollMargin: HEAD_HEIGHT + LIST_GAP,
  });
  const template = widths.map((w, i) => (i === 0 ? `minmax(${w}px, 1fr)` : `${w}px`)).join(" ");
  const minWidth = widths.reduce((a, b) => a + b, 0) + 2 * ROW_INSET;

  const startResize = (i: number, e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const x0 = e.clientX;
    const w0 = widths[i];
    const move = (ev: MouseEvent) => {
      setWidths((ws) => {
        const next = [...ws];
        next[i] = Math.max(50, w0 + ev.clientX - x0);
        localStorage.setItem("ydm.columns", JSON.stringify(next));
        return next;
      });
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  const click = (e: React.MouseEvent, id: number) => {
    const next = new Set(e.metaKey || e.ctrlKey ? p.selected : []);
    if (e.shiftKey) {
      const anchor = anchorId != null && p.selected.has(anchorId) ? anchorId : null;
      for (const rowId of rangeIds(p.rows, anchor, id)) next.add(rowId);
      if (anchor == null) setAnchorId(id);
    } else if ((e.metaKey || e.ctrlKey) && p.selected.has(id)) {
      next.delete(id);
    } else {
      next.add(id);
      setAnchorId(id);
    }
    p.onSelect(next);
  };

  return (
    <div className="table">
      <div className="tbody" ref={parent}>
        <div className="thead" style={{ gridTemplateColumns: template, minWidth, height: HEAD_HEIGHT }}>
          {COLUMNS.map((c, i) => (
            <div
              key={c.key}
              className={`th ${p.sort.key === c.key ? "sorted" : ""} ${NUMERIC.has(c.key) ? "num" : ""}`}
              onClick={() => p.onSort({ key: c.key, asc: p.sort.key === c.key ? !p.sort.asc : true })}
            >
              <span className="th-label">{t(c.label)}</span>
              {p.sort.key === c.key && (
                <Icon name={p.sort.asc ? "chevronUp" : "chevronDown"} size={12} className="arrow" />
              )}
              <span className="resizer" onMouseDown={(e) => startResize(i, e)} onClick={(e) => e.stopPropagation()} />
            </div>
          ))}
        </div>
        {p.empty !== "none" && <EmptyState kind={p.empty} query={p.query} onAdd={p.onAdd} />}
        <div className="rows" style={{ height: virt.getTotalSize(), minWidth, marginTop: LIST_GAP }}>
          {virt.getVirtualItems().map((vi) => {
            const r = p.rows[vi.index];
            const id = r.task.id;
            const done = r.task.status === "completed";
            const pct = r.total ? Math.min(100, (r.downloaded / r.total) * 100) : done ? 100 : 0;
            const label = percentLabel(r.downloaded, r.total, done) || (r.downloaded ? formatBytes(r.downloaded) : "");
            const live = p.progress.get(id);
            return (
              <div
                key={id}
                className={`tr ${vi.index % 2 ? "odd" : ""} ${p.selected.has(id) ? "selected" : ""} st-${r.task.status}`}
                style={{
                  gridTemplateColumns: template,
                  transform: `translateY(${vi.start - HEAD_HEIGHT - LIST_GAP}px)`,
                  height: ROW_HEIGHT,
                }}
                onClick={(e) => click(e, id)}
                onDoubleClick={() => p.onOpen(r)}
                draggable={p.reorderQueue != null}
                onDragStart={(e) => {
                  setDragId(id);
                  e.dataTransfer.setData("application/x-ydm-task", String(id));
                }}
                onDragOver={(e) => {
                  if (dragId != null) e.preventDefault();
                }}
                onDrop={(e) => {
                  if (dragId != null) {
                    e.preventDefault();
                    e.stopPropagation();
                    p.onReorder(dragId, vi.index);
                    setDragId(null);
                  }
                }}
                title={r.task.error ?? r.task.url}
              >
                <div className="td name">
                  <Icon name={categoryIcon(r.task.category)} className={`file-icon cat-${r.task.category}`} />
                  <span className="ellipsis">{r.name}</span>
                </div>
                <div className="td num">{formatBytes(r.total)}</div>
                <div className="td">
                  <div className="progress">
                    <div className="track">
                      <div className="fill" style={{ width: `${pct}%` }} />
                    </div>
                    <span className="pct">{label}</span>
                  </div>
                </div>
                <div className="td num">{formatSpeed(r.speed)}</div>
                <div className="td num muted">{live ? formatDuration(r.eta) : ""}</div>
                <div className="td status">
                  <Icon name={statusIcon(r.task.status)} size={14} className="status-icon" />
                  <span className="ellipsis">{t(r.task.status as Key)}</span>
                </div>
                <div className="td muted num">{formatDate(r.task.created_at)}</div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

function EmptyState({ kind, query, onAdd }: { kind: EmptyKind; query: string; onAdd(): void }) {
  const t = useT();
  if (kind === "noTasks") {
    return (
      <div className="empty-state">
        <div className="empty-icon">
          <Icon name="arrowDown" size={30} />
        </div>
        <h2>{t("emptyTitle")}</h2>
        <p>{t("emptyHint")}</p>
        <button className="primary" onClick={onAdd}>
          {t("add")}
        </button>
      </div>
    );
  }
  return (
    <div className="empty-state">
      <h2>{t(kind === "noResults" ? "noResults" : "emptyView")}</h2>
      <p>{kind === "noResults" ? t("noResultsHint").replace("{q}", query.trim()) : t("emptyViewHint")}</p>
    </div>
  );
}
