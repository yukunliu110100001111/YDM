import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  api,
  type Capture,
  type PowerCountdown,
  type QueueInfo,
  type Settings,
  type TaskInfo,
  type TaskProgress,
} from "./api";
import {
  SpeedTracker,
  displayName,
  emptyKind,
  extractUrls,
  formatSpeed,
  matchesSearch,
  matchesView,
  sortRows,
  summarize,
  visibleSelection,
  type Row,
  type SortKey,
  type View,
} from "./format";
import { I18nContext, resolveLang, translator, viewLabel } from "./i18n";
import Icon from "./components/Icon";
import Sidebar from "./components/Sidebar";
import Toolbar, { SEARCH_ID } from "./components/Toolbar";
import TaskTable from "./components/TaskTable";
import DetailPanel from "./components/DetailPanel";
import NewTaskDialog from "./components/NewTaskDialog";
import SettingsDialog from "./components/SettingsDialog";
import GrabDialog from "./components/GrabDialog";
import { ConfirmRemoveDialog, RefreshDialog } from "./components/SmallDialogs";

type Dialog =
  | { kind: "none" }
  | { kind: "new"; urls: string[]; capture?: Capture }
  | { kind: "settings" }
  | { kind: "grab" }
  | { kind: "remove"; tasks: TaskInfo[] }
  | { kind: "refresh"; id: number };

export default function App() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [tasks, setTasks] = useState<TaskInfo[]>([]);
  const [queues, setQueues] = useState<QueueInfo[]>([]);
  const [progress, setProgress] = useState<Map<number, TaskProgress>>(new Map());
  const [speeds, setSpeeds] = useState<Map<number, number>>(new Map());
  const [view, setView] = useState<View>({ kind: "all" });
  const [search, setSearch] = useState("");
  const [selection, setSelected] = useState<Set<number>>(new Set());
  const [sort, setSort] = useState<{ key: SortKey; asc: boolean }>({ key: "added", asc: false });
  const [dialog, setDialog] = useState<Dialog>({ kind: "none" });
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [captures, setCaptures] = useState<Capture[]>([]);
  const [power, setPower] = useState<{ action: PowerCountdown["action"]; until: number } | null>(null);
  const [now, setNow] = useState(Date.now());
  const [update, setUpdate] = useState<string | null>(null);
  const tracker = useRef(new SpeedTracker());

  const t = useMemo(() => translator(resolveLang(settings?.language ?? "")), [settings?.language]);

  const report = useCallback((e: unknown) => setError(String(e)), []);
  const reload = useCallback(() => {
    api.getTasks().then(setTasks).catch(report);
    api.getQueues().then(setQueues).catch(report);
  }, [report]);

  useEffect(() => {
    api.getSettings().then(setSettings).catch(report);
    reload();
    const un = api.onTaskEvent(() => reload());
    // Browser captures queue up in the app until the window shows them.
    const fetchCaptures = () =>
      api
        .takeCaptures()
        .then((c) => c.length && setCaptures((old) => [...old, ...c]))
        .catch(() => {});
    fetchCaptures();
    const unCap = api.onCapture(fetchCaptures);
    const unUpdate = api.onUpdateAvailable((u) => setUpdate(u.version));
    const unPower = api.onPowerCountdown((c) =>
      setPower(c ? { action: c.action, until: Date.now() + c.seconds * 1000 } : null),
    );
    return () => {
      un.then((f) => f());
      unCap.then((f) => f());
      unPower.then((fs) => fs.forEach((f) => f()));
      unUpdate.then((f) => f());
    };
  }, [reload, report]);

  // Show the next captured download once no other dialog is open.
  useEffect(() => {
    if (dialog.kind === "none" && captures.length > 0 && settings) {
      const [next, ...rest] = captures;
      setCaptures(rest);
      setDialog({ kind: "new", urls: [next.url], capture: next });
    }
  }, [dialog.kind, captures, settings]);

  // Tick the "sleep/shut down in N s" countdown.
  useEffect(() => {
    if (!power) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [power]);

  // Poll live progress: twice a second while downloading, slowly when idle
  // (keeps idle CPU low, SPEC §8).
  const busy = tasks.some((x) => x.status === "downloading");
  useEffect(() => {
    const timer = setInterval(() => {
      api
        .getProgress()
        .then((list) => {
          setProgress(new Map(list.map((p) => [p.id, p])));
          setSpeeds(tracker.current.update(list));
        })
        .catch(() => {});
    }, busy ? 500 : 3000);
    return () => clearInterval(timer);
  }, [busy]);

  // Theme.
  useEffect(() => {
    const a = settings?.appearance ?? "system";
    if (a === "system") document.documentElement.removeAttribute("data-theme");
    else document.documentElement.setAttribute("data-theme", a);
  }, [settings?.appearance]);

  // Inactive windows show grey selections, like AppKit.
  useEffect(() => {
    const root = document.documentElement;
    const on = () => root.classList.remove("inactive");
    const off = () => root.classList.add("inactive");
    window.addEventListener("focus", on);
    window.addEventListener("blur", off);
    return () => {
      window.removeEventListener("focus", on);
      window.removeEventListener("blur", off);
    };
  }, []);

  const viewTasks = useMemo(() => tasks.filter((x) => matchesView(x, view)), [tasks, view]);
  const rows: Row[] = useMemo(() => {
    const list = viewTasks
      .map((task) => {
        const p = progress.get(task.id);
        const downloaded = p?.downloaded ?? task.downloaded;
        const total = p?.total ?? task.size;
        const speed = speeds.get(task.id) ?? 0;
        const eta = total != null && speed > 0 ? (total - downloaded) / speed : Infinity;
        return { task, name: displayName(task), downloaded, total, speed, eta };
      })
      .filter((r) => matchesSearch(r.name, r.task.url, search));
    return sortRows(list, sort.key, sort.asc);
  }, [viewTasks, progress, speeds, sort, search]);

  const selected = visibleSelection(rows, selection);
  const selectedIds = [...selected];
  const current = selectedIds.length === 1 ? rows.find((r) => r.task.id === selectedIds[0]) : undefined;
  // A task can leave a filtered list while its removal is being confirmed.
  // Never apply an old confirmation to a changed selection, even for one render.
  const staleRemoval = dialog.kind === "remove" && (
    dialog.tasks.length !== selected.size || dialog.tasks.some((task) => !selected.has(task.id))
  );
  useEffect(() => {
    if (selected !== selection) setSelected(selected);
    if (staleRemoval) setDialog({ kind: "none" });
  }, [selected, selection, staleRemoval]);

  const summary = summarize(viewTasks, speeds);
  const subtitle = [
    summary.total === 1 ? t("countTasksOne") : t("countTasks").replace("{n}", String(summary.total)),
    summary.active > 0 ? t("countActive").replace("{n}", String(summary.active)) : "",
    formatSpeed(summary.speed),
  ]
    .filter(Boolean)
    .join(" · ");

  const act = (f: () => Promise<unknown>) => f().then(reload).catch(report);
  const pauseSel = () => act(() => Promise.all(selectedIds.map(api.pauseTask)));
  const resumeSel = () => act(() => Promise.all(selectedIds.map(api.resumeTask)));
  const removeSel = () => {
    if (selected.size) {
      setDialog({ kind: "remove", tasks: rows.filter((r) => selected.has(r.task.id)).map((r) => r.task) });
    }
  };

  const openNew = (urls: string[] = []) => setDialog({ kind: "new", urls });

  // Keyboard shortcuts.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (dialog.kind !== "none") {
        if (e.key === "Escape") setDialog({ kind: "none" });
        return;
      }
      const target = e.target as HTMLElement;
      if (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.tagName === "SELECT") return;
      // A focused button handles its own Space/Return.
      if (target.tagName === "BUTTON" && (e.key === " " || e.key === "Enter")) return;
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key === "f") {
        e.preventDefault();
        document.getElementById(SEARCH_ID)?.focus();
      } else if (mod && e.key === "n") {
        e.preventDefault();
        openNew();
      } else if (mod && e.key === ",") {
        e.preventDefault();
        setDialog({ kind: "settings" });
      } else if (mod && e.key === "a") {
        e.preventDefault();
        setSelected(new Set(rows.map((r) => r.task.id)));
      } else if (mod && e.key === "v") {
        navigator.clipboard
          ?.readText()
          .then((txt) => {
            const urls = extractUrls(txt);
            if (urls.length) openNew(urls);
          })
          .catch(() => {});
      } else if (e.key === "Delete" || (mod && e.key === "Backspace")) {
        removeSel();
      } else if (e.key === " ") {
        e.preventDefault();
        const anyRunning = selectedIds.some((id) => {
          const s = tasks.find((x) => x.id === id)?.status;
          return s === "downloading" || s === "queued";
        });
        if (anyRunning) pauseSel();
        else resumeSel();
      } else if (e.key === "Enter" && current) {
        if (current.task.status === "completed") act(() => api.openFile(current.task.id));
      } else if (mod && e.key === "r" && current) {
        e.preventDefault();
        act(() => api.revealFile(current.task.id));
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  // Drag links onto the window.
  const onDrop = (e: React.DragEvent) => {
    e.preventDefault();
    setDragging(false);
    const text = e.dataTransfer.getData("text/uri-list") || e.dataTransfer.getData("text/plain");
    const urls = extractUrls(text);
    if (urls.length) openNew(urls);
  };

  if (!settings) return <div className="loading">YDM</div>;

  return (
    <I18nContext.Provider value={t}>
      <div
        className={`app ${dragging ? "dragging" : ""}`}
        onDragOver={(e) => {
          if ([...e.dataTransfer.types].some((x) => x === "text/uri-list" || x === "text/plain")) {
            e.preventDefault();
            setDragging(true);
          }
        }}
        onDragLeave={(e) => {
          if (e.currentTarget === e.target) setDragging(false);
        }}
        onDrop={onDrop}
      >
        <Sidebar
          tasks={tasks}
          categories={settings.categories}
          queues={queues}
          view={view}
          onView={(v) => {
            setView(v);
            setSearch("");
          }}
          onNewQueue={(name) => act(() => api.createQueue(name, 3))}
        />
        <div className="main">
          <Toolbar
            title={viewLabel(t, view, settings.categories, queues)}
            subtitle={subtitle}
            search={search}
            onSearch={setSearch}
            canPause={selectedIds.length > 0}
            canResume={selectedIds.length > 0}
            canRemove={selectedIds.length > 0}
            onAdd={() => openNew()}
            onPause={pauseSel}
            onResume={resumeSel}
            onRemove={removeSel}
            onPauseAll={() => act(api.pauseAll)}
            onResumeAll={() => act(api.resumeAll)}
            onSettings={() => setDialog({ kind: "settings" })}
            onGrab={() => setDialog({ kind: "grab" })}
          />
          {update && (
            <div className="banner info" role="status">
              <Icon name="arrowDownCircle" size={16} />
              <span className="grow">{t("updateAvailable").replace("{v}", update)}</span>
              <button
                className="primary"
                onClick={() => {
                  setUpdate(null);
                  act(api.installUpdate);
                }}
              >
                {t("installUpdate")}
              </button>
              <button className="tool small" aria-label={t("close")} title={t("close")} onClick={() => setUpdate(null)}>
                <Icon name="xmark" size={14} />
              </button>
            </div>
          )}
          {power && (
            <div className="banner warn" role="alert">
              <Icon name="clock" size={16} />
              <span className="grow">
                {t("powerCountdown")
                  .replace(
                    "{action}",
                    t(
                      power.action === "sleep"
                        ? "doneSleep"
                        : power.action === "shutdown"
                          ? "doneShutdown"
                          : "doneQuit",
                    ),
                  )
                  .replace("{s}", String(Math.max(0, Math.ceil((power.until - now) / 1000))))}
              </span>
              <button
                onClick={() => {
                  setPower(null);
                  act(api.cancelPowerAction);
                }}
              >
                {t("cancelAction")}
              </button>
            </div>
          )}
          <div className="content">
            <TaskTable
              empty={emptyKind(tasks.length, rows.length, search)}
              query={search}
              onAdd={() => openNew()}
              rows={rows}
              progress={progress}
              selected={selected}
              onSelect={setSelected}
              sort={sort}
              onSort={setSort}
              reorderQueue={view.kind === "queue" ? view.id : null}
              onReorder={(id, index) => view.kind === "queue" && act(() => api.moveTask(id, view.id, index))}
              onOpen={(r) =>
                r.task.status === "completed"
                  ? act(() => api.openFile(r.task.id))
                  : r.task.status === "needs_refresh"
                    ? setDialog({ kind: "refresh", id: r.task.id })
                    : undefined
              }
            />
            {rows.length > 0 && (
              <DetailPanel
                row={current}
                progress={current ? progress.get(current.task.id) : undefined}
                onOpen={(id) => act(() => api.openFile(id))}
                onReveal={(id) => act(() => api.revealFile(id))}
                onRefresh={(id) => setDialog({ kind: "refresh", id })}
                onRestart={(id) => act(() => api.restartTask(id))}
                onRateLimit={(id, bps) => act(() => api.setTaskRateLimit(id, bps))}
              />
            )}
          </div>
        </div>
        {error && (
          <div className="toast" role="alert" onClick={() => setError(null)}>
            {t("error")}: {error}
          </div>
        )}
        {dragging && <div className="drop-overlay">{t("dropHint")}</div>}
        {dialog.kind === "new" && (
          <NewTaskDialog
            urls={dialog.urls}
            capture={dialog.capture}
            tasks={tasks}
            settings={settings}
            queues={queues}
            onClose={() => setDialog({ kind: "none" })}
            onAdded={() => {
              setDialog({ kind: "none" });
              reload();
            }}
            onRefresh={(id, url, headers) => {
              setDialog({ kind: "none" });
              act(() => api.refreshTaskUrl(id, url, headers));
            }}
          />
        )}
        {dialog.kind === "settings" && (
          <SettingsDialog
            settings={settings}
            queues={queues}
            onClose={() => setDialog({ kind: "none" })}
            onSaved={(s) => {
              setSettings(s);
              setDialog({ kind: "none" });
            }}
          />
        )}
        {dialog.kind === "grab" && (
          <GrabDialog
            settings={settings}
            queues={queues}
            onClose={() => setDialog({ kind: "none" })}
            onAdded={() => {
              setDialog({ kind: "none" });
              reload();
            }}
          />
        )}
        {dialog.kind === "remove" && !staleRemoval && (
          <ConfirmRemoveDialog
            tasks={dialog.tasks}
            onCancel={() => setDialog({ kind: "none" })}
            onConfirm={(deleteFile) => {
              const reviewed = dialog.tasks;
              setDialog({ kind: "none" });
              setSelected(new Set());
              act(() => Promise.all(reviewed.map((task) =>
                api.removeTask(task.id, deleteFile && task.status === "completed"),
              )));
            }}
          />
        )}
        {dialog.kind === "refresh" && (
          <RefreshDialog
            onCancel={() => setDialog({ kind: "none" })}
            onConfirm={(url) => {
              const id = dialog.id;
              setDialog({ kind: "none" });
              act(() => api.refreshTaskUrl(id, url));
            }}
          />
        )}
      </div>
    </I18nContext.Provider>
  );
}
