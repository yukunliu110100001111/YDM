import { useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import type { TaskProgress } from "../api";
import { formatBytes, formatDate, formatDuration, formatSpeed, type Row, type SortKey } from "../format";
import { useT, type Key } from "../i18n";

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
}

const COLUMNS: { key: SortKey; label: Key; width: number }[] = [
  { key: "name", label: "name", width: 320 },
  { key: "size", label: "size", width: 90 },
  { key: "progress", label: "progress", width: 150 },
  { key: "speed", label: "speed", width: 100 },
  { key: "eta", label: "eta", width: 90 },
  { key: "status", label: "status", width: 110 },
  { key: "added", label: "added", width: 140 },
];

const ROW_HEIGHT = 28;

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
  const [anchor, setAnchor] = useState<number | null>(null);
  const [dragId, setDragId] = useState<number | null>(null);
  const virt = useVirtualizer({
    count: p.rows.length,
    getScrollElement: () => parent.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12,
  });
  const template = widths.map((w) => `${w}px`).join(" ");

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

  const click = (e: React.MouseEvent, index: number, id: number) => {
    const next = new Set(e.metaKey || e.ctrlKey ? p.selected : []);
    if (e.shiftKey && anchor != null) {
      const [a, b] = [Math.min(anchor, index), Math.max(anchor, index)];
      for (let i = a; i <= b; i++) next.add(p.rows[i].task.id);
    } else if ((e.metaKey || e.ctrlKey) && p.selected.has(id)) {
      next.delete(id);
    } else {
      next.add(id);
      setAnchor(index);
    }
    p.onSelect(next);
  };

  return (
    <div className="table">
      <div className="thead" style={{ gridTemplateColumns: template }}>
        {COLUMNS.map((c, i) => (
          <div
            key={c.key}
            className="th"
            onClick={() => p.onSort({ key: c.key, asc: p.sort.key === c.key ? !p.sort.asc : true })}
          >
            {t(c.label)}
            {p.sort.key === c.key && <span className="arrow">{p.sort.asc ? "▲" : "▼"}</span>}
            <span className="resizer" onMouseDown={(e) => startResize(i, e)} onClick={(e) => e.stopPropagation()} />
          </div>
        ))}
      </div>
      <div className="tbody" ref={parent}>
        <div style={{ height: virt.getTotalSize(), position: "relative" }}>
          {virt.getVirtualItems().map((vi) => {
            const r = p.rows[vi.index];
            const id = r.task.id;
            const pct = r.total ? Math.min(100, (r.downloaded / r.total) * 100) : r.task.status === "completed" ? 100 : 0;
            const live = p.progress.get(id);
            return (
              <div
                key={id}
                className={`tr ${p.selected.has(id) ? "selected" : ""} st-${r.task.status}`}
                style={{ gridTemplateColumns: template, transform: `translateY(${vi.start}px)`, height: ROW_HEIGHT }}
                onClick={(e) => click(e, vi.index, id)}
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
                <div className="td name">{r.name}</div>
                <div className="td num">{formatBytes(r.total)}</div>
                <div className="td">
                  <div className="bar">
                    <div className="fill" style={{ width: `${pct}%` }} />
                    <span>{r.total ? `${pct.toFixed(1)}%` : r.downloaded ? formatBytes(r.downloaded) : ""}</span>
                  </div>
                </div>
                <div className="td num">{formatSpeed(r.speed)}</div>
                <div className="td num">{live ? formatDuration(r.eta) : ""}</div>
                <div className="td">{t(r.task.status as Key)}</div>
                <div className="td muted">{formatDate(r.task.created_at)}</div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
