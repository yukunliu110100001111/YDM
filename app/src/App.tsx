import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  api,
  type Capture,
  type PowerCountdown,
  type QueueInfo,
  type Settings,
  type TaskInfo,
} from "./api";
import {
  SpeedTracker,
  canPause,
  canResume,
  displayName,
  emptyKind,
  extractUrls,
  formatSpeed,
  matchesSearch,
  matchesView,
  sortRows,
  summarize,
  visibleSelection,
  type LiveProgress,
  type Row,
  type SortKey,
  type View,
} from "./format";
import { I18nContext, resolveLang, translator, viewLabel } from "./i18n";
import Icon from "./components/Icon";
import Sidebar from "./components/Sidebar";
import Toolbar, { SEARCH_ID } from "./components/Toolbar";
import QueueDialog from "./components/QueueDialog";
import QueueBar from "./components/QueueBar";
import TaskTable from "./components/TaskTable";
import DetailPanel from "./components/DetailPanel";
import NewTaskDialog from "./components/NewTaskDialog";
import SettingsDialog from "./components/SettingsDialog";
import GrabDialog from "./components/GrabDialog";
import { ConfirmRemoveDialog, RefreshDialog, RestartDialog } from "./components/SmallDialogs";

type Dialog =
  | { kind: "none" }
  | { kind: "new"; urls: string[]; capture?: Capture; separateQueue?: number }
  | { kind: "settings" }
  | { kind: "grab" }
  | { kind: "remove"; tasks: TaskInfo[] }
  | { kind: "queue"; queue?: QueueInfo }
  | { kind: "restart"; task: TaskInfo }
  | { kind: "refresh"; task: TaskInfo; url?: string; headers?: [string, string][]; capture?: Capture };

function activeCapture(dialog: Dialog) {
  return dialog.kind === "new" || dialog.kind === "refresh" ? dialog.capture : undefined;
}

export default function App() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [tasks, setTasks] = useState<TaskInfo[]>([]);
  const [compact, setCompact] = useState(() => localStorage.getItem("ydm.compact") === "1");
  const [rawQueues, setQueues] = useState<QueueInfo[]>([]);
  const [progress, setProgress] = useState<Map<number, LiveProgress>>(new Map());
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
  const [queueBusy, setQueueBusy] = useState(false);
  const tracker = useRef(new SpeedTracker());

  const t = useMemo(() => translator(resolveLang(settings?.language ?? "")), [settings?.language]);

  const queues = useMemo(() => rawQueues.map(q =>
    q.id === 1 && q.name === "main" ? { ...q, name: t("defaultQueue") } : q,
  ), [rawQueues, t]);

  const report = useCallback((e: unknown) => setError(String(e)), []);
  const request = activeCapture(dialog);
  const cancelDialog = () => {
    if (request?.request_id) api.cancelCapture(request.request_id).catch(report);
    setDialog({ kind: "none" });
  };
  useEffect(() => {
    if (!request?.request_id || !request.expires_at) return;
    const timer = setTimeout(() => {
      setDialog(current => activeCapture(current)?.request_id === request.request_id ? { kind: "none" } : current);
    }, Math.max(0, request.expires_at - Date.now()));
    return () => clearTimeout(timer);
  }, [request]);
  const revision = useRef(0);
  const reload = useCallback(async () => {
    const current = ++revision.current;
    try {
      const [list, queues] = await Promise.all([api.getTasks(), api.getQueues()]);
      if (current === revision.current) {
        setTasks(list);
        setQueues(queues);
      }
    } catch (e) {
      if (current === revision.current) report(e);
    }
  }, [report]);

  useEffect(() => {
    api.getSettings().then(setSettings).catch(report);
    reload();
    // Batch event bursts (such as queue stop) without starving new updates.
    let pending: ReturnType<typeof setTimeout> | undefined;
    const un = api.onTaskEvent(() => {
      pending ??= setTimeout(() => {
        pending = undefined;
        reload();
      }, 40);
    });
    // Browser captures queue up in the app until the window shows them.
    const fetchCaptures = () =>
      api
        .takeCaptures()
        .then((c) => c.length && setCaptures((old) => [...old, ...c]))
        .catch(() => {});
    const unCap = api.onCapture(fetchCaptures);
    const unEnded = api.onCaptureEnded(id => {
      setCaptures(list => list.filter(item => item.request_id !== id));
      setDialog(current => activeCapture(current)?.request_id === id ? { kind: "none" } : current);
    });
    Promise.all([unCap, unEnded]).then(fetchCaptures).catch(report);
    const unUpdate = api.onUpdateAvailable((u) => setUpdate(u.version));
    const unPower = api.onPowerCountdown((c) =>
      setPower(c ? { action: c.action, until: Date.now() + c.seconds * 1000 } : null),
    );
    return () => {
      clearTimeout(pending);
      un.then((f) => f());
      unCap.then((f) => f());
      unEnded.then((f) => f());
      unPower.then((fs) => fs.forEach((f) => f()));
      unUpdate.then((f) => f());
    };
  }, [reload, report]);

  // Show the next captured download once no other dialog is open.
  useEffect(() => {
    if (dialog.kind === "none" && captures.length > 0 && settings) {
      const [next, ...rest] = captures;
      setCaptures(rest);
      if (next.expires_at && next.expires_at <= Date.now()) return;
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
          const rates = tracker.current;
          setSpeeds(rates.update(list));
          setProgress(new Map(list.map((p) => [p.id, { ...p, linkRows: rates.linkRows(p.id) }])));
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
        const p = task.status === "downloading" ? progress.get(task.id) : undefined;
        const downloaded = p?.downloaded ?? task.downloaded;
        const total = p?.total ?? task.size;
        const speed = p ? speeds.get(task.id) ?? 0 : 0;
        const eta = total != null && speed > 0 ? (total - downloaded) / speed : Infinity;
        return { task, name: displayName(task), downloaded, total, speed, eta };
      })
      .filter((r) => matchesSearch(r.name, r.task.url, search));
    return sortRows(list, sort.key, sort.asc);
  }, [viewTasks, progress, speeds, sort, search]);

  const selected = visibleSelection(rows, selection);
  const selectedIds = [...selected];
  const chosen = rows.filter(r => selected.has(r.task.id)).map(r => r.task);
  const pausable = chosen.filter(canPause);
  const resumable = chosen.filter(canResume);
  const queue = view.kind === "queue" ? queues.find(q => q.id === view.id) : undefined;
  const manual = !!queue && sort.key === "position" && !search.trim();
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

  const act = (f: () => Promise<unknown>) => f().catch(report).then(reload);
  const changeQueue = async (action: () => Promise<unknown>) => {
    if (queueBusy) return;
    setQueueBusy(true);
    try {
      await act(action);
    } finally {
      setQueueBusy(false);
    }
  };
  const pauseSel = () => act(() => Promise.all(pausable.map(x => api.pauseTask(x.id))));
  const resumeSel = () => act(() => Promise.all(resumable.map(x => api.resumeTask(x.id))));
  const removeSel = () => {
    if (selected.size) {
      setDialog({ kind: "remove", tasks: chosen });
    }
  };

  const openNew = (urls: string[] = []) => setDialog({ kind: "new", urls });

  // Keyboard shortcuts.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (dialog.kind !== "none") {
        if (e.key === "Escape" && dialog.kind !== "refresh") cancelDialog();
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
        if (pausable.length) pauseSel();
        else if (current?.task.status === "needs_refresh") setDialog({ kind: "refresh", task: current.task });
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
    if (dialog.kind !== "none") return;
    const text = e.dataTransfer.getData("text/uri-list") || e.dataTransfer.getData("text/plain");
    const urls = extractUrls(text);
    if (urls.length) openNew(urls);
  };

  if (!settings) return (
    <div className="loading">
      {error ? <div role="alert">
        <p>{error}</p>
        <button onClick={() => {
          setError(null);
          api.getSettings().then(setSettings).catch(report);
          reload();
        }}>{t("retryNow")}</button>
      </div> : "YDM"}
    </div>
  );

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
            if (v.kind === "queue") setSort({ key: "position", asc: true });
            else if (sort.key === "position") setSort({ key: "added", asc: false });
            setSearch("");
          }}
          onNewQueue={() => setDialog({ kind: "queue" })}
        />
        <div className="main">
          <Toolbar
            compact={compact}
            onDensity={() => {
              localStorage.setItem("ydm.compact", compact ? "0" : "1");
              setCompact(!compact);
            }}
            title={viewLabel(t, view, settings.categories, queues)}
            subtitle={subtitle}
            search={search}
            onSearch={setSearch}
            canPause={pausable.length > 0}
            canResume={resumable.length > 0}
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
            {queue && <QueueBar
              queue={queue}
              tasks={viewTasks}
              filtered={!!search.trim()}
              manual={manual}
              busy={queueBusy}
              onEdit={() => setDialog({ kind: "queue", queue })}
              onManual={() => setSort({ key: "position", asc: true })}
              onStart={() => changeQueue(() => api.startQueue(queue.id))}
              onStop={() => changeQueue(() => api.stopQueue(queue.id))}
              onLimit={n => changeQueue(async () => {
                await api.setQueueLimit(queue.id, n);
                setSettings(await api.getSettings());
              })}
            />}
            <TaskTable
              compact={compact}
              empty={emptyKind(tasks.length, rows.length, search)}
              query={search}
              onAdd={() => openNew()}
              rows={rows}
              progress={progress}
              selected={selected}
              onSelect={setSelected}
              sort={sort}
              onSort={setSort}
              reorder={manual}
              busy={queueBusy}
              onReorder={(id, before) => queue && changeQueue(() => api.moveBefore(id, queue.id, before))}
              onOpen={(r) =>
                r.task.status === "completed"
                  ? act(() => api.openFile(r.task.id))
                  : r.task.status === "needs_refresh"
                    ? setDialog({ kind: "refresh", task: r.task })
                    : undefined
              }
            />
            {rows.length > 0 && (
              <DetailPanel
                key={current?.task.id}
                row={current}
                selected={chosen}
                queues={queues}
                busy={queueBusy}
                onMove={(id, q) => changeQueue(() => api.moveBefore(id, q, null))}
                onResume={resumeSel}
                onPause={pauseSel}
                progress={current?.task.status === "downloading" ? progress.get(current.task.id) : undefined}
                onOpen={(id) => act(() => api.openFile(id))}
                onReveal={(id) => act(() => api.revealFile(id))}
                onRefresh={task => setDialog({ kind: "refresh", task })}
                onRestart={task => setDialog({ kind: "restart", task })}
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
        {dialog.kind === "queue" && (
          <QueueDialog
            queue={dialog.queue}
            queues={queues}
            removable={!!dialog.queue && !tasks.some(x => x.queue === dialog.queue?.id)
              && !settings.schedules.some(s => s.queue === dialog.queue?.id)}
            onClose={() => setDialog({ kind: "none" })}
            onSave={name => {
              setDialog({ kind: "none" });
              changeQueue(async () => {
                if (dialog.queue) return api.renameQueue(dialog.queue.id, name);
                const id = await api.createQueue(name, 3);
                setView({ kind: "queue", id });
                setSort({ key: "position", asc: true });
                setSearch("");
              });
            }}
            onDelete={() => {
              const id = dialog.queue?.id;
              if (!id) return;
              setDialog({ kind: "none" });
              changeQueue(async () => {
                await api.deleteEmptyQueue(id);
                setView({ kind: "all" });
                setSort({ key: "added", asc: false });
                setSearch("");
              });
            }}
          />
        )}
        {dialog.kind === "new" && (
          <NewTaskDialog
            urls={dialog.urls}
            capture={dialog.capture}
            initialQueue={dialog.separateQueue ?? (dialog.capture ? undefined : queue?.id)}
            keepExisting={dialog.separateQueue != null}
            tasks={dialog.separateQueue != null ? [] : tasks}
            settings={settings}
            queues={queues}
            onClose={cancelDialog}
            onAdded={() => {
              setDialog(current => current === dialog ? { kind: "none" } : current);
              reload();
            }}
            onRefresh={(id, url, headers) => {
              const task = tasks.find(x => x.id === id);
              if (task) setDialog({ kind: "refresh", task, url, headers, capture: dialog.capture });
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
              reload();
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
            task={dialog.task}
            initial={dialog.url}
            headers={dialog.headers}
            requestId={dialog.capture?.request_id}
            onSeparate={url => setDialog({
              kind: "new", urls: [url], separateQueue: dialog.task.queue,
              capture: dialog.capture?.request_id ? dialog.capture : url === dialog.url && dialog.headers ? {
                url, headers: dialog.headers, file_name: null, file_size: null,
                page_url: null, media: null, mime: null, title: null,
              } : undefined,
            })}
            onCancel={cancelDialog}
            onSaved={() => {
              setDialog(current => current === dialog ? { kind: "none" } : current);
              reload();
            }}
          />
        )}
        {dialog.kind === "restart" && (
          <RestartDialog
            task={dialog.task}
            onCancel={() => setDialog({ kind: "none" })}
            onConfirm={() => {
              setDialog({ kind: "none" });
              act(() => api.restartTask(dialog.task.id));
            }}
          />
        )}
      </div>
    </I18nContext.Provider>
  );
}
