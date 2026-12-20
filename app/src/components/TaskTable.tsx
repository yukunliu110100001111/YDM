import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import type { TaskProgress } from "../api";
import {
  formatBytes,
  formatDate,
  formatDuration,
  formatSpeed,
  percentLabel,
  rangeIds,
  queueAnchor,
  sourceHost,
  type EmptyKind,
  type Row,
  type SortKey,
} from "../format";
import { useT, type Key } from "../i18n";
import Icon, { statusIcon } from "./Icon";

interface Props {
  rows: Row[];
  compact: boolean;
  progress: Map<number, TaskProgress>;
  selected: Set<number>;
  onSelect(s: Set<number>): void;
  sort: { key: SortKey; asc: boolean };
  onSort(s: { key: SortKey; asc: boolean }): void;
  reorder: boolean;
  busy: boolean;
  onReorder(id: number, before: number | null): void;
  onOpen(r: Row): void;
  /** Message to show instead of rows. */
  empty: EmptyKind;
  query: string;
  onAdd(): void;
}

// Default widths fit the default 1120 px window; the name column also
// takes any spare width.
const COLUMNS: { key: SortKey; label: Key; width: number }[] = [
  { key: "name", label: "name", width: 190 },
  { key: "size", label: "size", width: 84 },
  { key: "progress", label: "progress", width: 168 },
  { key: "speed", label: "speed", width: 95 },
  { key: "eta", label: "eta", width: 78 },
  { key: "status", label: "status", width: 128 },
  { key: "added", label: "added", width: 138 },
];
const ROW_INSET = 8;

const HEAD_HEIGHT = 34;
const NUMERIC = new Set<SortKey>(["size", "speed", "eta"]);

function loadWidths(): number[] {
  try {
    const w = JSON.parse(localStorage.getItem("ydm.columns") ?? "null");
    if (Array.isArray(w) && w.length === COLUMNS.length && w.every(n => Number.isFinite(n) && n >= 50)) return w;
  } catch {
    /* ignore */
  }
  return COLUMNS.map((c) => c.width);
}

export default function TaskTable(p: Props) {
  const t = useT();
  const rowHeight = p.compact ? 32 : 54;
  const cursor = useRef<number | null>(null);
  const parent = useRef<HTMLDivElement>(null);
  const [widths, setWidths] = useState(loadWidths);
  const [anchorId, setAnchorId] = useState<number | null>(null);
  const [dragId, setDragId] = useState<number | null>(null);
  const virt = useVirtualizer({
    count: p.rows.length,
    getScrollElement: () => parent.current,
    estimateSize: () => rowHeight,
    overscan: 12,
    scrollPaddingStart: HEAD_HEIGHT,
    // Rows start below the sticky header inside the same scroller.
    scrollMargin: HEAD_HEIGHT,
  });
  useEffect(() => { virt.measure(); }, [rowHeight, virt]);
  const [windowWidth, setWindowWidth] = useState(window.innerWidth);
  useEffect(() => {
    const resize = () => setWindowWidth(window.innerWidth);
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);
  const added = windowWidth >= (p.reorder ? 1210 : 1100);
  const eta = windowWidth >= (p.reorder ? 1050 : 980);
  const speed = windowWidth >= (p.reorder ? 970 : 910);
  const columns = COLUMNS.map((c, i) => ({ ...c, i })).filter(c =>
    (added || c.key !== "added") && (eta || c.key !== "eta") && (speed || c.key !== "speed"),
  );
  const sizes = columns.map(c => widths[c.i]);
  if (p.reorder) sizes.push(72);
  const template = sizes.map((w, i) => (i === 0 ? `minmax(${w}px, 1fr)` : `${w}px`)).join(" ");
  const minWidth = sizes.reduce((a, b) => a + b, 0) + 2 * ROW_INSET;
  const move = (from: number, to: number) => {
    if (!p.reorder || p.busy) return;
    const before = queueAnchor(p.rows, from, to);
    if (before !== undefined) p.onReorder(p.rows[from].task.id, before);
  };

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
    parent.current?.focus({ preventScroll: true });
    cursor.current = id;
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

  const navigate = (e: React.KeyboardEvent) => {
    if (e.target !== parent.current || !p.rows.length || !["ArrowUp", "ArrowDown", "Home", "End"].includes(e.key)) return;
    e.preventDefault();
    let index = p.rows.findIndex(r => r.task.id === cursor.current && p.selected.has(r.task.id));
    if (index < 0) index = p.rows.findIndex(r => p.selected.has(r.task.id));
    const next = e.key === "Home" ? 0 : e.key === "End" ? p.rows.length - 1
      : Math.max(0, Math.min(p.rows.length - 1, index + (e.key === "ArrowUp" ? -1 : 1)));
    const id = p.rows[next].task.id;
    cursor.current = id;
    if (e.shiftKey && anchorId != null && p.selected.has(anchorId)) {
      p.onSelect(new Set(rangeIds(p.rows, anchorId, id)));
    } else {
      setAnchorId(id);
      p.onSelect(new Set([id]));
    }
    virt.scrollToIndex(next, { align: "auto" });
  };

  return (
    <div className={p.compact ? "table compact" : "table"}>
      <div className="tbody" ref={parent} tabIndex={0} onKeyDown={navigate}>
        <div className="thead" style={{ gridTemplateColumns: template, minWidth, height: HEAD_HEIGHT }}>
          {columns.map((c) => (
            <button type="button"
              key={c.key}
              className={`th ${p.sort.key === c.key ? "sorted" : ""} ${NUMERIC.has(c.key) ? "num" : ""}`}
              onClick={() => p.onSort({ key: c.key, asc: p.sort.key === c.key ? !p.sort.asc : true })}
            >
              <span className="th-label">{t(c.label)}</span>
              {p.sort.key === c.key && (
                <Icon name={p.sort.asc ? "chevronUp" : "chevronDown"} size={12} className="arrow" />
              )}
              <span className="resizer" onMouseDown={(e) => startResize(c.i, e)} onClick={(e) => e.stopPropagation()} />
            </button>
          ))}
          {p.reorder && <div className="th order-label">{t("position")}</div>}
        </div>
        {p.empty !== "none" && <EmptyState kind={p.empty} query={p.query} onAdd={p.onAdd} />}
        <div className="rows" style={{ height: virt.getTotalSize(), minWidth }}>
          {virt.getVirtualItems().map((vi) => {
            const r = p.rows[vi.index];
            const id = r.task.id;
            const done = r.task.status === "completed";
            const pct = done ? 100 : r.total ? Math.min(100, (r.downloaded / r.total) * 100) : 0;
            const label = percentLabel(r.downloaded, r.total, done) || (r.downloaded ? formatBytes(r.downloaded) : "");
            const live = r.task.status === "downloading" && p.progress.get(id);
            const ext = r.name.match(/\.([a-z0-9]{1,4})$/i)?.[1].toUpperCase();
            const waiting = r.task.status === "failed" && r.task.retry_at != null;
            return (
              <div
                key={id}
                className={`tr ${p.selected.has(id) ? "selected" : ""} st-${waiting ? "waiting" : r.task.status}`}
                style={{
                  gridTemplateColumns: template,
                  transform: `translateY(${vi.start - HEAD_HEIGHT}px)`,
                  height: rowHeight,
                }}
                onClick={(e) => click(e, id)}
                onDoubleClick={() => p.onOpen(r)}
                draggable={p.reorder && !p.busy}
                onDragEnd={() => setDragId(null)}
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
                    move(p.rows.findIndex(row => row.task.id === dragId), vi.index);
                    setDragId(null);
                  }
                }}
                title={r.name}
              >
                <div className="td name">
                  {!p.compact && <span className={`file-tile cat-${r.task.category}`} aria-hidden="true">{ext || <Icon name="doc" />}</span>}
                  <span className="filename">
                    <strong className="ellipsis">{r.name}</strong>
                    {!p.compact && <small className="ellipsis">{sourceHost(r.task.url)}
                      {!speed && live && r.speed > 0 && " · " + formatSpeed(r.speed)}
                    </small>}
                  </span>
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
                {speed && <div className="td num">{formatSpeed(r.speed)}</div>}
                {eta && <div className="td num muted">{live ? formatDuration(r.eta) : ""}</div>}
                <div className="td status">
                  <Icon name={waiting ? "clock" : statusIcon(r.task.status)} size={14} className="status-icon" />
                  <span className="ellipsis">{t(waiting ? "waiting" : r.task.status)}</span>
                </div>
                {added && <div className="td muted num">{formatDate(r.task.created_at)}</div>}
                {p.reorder && (
                  <div className="order-buttons" onClick={e => e.stopPropagation()} onDoubleClick={e => e.stopPropagation()}>
                    {([-1, 1] as const).map(delta => (
                      <button key={delta} className="tool" aria-label={t(delta < 0 ? "up" : "down") + " " + r.name}
                        disabled={p.busy || !p.rows[vi.index + delta]} onClick={() => move(vi.index, vi.index + delta)}>
                        <Icon name={delta < 0 ? "chevronUp" : "chevronDown"} size={16} />
                      </button>
                    ))}
                  </div>
                )}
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
