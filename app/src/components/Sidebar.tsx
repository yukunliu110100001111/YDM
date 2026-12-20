import { useState } from "react";
import type { Category, QueueInfo, TaskInfo } from "../api";
import { matchesView, type View } from "../format";
import { categoryLabel, useT } from "../i18n";
import Icon, { categoryIcon, type IconName } from "./Icon";

interface Props {
  tasks: TaskInfo[];
  categories: Category[];
  queues: QueueInfo[];
  view: View;
  onView(v: View): void;
  onNewQueue(): void;
}

const same = (a: View, b: View) => JSON.stringify(a) === JSON.stringify(b);

/**
 * Source list. On macOS the window shows the system sidebar material
 * (vibrancy) through this transparent column; the top strip leaves room for
 * the traffic-light buttons and drags the window.
 */
export default function Sidebar({ tasks, categories, queues, view, onView, onNewQueue }: Props) {
  const t = useT();
  const [showCategories, setShowCategories] = useState(true);
  const item = (v: View, icon: IconName, label: string) => {
    const n = tasks.filter(task => matchesView(task, v)).length;
    const active = same(v, view);
    return (
      <li key={JSON.stringify(v)}>
        <button
          className={`source ${v.kind} ${active ? "active" : ""}`}
          aria-current={active || undefined}
          onClick={() => onView(v)}
        >
          <Icon name={icon} size={16} />
          <span className="label">{label}</span>
          {n > 0 && <span className="badge">{n}</span>}
        </button>
      </li>
    );
  };
  return (
    <nav className="sidebar">
      <div className="sidebar-titlebar" data-tauri-drag-region="deep">
        <span className="brand"><Icon name="arrowDown" size={20} /></span>YDM
      </div>
      <ul>
        {item({ kind: "all" }, "tray", t("all"))}
        {item({ kind: "downloading" }, "arrowDownCircle", t("downloading"))}
        {item({ kind: "attention" }, "warning", t("attention"))}
        {item({ kind: "finished" }, "checkCircle", t("finished"))}
        {item({ kind: "unfinished" }, "clock", t("unfinished"))}
      </ul>
      <h4>{t("queues")}</h4>
      <ul>
        {queues.map((q) => item({ kind: "queue", id: q.id }, "list", q.name))}
        <li>
          <button className="source muted" onClick={onNewQueue}>
            <Icon name="plusCircle" size={16} />
            <span className="label">{t("newQueue")}</span>
          </button>
        </li>
      </ul>
      <h4><button className="category-toggle" aria-expanded={showCategories}
        onClick={() => setShowCategories(!showCategories)}>
        {t("categories")}<Icon name={showCategories ? "chevronUp" : "chevronDown"} size={14} />
      </button></h4>
      <ul hidden={!showCategories}>
        {categories.map((c) =>
          item({ kind: "category", id: c.id }, categoryIcon(c.id), categoryLabel(t, c.id, c.name)),
        )}
        {!categories.some(c => c.id === "other") && item({ kind: "category", id: "other" }, "folder", t("other"))}
      </ul>
    </nav>
  );
}
