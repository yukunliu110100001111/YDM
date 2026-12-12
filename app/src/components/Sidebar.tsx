import { useState } from "react";
import type { Category, QueueInfo, TaskInfo } from "../api";
import type { View } from "../format";
import { categoryLabel, useT } from "../i18n";
import Icon, { categoryIcon, type IconName } from "./Icon";

interface Props {
  tasks: TaskInfo[];
  categories: Category[];
  queues: QueueInfo[];
  view: View;
  onView(v: View): void;
  onNewQueue(name: string): void;
}

const same = (a: View, b: View) => JSON.stringify(a) === JSON.stringify(b);

/**
 * Source list. On macOS the window shows the system sidebar material
 * (vibrancy) through this transparent column; the top strip leaves room for
 * the traffic-light buttons and drags the window.
 */
export default function Sidebar({ tasks, categories, queues, view, onView, onNewQueue }: Props) {
  const t = useT();
  const [naming, setNaming] = useState(false);
  const [name, setName] = useState("");
  const count = (f: (x: TaskInfo) => boolean) => tasks.filter(f).length;
  const item = (v: View, icon: IconName, label: string, n: number) => {
    const active = same(v, view);
    return (
      <li key={JSON.stringify(v)}>
        <button
          className={`source ${active ? "active" : ""}`}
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
      <div className="sidebar-titlebar" data-tauri-drag-region="deep" />
      <ul>
        {item({ kind: "all" }, "tray", t("all"), tasks.length)}
        {item(
          { kind: "unfinished" },
          "arrowDownCircle",
          t("unfinished"),
          count((x) => x.status !== "completed"),
        )}
        {item(
          { kind: "finished" },
          "checkCircle",
          t("finished"),
          count((x) => x.status === "completed"),
        )}
      </ul>
      <h4>{t("categories")}</h4>
      <ul>
        {categories.map((c) =>
          item(
            { kind: "category", id: c.id },
            categoryIcon(c.id),
            categoryLabel(t, c.id, c.name),
            count((x) => x.category === c.id),
          ),
        )}
        {item(
          { kind: "category", id: "other" },
          "folder",
          t("other"),
          count((x) => x.category === "other"),
        )}
      </ul>
      <h4>{t("queues")}</h4>
      <ul>
        {queues.map((q) =>
          item(
            { kind: "queue", id: q.id },
            "list",
            q.name,
            count((x) => x.queue === q.id),
          ),
        )}
        <li>
          {naming ? (
            <div className="source editing">
              <Icon name="list" size={16} />
              <input
                autoFocus
                placeholder={t("queueName")}
                value={name}
                onChange={(e) => setName(e.target.value)}
                onBlur={() => setNaming(false)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && name.trim()) {
                    onNewQueue(name.trim());
                    setName("");
                    setNaming(false);
                  } else if (e.key === "Escape") {
                    setNaming(false);
                  }
                }}
              />
            </div>
          ) : (
            <button className="source muted" onClick={() => setNaming(true)}>
              <Icon name="plusCircle" size={16} />
              <span className="label">{t("newQueue")}</span>
            </button>
          )}
        </li>
      </ul>
    </nav>
  );
}
