import { useState } from "react";
import type { Category, QueueInfo, TaskInfo } from "../api";
import type { View } from "../format";
import { categoryLabel, useT } from "../i18n";

interface Props {
  tasks: TaskInfo[];
  categories: Category[];
  queues: QueueInfo[];
  view: View;
  onView(v: View): void;
  onNewQueue(name: string): void;
}

const same = (a: View, b: View) => JSON.stringify(a) === JSON.stringify(b);

export default function Sidebar({ tasks, categories, queues, view, onView, onNewQueue }: Props) {
  const t = useT();
  const [naming, setNaming] = useState(false);
  const [name, setName] = useState("");
  const count = (f: (x: TaskInfo) => boolean) => tasks.filter(f).length;
  const item = (v: View, label: string, n: number) => (
    <li key={JSON.stringify(v)} className={same(v, view) ? "active" : ""} onClick={() => onView(v)}>
      <span>{label}</span>
      {n > 0 && <span className="badge">{n}</span>}
    </li>
  );
  return (
    <nav className="sidebar">
      <ul>
        {item({ kind: "all" }, t("all"), tasks.length)}
        {item({ kind: "unfinished" }, t("unfinished"), count((x) => x.status !== "completed"))}
        {item({ kind: "finished" }, t("finished"), count((x) => x.status === "completed"))}
      </ul>
      <h4>{t("categories")}</h4>
      <ul>
        {categories.map((c) =>
          item({ kind: "category", id: c.id }, categoryLabel(t, c.id, c.name), count((x) => x.category === c.id)),
        )}
        {item({ kind: "category", id: "other" }, t("other"), count((x) => x.category === "other"))}
      </ul>
      <h4>{t("queues")}</h4>
      <ul>
        {queues.map((q) => item({ kind: "queue", id: q.id }, q.name, count((x) => x.queue === q.id)))}
        <li className="muted" onClick={() => setNaming(true)}>
          {naming ? (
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
                }
              }}
            />
          ) : (
            t("newQueue")
          )}
        </li>
      </ul>
    </nav>
  );
}
