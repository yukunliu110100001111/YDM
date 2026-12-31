//! Task and queue manager (SPEC §4, Phase 2 part): persistent tasks in
//! SQLite, multiple queues with concurrency limits, pause/resume/remove,
//! automatic retry of temporary failures, crash recovery and "refresh
//! download address" for expired links.

pub mod db;

use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    sync::{Notify, broadcast},
    task::JoinHandle,
};

pub use self::db::Db;
use self::db::{NewRow, Placement, TaskStore, now};
use crate::auth::{RequestSecrets, SecretMode, StoredAuth, credential_error};
use crate::{
    CancelToken, DownloadRequest, Engine, Error, Output, Progress, ProgressSnapshot, RateLimiter,
    Result, RetryPolicy, SegmentState, StateStore, filename::part_path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TaskId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct QueueId(pub i64);

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Display for QueueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The queue every database starts with.
pub const DEFAULT_QUEUE: QueueId = QueueId(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Waiting for a free slot in its queue.
    Queued,
    Downloading,
    Paused,
    Completed,
    /// Stopped by an error. Temporary errors are retried automatically.
    Failed,
    /// The link expired (403/410/401): needs a fresh URL from the browser.
    NeedsRefresh,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Queued => "queued",
            TaskStatus::Downloading => "downloading",
            TaskStatus::Paused => "paused",
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::NeedsRefresh => "needs_refresh",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "queued" => TaskStatus::Queued,
            "downloading" => TaskStatus::Downloading,
            "paused" => TaskStatus::Paused,
            "completed" => TaskStatus::Completed,
            "failed" => TaskStatus::Failed,
            "needs_refresh" => TaskStatus::NeedsRefresh,
            _ => return None,
        })
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A task as stored in the database.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskInfo {
    pub id: TaskId,
    #[serde(serialize_with = "serialize_task_url")]
    pub url: String,
    /// Directory to save into.
    pub dir: PathBuf,
    /// File name chosen by the user (else the server's).
    pub file_name: Option<String>,
    /// Resolved destination, known once the download started.
    pub target: Option<PathBuf>,
    pub queue: QueueId,
    pub position: f64,
    pub status: TaskStatus,
    pub connections: usize,
    /// Request cookies and authorization are only needed by the worker.
    #[serde(skip_serializing, default)]
    pub headers: Vec<(String, String)>,
    #[serde(skip)]
    secret_ref: Option<String>,
    /// Per-task speed limit in bytes/s (0 = none).
    pub rate_limit: u64,
    pub size: Option<u64>,
    /// Bytes downloaded as of the last save (live value: [`Manager::progress`]).
    pub downloaded: u64,
    pub resumable: Option<bool>,
    pub error: Option<String>,
    /// Scheduled automatic retry (Unix seconds), if any.
    #[serde(default)]
    pub retry_at: Option<i64>,
    pub created_at: i64,
    pub completed_at: Option<i64>,
    /// Category id (see [`crate::category`]).
    pub category: String,
    /// Set for HLS/DASH video tasks.
    pub media: Option<MediaSpec>,
    /// User name for HTTP/FTP authentication. The password stays in the store.
    #[serde(default)]
    pub auth_user: Option<String>,
    /// Expected MD5 / SHA-256 of the finished file.
    #[serde(default)]
    pub checksum: Option<crate::Checksum>,
    /// Replace an existing file named `file_name` instead of saving under a
    /// numbered name.
    #[serde(default)]
    pub overwrite: bool,
}

// If migration is temporarily blocked, do not expose old embedded
// passwords to the frontend while retaining them for a later retry.
fn serialize_task_url<S: serde::Serializer>(
    url: &str,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    if url.contains('@') {
        let Ok(parsed) = crate::Url::parse(url) else {
            return serializer.serialize_str("[invalid URL]");
        };
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return serializer.serialize_str(crate::auth::strip_credentials(&parsed).as_str());
        }
    }
    serializer.serialize_str(url)
}

impl fmt::Debug for TaskInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskInfo")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("downloaded", &self.downloaded)
            .finish_non_exhaustive()
    }
}

/// What to download from an HLS/DASH playlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaSpec {
    pub kind: crate::media::MediaKind,
    /// [`crate::media::StreamOption::id`]; `None` = best.
    #[serde(default)]
    pub video: Option<String>,
    #[serde(default)]
    pub audio: Option<String>,
}

/// Read-only assessment of a replacement link. Reasons are stable codes,
/// never transport errors containing signed URLs or request headers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshPreview {
    pub usable: bool,
    pub resumable_bytes: u64,
    pub reason: Option<String>,
    pub server_size: Option<u64>,
}

impl RefreshPreview {
    fn accepted(resumable_bytes: u64, server_size: Option<u64>) -> Self {
        Self {
            usable: true,
            resumable_bytes,
            reason: None,
            server_size,
        }
    }

    fn rejected(reason: impl Into<String>, server_size: Option<u64>) -> Self {
        Self {
            usable: false,
            resumable_bytes: 0,
            reason: Some(reason.into()),
            server_size,
        }
    }

    fn probe_error(error: Error) -> Self {
        let reason = match error {
            Error::Http { status, .. } => format!("http_{status}"),
            Error::InvalidUrl(_) => "invalid_url".into(),
            Error::InvalidHeader(_) => "invalid_headers".into(),
            Error::Drm(_) | Error::Media(_) | Error::Tool(_) => "media_unavailable".into(),
            _ => "probe_failed".into(),
        };
        Self::rejected(reason, None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueInfo {
    pub id: QueueId,
    pub name: String,
    pub max_concurrent: usize,
}

/// Parameters for [`Manager::add`].
#[derive(Clone)]
pub struct NewTask {
    pub url: String,
    pub dir: PathBuf,
    pub file_name: Option<String>,
    pub queue: QueueId,
    pub connections: usize,
    pub headers: Vec<(String, String)>,
    /// Add without starting.
    pub paused: bool,
    /// Category id; `None` = classify by the file name guessed from the URL.
    pub category: Option<String>,
    /// HLS/DASH video: download and merge into an MP4.
    pub media: Option<MediaSpec>,
    /// HTTP Basic/Digest or FTP credentials.
    pub auth: Option<crate::Credentials>,
    /// Verify the finished file against this checksum.
    pub checksum: Option<crate::Checksum>,
    /// With `file_name`: replace an existing file of that name. Otherwise
    /// (default) the download is saved as `name (1).ext`, `name (2).ext`...
    pub overwrite: bool,
}

impl fmt::Debug for NewTask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewTask")
            .field("queue", &self.queue)
            .field("paused", &self.paused)
            .finish_non_exhaustive()
    }
}

impl NewTask {
    pub fn new(url: impl Into<String>, dir: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            dir: dir.into(),
            file_name: None,
            queue: DEFAULT_QUEUE,
            connections: 8,
            headers: Vec::new(),
            paused: false,
            category: None,
            media: None,
            auth: None,
            checksum: None,
            overwrite: false,
        }
    }
}

/// Notifications for UIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Added {
        id: TaskId,
    },
    Status {
        id: TaskId,
        status: TaskStatus,
        error: Option<String>,
    },
    Removed {
        id: TaskId,
    },
}

#[derive(Debug, Clone)]
pub struct ManagerConfig {
    /// Retry policy inside one run of a task.
    pub retry: RetryPolicy,
    /// After a run fails with a temporary error, start it again after this
    /// delay (e.g. network down, server overloaded).
    pub auto_retry_delay: Duration,
    /// Give up automatic retries after this many runs.
    pub max_auto_retries: u32,
    pub min_segment: u64,
    pub min_split: u64,
    /// Start the scheduler (false: only edit the database, download nothing).
    pub autostart: bool,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        Self {
            retry: RetryPolicy::default(),
            auto_retry_delay: Duration::from_secs(30),
            max_auto_retries: 10,
            min_segment: 1 << 20,
            min_split: 1 << 20,
            autostart: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopReason {
    Pause,
    Shutdown,
}

struct Running {
    queue: QueueId,
    cancel: CancelToken,
    progress: Arc<Progress>,
    rate: Arc<RateLimiter>,
    stop: Option<StopReason>,
    stopped: CancelToken,
}

struct Inner {
    _manager_lock: Option<std::fs::File>,
    scheduler: Mutex<Option<JoinHandle<()>>>,
    db: Arc<Db>,
    engine: Engine,
    cfg: ManagerConfig,
    adding: Mutex<()>,
    running: Mutex<HashMap<TaskId, Running>>,
    scheduled_actions: Mutex<HashMap<QueueId, CancelToken>>,
    events: broadcast::Sender<Event>,
    wake: Notify,
    shutdown: CancelToken,
    categories: Mutex<Vec<crate::category::Category>>,
    ffmpeg: Mutex<Option<PathBuf>>,
    ytdlp: Mutex<Option<PathBuf>>,
    secrets: Mutex<SecretMode>,
}

/// Destinations of the manager's other unfinished tasks (paused, failed,
/// queued, or a video waiting for its merge): a download never picks them.
#[derive(Debug)]
struct OtherTasks {
    db: Arc<Db>,
    id: TaskId,
}

impl crate::TargetCheck for OtherTasks {
    fn is_taken(&self, path: &Path) -> bool {
        self.db.target_in_use(path, self.id).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not check other tasks' files");
            true
        })
    }
}

/// The download manager. Cheap to clone.
#[derive(Clone)]
pub struct Manager {
    inner: Arc<Inner>,
}

impl Manager {
    /// Open (or create) the database at `path`, recover tasks interrupted by
    /// a crash and start the scheduler.
    pub fn open(path: &Path, engine: Engine, cfg: ManagerConfig) -> Result<Self> {
        Self::with_db(Db::open(path)?, engine, cfg)
    }

    pub fn with_db(db: Arc<Db>, engine: Engine, cfg: ManagerConfig) -> Result<Self> {
        Self::build(db, engine, cfg, SecretMode::Local)
    }

    /// Production constructor. An unavailable store still permits public
    /// downloads, but never authorizes saving credentials in plaintext.
    pub fn open_with_store(
        path: &Path,
        engine: Engine,
        cfg: ManagerConfig,
        store: Option<Arc<dyn crate::auth::SecretStore>>,
    ) -> Result<Self> {
        Self::with_db_and_store(Db::open(path)?, engine, cfg, store)
    }

    pub fn with_db_and_store(
        db: Arc<Db>,
        engine: Engine,
        cfg: ManagerConfig,
        store: Option<Arc<dyn crate::auth::SecretStore>>,
    ) -> Result<Self> {
        Self::build(db, engine, cfg, SecretMode::Protected(store))
    }

    fn build(db: Arc<Db>, engine: Engine, cfg: ManagerConfig, mode: SecretMode) -> Result<Self> {
        let manager_lock = db.claim_manager()?;
        let mode = match mode {
            SecretMode::Local if manager_lock.is_some() => SecretMode::Protected(None),
            other => other,
        };
        let recovered = db.recover()?;
        if recovered > 0 {
            tracing::info!(recovered, "re-queued tasks interrupted by a crash");
        }
        let (events, _) = broadcast::channel(1024);
        let inner = Arc::new(Inner {
            _manager_lock: manager_lock,
            scheduler: Mutex::new(None),
            db,
            engine,
            cfg,
            adding: Mutex::new(()),
            running: Mutex::new(HashMap::new()),
            scheduled_actions: Mutex::new(HashMap::new()),
            events,
            wake: Notify::new(),
            shutdown: CancelToken::new(),
            categories: Mutex::new(crate::category::defaults()),
            ffmpeg: Mutex::new(None),
            ytdlp: Mutex::new(None),
            secrets: Mutex::new(mode),
        });
        let autostart = inner.cfg.autostart;
        let m = Self { inner };
        m.migrate_credentials(None)?;
        if autostart {
            let sched = m.clone();
            let handle = tokio::spawn(async move { sched.scheduler().await });
            *m.inner
                .scheduler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
        }
        Ok(m)
    }

    pub fn engine(&self) -> &Engine {
        &self.inner.engine
    }

    pub fn db(&self) -> &Arc<Db> {
        &self.inner.db
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// One pending completion action per queue, including its countdown.
    /// An edit between scheduler polls must invalidate the old run even
    /// when a second edit restores the previous queue contents.
    pub(crate) fn watch_schedule(&self, queue: QueueId) -> CancelToken {
        let token = CancelToken::new();
        if let Some(old) = self.scheduled_actions().insert(queue, token.clone()) {
            old.cancel();
        }
        token
    }

    fn scheduled_actions(&self) -> MutexGuard<'_, HashMap<QueueId, CancelToken>> {
        self.inner
            .scheduled_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Revoke any pending after-done action for this queue.
    pub fn cancel_scheduled_action(&self, queue: QueueId) {
        if let Some(token) = self.scheduled_actions().remove(&queue) {
            token.cancel();
        }
    }

    fn running(&self) -> MutexGuard<'_, HashMap<TaskId, Running>> {
        self.inner.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, e: Event) {
        let _ = self.inner.events.send(e);
    }

    fn set_status(&self, id: TaskId, status: TaskStatus, error: Option<&str>) -> Result<()> {
        self.inner.db.set_status(id, status, error)?;
        self.emit(Event::Status {
            id,
            status,
            error: error.map(str::to_string),
        });
        Ok(())
    }

    // ---- public API ------------------------------------------------------

    pub fn add(&self, t: NewTask) -> Result<TaskId> {
        if !self.inner.db.queue_exists(t.queue)? {
            return Err(Error::State(format!("no such queue {}", t.queue)));
        }
        let (url, request) = RequestSecrets::from_request(&t.url, t.auth, t.headers)?;
        let status = if t.paused {
            TaskStatus::Paused
        } else {
            TaskStatus::Queued
        };
        let category = t.category.clone().unwrap_or_else(|| {
            if t.media.is_some() {
                return "video".to_string();
            }
            let name = t
                .file_name
                .clone()
                .or_else(|| crate::category::guess_name(&t.url))
                .unwrap_or_default();
            crate::category::classify(&self.categories(), &name).to_string()
        });
        let _adding = self
            .inner
            .adding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = self.inner.db.next_task_id()?;
        let id = self.save_request(id, &request, |auth, headers, secret_ref| {
            self.inner.db.insert_task(
                id,
                &NewRow {
                    url: &url,
                    dir: &t.dir,
                    file_name: t.file_name.as_deref(),
                    queue: t.queue,
                    status,
                    connections: t.connections.clamp(1, crate::MAX_CONNECTIONS),
                    headers,
                    category: &category,
                    media: t.media.as_ref(),
                    auth,
                    secret_ref,
                    checksum: t.checksum.as_ref(),
                    overwrite: t.overwrite,
                },
            )
        })?;
        self.cancel_scheduled_action(t.queue);
        self.emit(Event::Added { id });
        self.inner.wake.notify_one();
        Ok(id)
    }

    /// Category rules used to classify new tasks.
    pub fn categories(&self) -> Vec<crate::category::Category> {
        self.inner
            .categories
            .lock()
            .map(|c| c.clone())
            .unwrap_or_default()
    }

    pub fn set_categories(&self, rules: Vec<crate::category::Category>) {
        if let Ok(mut c) = self.inner.categories.lock() {
            *c = rules;
        }
    }

    pub fn set_category(&self, id: TaskId, category: &str) -> Result<()> {
        self.inner.db.set_category(id, category)
    }

    /// Existing tasks with the same URL or destination (SPEC §4 duplicate
    /// detection).
    pub fn find_duplicates(&self, url: &str, target: Option<&Path>) -> Result<Vec<TaskId>> {
        self.inner.db.find_duplicates(url, target)
    }

    /// Ids of running tasks with their live progress.
    pub fn all_progress(&self) -> Vec<(TaskId, ProgressSnapshot)> {
        self.running()
            .iter()
            .map(|(id, r)| (*id, r.progress.snapshot()))
            .collect()
    }

    /// Pause everything that is queued or running.
    pub async fn pause_all(&self) -> Result<()> {
        for (_, token) in self.scheduled_actions().drain() {
            token.cancel();
        }
        self.pause_work(None).await?;
        Ok(())
    }

    /// Resume every paused task.
    pub fn resume_all(&self) -> Result<()> {
        for t in self.tasks()? {
            if t.status == TaskStatus::Paused {
                self.resume(t.id)?;
            }
        }
        Ok(())
    }

    /// Start a queue: resume its paused tasks (used by schedules).
    pub fn start_queue(&self, queue: QueueId) -> Result<usize> {
        // Claim and count only work resumed by this call. A manual resume
        // or move must not get counted as a scheduled start.
        let _running = self.running();
        let mut n = 0;
        for t in self.tasks()? {
            if t.queue == queue && t.status == TaskStatus::Paused {
                self.resume_task(t.id)?;
                n += 1;
            }
        }
        tracing::info!(queue = %queue, resumed = n, "queue started");
        Ok(n)
    }

    /// Stop a queue: pause its queued and running tasks (progress is kept).
    pub async fn stop_queue(&self, queue: QueueId) -> Result<usize> {
        self.cancel_scheduled_action(queue);
        let n = self.pause_work(Some(queue)).await?;
        tracing::info!(queue = %queue, paused = n, "queue stopped");
        Ok(n)
    }

    /// Signal all workers and pause queued work before waiting for any
    /// worker to flush. Otherwise a free slot can start another download
    /// while the first one is stopping, or a due retry can escape the stop.
    async fn pause_work(&self, queue: Option<QueueId>) -> Result<usize> {
        let mut waiting = Vec::new();
        let count = {
            let mut running = self.running();
            let paused = self.inner.db.pause_pending(queue)?;
            for id in &paused {
                self.emit(Event::Status {
                    id: *id,
                    status: TaskStatus::Paused,
                    error: None,
                });
            }
            for r in running.values_mut() {
                if queue.is_none_or(|q| q == r.queue) {
                    r.stop.get_or_insert(StopReason::Pause);
                    r.cancel.cancel();
                    waiting.push(r.stopped.clone());
                }
            }
            paused.len() + waiting.len()
        };
        for worker in waiting {
            worker.cancelled().await;
        }
        Ok(count)
    }

    /// Whether failed tasks in `queue` are waiting for an automatic retry.
    pub fn has_pending_retries(&self, queue: QueueId) -> Result<bool> {
        self.inner.db.pending_retries(queue)
    }

    /// Current local time (for schedules).
    pub fn local_time(&self) -> Result<crate::schedule::LocalTime> {
        self.inner.db.local_time()
    }

    pub fn task(&self, id: TaskId) -> Result<Option<TaskInfo>> {
        self.inner.db.task(id)
    }

    /// Return a path for opening only while it still denotes the completed
    /// download. A stored path alone (including legacy history) is not proof.
    pub fn verified_target(&self, id: TaskId) -> Result<PathBuf> {
        let _running = self.running();
        let path = self
            .task(id)?
            .filter(|t| t.status == TaskStatus::Completed)
            .and_then(|t| t.target)
            .ok_or_else(|| Error::State("download not completed".into()))?;
        if self.inner.db.same_file(id, &path, true)? != Some(true) {
            return Err(Error::State(
                "cannot verify the downloaded file; check the destination folder".into(),
            ));
        }
        Ok(path)
    }

    pub fn tasks(&self) -> Result<Vec<TaskInfo>> {
        self.inner.db.tasks()
    }

    pub fn queues(&self) -> Result<Vec<QueueInfo>> {
        self.inner.db.queues()
    }

    pub fn create_queue(&self, name: &str, max_concurrent: usize) -> Result<QueueId> {
        self.inner.db.create_queue(name, max_concurrent.max(1))
    }

    /// Rename a user-created queue without changing task or schedule IDs.
    pub fn rename_queue(&self, id: QueueId, name: &str) -> Result<()> {
        self.inner.db.rename_queue(id, name)
    }

    /// Delete a custom queue only when no task (including history) uses
    /// it. Callers with external schedules must also check those references.
    pub fn delete_empty_queue(&self, id: QueueId) -> Result<()> {
        self.inner.db.delete_empty_queue(id)?;
        self.cancel_scheduled_action(id);
        Ok(())
    }

    pub fn set_queue_limit(&self, id: QueueId, max_concurrent: usize) -> Result<()> {
        self.inner.db.set_queue_limit(id, max_concurrent)?;
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Live progress of a running task.
    pub fn progress(&self, id: TaskId) -> Option<ProgressSnapshot> {
        self.running().get(&id).map(|r| r.progress.snapshot())
    }

    /// Saved per-segment progress (for tasks that are not running).
    pub fn saved_segments(&self, id: TaskId) -> Result<Vec<SegmentState>> {
        self.inner.db.segments(id)
    }

    /// Pause a task. A running task saves its progress first.
    pub async fn pause(&self, id: TaskId) -> Result<()> {
        self.with_stopped(id, StopReason::Pause, || {
            match self.task(id)?.map(|t| t.status) {
                Some(TaskStatus::Queued | TaskStatus::Failed | TaskStatus::NeedsRefresh) => {
                    self.inner.db.set_retry(id, None, 0)?;
                    self.set_status(id, TaskStatus::Paused, None)
                }
                Some(_) => Ok(()),
                None => Err(Error::State(format!("no such task {id}"))),
            }
        })
        .await
    }

    /// Put a paused/failed task back into its queue.
    pub fn resume(&self, id: TaskId) -> Result<()> {
        let _running = self.running();
        let task = self
            .task(id)?
            .ok_or_else(|| Error::State(format!("no such task {id}")))?;
        if matches!(
            task.status,
            TaskStatus::Paused | TaskStatus::Failed | TaskStatus::NeedsRefresh
        ) {
            self.cancel_scheduled_action(task.queue);
            self.resume_task(id)?;
        }
        Ok(())
    }

    /// Called with the running lock and an eligible task.
    fn resume_task(&self, id: TaskId) -> Result<()> {
        self.migrate_credentials(Some(id))?;
        self.inner.db.set_retry(id, None, 0)?;
        self.set_status(id, TaskStatus::Queued, None)?;
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Explicitly retry all failed tasks, including permanent errors.
    pub fn retry_failed(&self) -> Result<usize> {
        let ids: Vec<TaskId> = self
            .tasks()?
            .into_iter()
            .filter(|t| t.status == TaskStatus::Failed)
            .map(|t| t.id)
            .collect();
        for id in &ids {
            self.resume(*id)?;
        }
        Ok(ids.len())
    }

    /// Bring pending automatic retries forward after wake. Never restart
    /// permanent failures or reset the remaining retry budget.
    pub fn retry_pending_after_wake(&self) -> Result<usize> {
        let count = self.queue_retries(i64::MAX)?;
        if count > 0 {
            self.inner.wake.notify_one();
        }
        Ok(count)
    }

    fn queue_retries(&self, through: i64) -> Result<usize> {
        let _running = self.running();
        let ids = self.inner.db.queue_retries(through)?;
        for &id in &ids {
            self.emit(Event::Status {
                id,
                status: TaskStatus::Queued,
                error: None,
            });
        }
        Ok(ids.len())
    }

    /// Remove a task and its known partial data. Delete a completed file
    /// only when explicitly requested and its identity can be verified.
    pub async fn remove(&self, id: TaskId, delete_file: bool) -> Result<()> {
        self.with_stopped(id, StopReason::Pause, || self.remove_now(id, delete_file))
            .await
    }

    /// A history row is never evidence of ownership of a partial file.
    fn discard_partial(&self, task: &TaskInfo) -> Result<()> {
        let Some(target) = &task.target else {
            return Ok(());
        };
        if task.status == TaskStatus::Completed || self.inner.db.target_in_use(target, task.id)? {
            return Ok(());
        }
        if task.media.is_some() {
            crate::media::cleanup_work_dir(target, task.id)?;
        } else if let Some(stamp) = self.inner.db.partial_stamp(task.id)? {
            let part = part_path(target);
            if self.inner.db.same_file(task.id, &part, false)? == Some(true) {
                crate::download::discard_part(&part, Some(&stamp))?;
            }
        }
        Ok(())
    }

    fn remove_now(&self, id: TaskId, delete_file: bool) -> Result<()> {
        let task = self.task(id)?;
        if let Some(t) = &task {
            self.discard_partial(t)?;
            if delete_file
                && t.status == TaskStatus::Completed
                && let Some(target) = &t.target
                && target.try_exists()?
            {
                if self.inner.db.target_in_use(target, id)?
                    || self.inner.db.same_file(id, target, true)? != Some(true)
                {
                    return Err(Error::State("cannot verify file ownership; remove the history entry without deleting the file".into()));
                }
                crate::download::remove_if_exists(target)?;
            }
        }
        self.inner.db.delete_task(id)?;
        if let Some(t) = task {
            self.cancel_scheduled_action(t.queue);
            self.remove_request(&t);
        }
        self.emit(Event::Removed { id });
        Ok(())
    }

    /// Download a task again from the start ("redownload"), e.g. after the
    /// remote file changed or the checksum did not match. Partial data is
    /// deleted. A finished file is kept: the new download gets a free name
    /// (or replaces it if the task was added with `overwrite`).
    pub async fn restart(&self, id: TaskId) -> Result<()> {
        self.with_stopped(id, StopReason::Pause, || {
            self.migrate_credentials(Some(id))?;
            let Some(t) = self.task(id)? else {
                return Err(Error::State(format!("no such task {id}")));
            };
            // A locked vault must not cost the user their saved partial.
            self.load_request(&t)?;
            self.cancel_scheduled_action(t.queue);
            self.discard_partial(&t)?;
            self.inner.db.reset(id)?;
            tracing::info!(task = %id, "restarting from scratch");
            self.emit(Event::Status {
                id,
                status: TaskStatus::Queued,
                error: None,
            });
            self.inner.wake.notify_one();
            Ok(())
        })
        .await
    }

    /// Keep saved data until the downloader verifies the replacement resource.
    pub async fn refresh_url(&self, id: TaskId, url: &str) -> Result<()> {
        self.refresh_with_headers(id, url, None).await
    }

    /// A browser refresh uses the headers from the newly captured request.
    /// A manually pasted link inherits credentials only on the same origin.
    pub async fn refresh_with_headers(
        &self,
        id: TaskId,
        url: &str,
        headers: Option<Vec<(String, String)>>,
    ) -> Result<()> {
        let next = crate::download::parse_any_url(url)?;
        if let Some(h) = &headers {
            crate::download::header_map(h)?;
        }
        self.with_stopped(id, StopReason::Pause, || {
            let task = self
                .task(id)?
                .ok_or_else(|| Error::State(format!("no such task {id}")))?;
            if task.status == TaskStatus::Completed {
                return Err(Error::State("download already completed".into()));
            }
            let (clean, request) = self.refresh_request(&task, url, &next, headers)?;
            self.queue_refresh(&task, &clean, &request)
        })
        .await
    }

    /// Probe without stopping a worker, changing credentials or writing files.
    pub async fn preview_refresh(
        &self,
        id: TaskId,
        url: &str,
        headers: Option<Vec<(String, String)>>,
    ) -> Result<RefreshPreview> {
        self.check_refresh(id, url, headers, false).await
    }

    /// Re-probe when the user confirms. An earlier preview is never proof
    /// that the server, partial file or task still matches.
    pub async fn refresh_checked(
        &self,
        id: TaskId,
        url: &str,
        headers: Option<Vec<(String, String)>>,
    ) -> Result<()> {
        let check = self.check_refresh(id, url, headers, true).await?;
        if let Some(reason) = check.reason {
            return Err(Error::State(reason));
        }
        Ok(())
    }

    async fn check_refresh(
        &self,
        id: TaskId,
        url: &str,
        headers: Option<Vec<(String, String)>>,
        commit: bool,
    ) -> Result<RefreshPreview> {
        let task = self
            .task(id)?
            .ok_or_else(|| Error::State(format!("no such task {id}")))?;
        match task.status {
            TaskStatus::Downloading => return Ok(RefreshPreview::rejected("task_busy", None)),
            TaskStatus::Completed => return Ok(RefreshPreview::rejected("task_completed", None)),
            _ => {}
        }
        let next = match crate::download::parse_any_url(url) {
            Ok(next) => next,
            Err(e) => return Ok(RefreshPreview::probe_error(e)),
        };
        let (clean, request) = self.refresh_request(&task, url, &next, headers)?;
        let url = clean.as_str();
        if let Err(e) = crate::download::header_map(&request.headers) {
            return Ok(RefreshPreview::probe_error(e));
        }
        // Do not hold the scheduler or database mutex over network I/O.
        let preview = if let Some(spec) = &task.media {
            let info = match crate::media::inspect_with(
                self.engine(),
                url,
                spec.kind,
                &request.headers,
                self.ytdlp().as_deref(),
            )
            .await
            {
                Ok(info) => info,
                Err(e) => return Ok(RefreshPreview::probe_error(e)),
            };
            if info.video.is_empty()
                || spec
                    .video
                    .as_ref()
                    .is_some_and(|id| !info.video.iter().any(|v| &v.id == id))
                || spec
                    .audio
                    .as_ref()
                    .is_some_and(|id| !info.audio.iter().any(|a| &a.id == id))
            {
                return Ok(RefreshPreview::rejected("media_unavailable", None));
            }
            // Media cache ownership and segment digests are checked at download.
            RefreshPreview::accepted(0, None)
        } else {
            let auth = request.auth.clone();
            let info = match self.engine().probe_auth(url, &request.headers, auth).await {
                Ok(info) => info,
                Err(e) => return Ok(RefreshPreview::probe_error(e)),
            };
            self.check_partial(&task, url, &info)
        };
        if preview.usable {
            let running = self.running();
            if running.contains_key(&id) || (!commit && self.task(id)?.as_ref() != Some(&task)) {
                return Ok(RefreshPreview::rejected(
                    "task_changed",
                    preview.server_size,
                ));
            }
            if commit {
                self.queue_refresh(&task, url, &request)?;
            }
        }
        Ok(preview)
    }

    fn check_partial(
        &self,
        task: &TaskInfo,
        url: &str,
        info: &crate::RemoteInfo,
    ) -> RefreshPreview {
        let store = TaskStore {
            db: self.inner.db.clone(),
            id: task.id,
        };
        let state = task
            .target
            .as_deref()
            .map_or(Ok(None), |target| store.load(target));
        match (state, &task.target) {
            (Ok(None), _) if task.downloaded == 0 => RefreshPreview::accepted(0, info.size),
            (Ok(Some(saved)), Some(target)) => {
                match crate::download::check_resume(&saved, url, info, &part_path(target)) {
                    Ok(true) => RefreshPreview::accepted(saved.downloaded(), info.size),
                    Err(Error::RemoteChanged) => {
                        RefreshPreview::rejected("remote_changed", info.size)
                    }
                    Err(Error::State(_)) if saved.url != url => {
                        RefreshPreview::rejected("unverifiable", info.size)
                    }
                    _ => RefreshPreview::rejected("partial_changed", info.size),
                }
            }
            _ => RefreshPreview::rejected("partial_changed", info.size),
        }
    }

    fn refresh_request(
        &self,
        task: &TaskInfo,
        url: &str,
        next: &crate::Url,
        headers: Option<Vec<(String, String)>>,
    ) -> Result<(String, RequestSecrets)> {
        let changed = crate::download::parse_any_url(&task.url)?.origin() != next.origin();
        if changed || headers.is_some() || !next.username().is_empty() || next.password().is_some()
        {
            return RequestSecrets::from_request(url, None, headers.unwrap_or_default());
        }
        Ok((url.to_owned(), self.load_request(task)?))
    }

    fn queue_refresh(&self, task: &TaskInfo, url: &str, request: &RequestSecrets) -> Result<()> {
        let id = task.id;
        self.save_request(id, request, |auth, headers, key| {
            self.inner.db.queue_refresh(task, url, headers, auth, key)
        })?;
        self.cancel_scheduled_action(task.queue);
        self.remove_request(task);
        self.emit(Event::Status {
            id,
            status: TaskStatus::Queued,
            error: None,
        });
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Change a task's speed limit (0 = none); applies immediately.
    pub fn set_task_rate_limit(&self, id: TaskId, bytes_per_sec: u64) -> Result<()> {
        self.inner.db.set_rate_limit(id, bytes_per_sec)?;
        if let Some(r) = self.running().get(&id) {
            r.rate.set_rate(bytes_per_sec);
        }
        Ok(())
    }

    /// Move a task to `index` (0-based) within `queue`.
    pub fn move_task(&self, id: TaskId, queue: QueueId, index: usize) -> Result<()> {
        self.place_task(id, queue, Placement::Index(index))
    }

    /// Move before another task in the destination queue, or append for
    /// `None`. A missing, moved or self-referencing anchor fails the move.
    pub fn move_task_before(
        &self,
        id: TaskId,
        queue: QueueId,
        before: Option<TaskId>,
    ) -> Result<()> {
        self.place_task(id, queue, Placement::Before(before))
    }

    fn place_task(&self, id: TaskId, queue: QueueId, placement: Placement) -> Result<()> {
        let mut running = self.running();
        let source = self.inner.db.move_task(id, queue, placement)?;
        if source != queue {
            self.cancel_scheduled_action(source);
            self.cancel_scheduled_action(queue);
        }
        if let Some(r) = running.get_mut(&id) {
            r.queue = queue;
        }
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Resolves once nothing is running or waiting (failed tasks with a
    /// pending automatic retry count as waiting).
    pub async fn wait_idle(&self) -> Result<()> {
        loop {
            let busy = !self.running().is_empty() || self.inner.db.busy()?;
            if !busy {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Stop the scheduler and all running tasks (saving progress). Running
    /// tasks stay queued and continue on the next start.
    pub async fn shutdown(&self) {
        self.inner.shutdown.cancel();
        let scheduler = self
            .inner
            .scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(h) = scheduler {
            let _ = h.await;
        }
        let ids: Vec<TaskId> = self.running().keys().copied().collect();
        for id in ids {
            self.with_stopped(id, StopReason::Shutdown, || ()).await;
        }
    }

    // ---- internals -------------------------------------------------------

    /// Every caller waits for the worker to finish saving, including
    /// overlapping pause/remove requests. The final edit and start() share
    /// a lock so the scheduler cannot claim a task between check and edit.
    async fn with_stopped<T>(&self, id: TaskId, reason: StopReason, edit: impl FnOnce() -> T) -> T {
        loop {
            let stopped = {
                let mut running = self.running();
                let Some(r) = running.get_mut(&id) else {
                    return edit();
                };
                r.stop.get_or_insert(reason);
                r.cancel.cancel();
                r.stopped.clone()
            };
            stopped.cancelled().await;
        }
    }

    async fn scheduler(self) {
        loop {
            if let Err(e) = self.schedule() {
                tracing::error!(error = %e, "scheduler error");
            }
            tokio::select! {
                _ = self.inner.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                _ = self.inner.shutdown.cancelled() => return,
            }
        }
    }

    fn schedule(&self) -> Result<()> {
        if self.inner.shutdown.is_cancelled() {
            return Ok(());
        }
        self.queue_retries(now())?;
        for q in self.inner.db.queues()? {
            // A move cannot change the queue or its order between counting
            // free slots and claiming the workers selected for those slots.
            let mut running = self.running();
            let active = running.values().filter(|r| r.queue == q.id).count();
            let free = q.max_concurrent.saturating_sub(active);
            for id in self.inner.db.queued(q.id)?.into_iter().take(free) {
                self.start(id, &mut running)?;
            }
        }
        Ok(())
    }

    fn start(&self, id: TaskId, running: &mut HashMap<TaskId, Running>) -> Result<()> {
        let Some(task) = self.task(id)? else {
            return Ok(());
        };
        if running.contains_key(&id)
            || self.inner.shutdown.is_cancelled()
            || !self.inner.db.claim_queued(id)?
        {
            return Ok(());
        }
        self.emit(Event::Status {
            id,
            status: TaskStatus::Downloading,
            error: None,
        });
        let cancel = CancelToken::new();
        let progress = Progress::new();
        let rate = RateLimiter::new(task.rate_limit);
        // Register before spawning so the task can remove itself.
        running.insert(
            id,
            Running {
                queue: task.queue,
                cancel: cancel.clone(),
                progress: progress.clone(),
                rate: rate.clone(),
                stop: None,
                stopped: CancelToken::new(),
            },
        );
        let me = self.clone();
        tokio::spawn(async move {
            me.run(task, cancel, progress, rate).await;
        });
        Ok(())
    }

    async fn run(
        &self,
        mut task: TaskInfo,
        cancel: CancelToken,
        progress: Arc<Progress>,
        rate: Arc<RateLimiter>,
    ) {
        let id = task.id;
        let result = match self.load_request(&task) {
            Err(error) => Err(error),
            Ok(request) => {
                task.headers = request.headers;
                if task.media.is_some() {
                    self.run_media(&task, cancel, progress, rate).await
                } else {
                    self.run_file(&task, request.auth, cancel, progress, rate)
                        .await
                }
            }
        };
        // Quarantine can take seconds. Verify the writer's evidence both
        // before calling the platform helper and again when committing.
        let result = result.and_then(|done| {
            db::delivered_size(&done.path, &done.file_stamp)?;
            Ok(done)
        });
        if let Ok(done) = &result {
            let page = task
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("referer"))
                .map(|(_, v)| v.as_str());
            crate::quarantine::mark(&done.path, &task.url, page).await;
        }
        let mut running = self.running();
        if let Some(r) = running.remove(&id) {
            if let Err(e) = self.finish(id, result, r.stop) {
                tracing::error!(task = %id, error = %e, "failed to record task result");
            }
            r.stopped.cancel();
        }
        self.inner.wake.notify_one();
    }

    /// Destinations of this manager's other unfinished tasks.
    fn other_tasks(&self, id: TaskId) -> Arc<OtherTasks> {
        Arc::new(OtherTasks {
            db: self.inner.db.clone(),
            id,
        })
    }

    /// Plain (HTTP/FTP) task.
    async fn run_file(
        &self,
        task: &TaskInfo,
        auth: Option<crate::Credentials>,
        cancel: CancelToken,
        progress: Arc<Progress>,
        rate: Arc<RateLimiter>,
    ) -> Result<crate::Completed> {
        let id = task.id;
        let has_state = !self.inner.db.segments(id)?.is_empty();
        let output = match (&task.target, &task.file_name) {
            // Partly downloaded: continue in the same file.
            (Some(t), _) if has_state && task.overwrite => Output::File(t.clone()),
            (Some(t), _) if has_state => Output::Resume(t.clone()),
            (_, Some(name)) if task.overwrite => {
                Output::File(task.dir.join(crate::filename::sanitize(name)))
            }
            // Never replace an existing file unless asked to.
            (_, Some(name)) => Output::Named {
                dir: task.dir.clone(),
                name: name.clone(),
            },
            // Not started yet, or nothing kept from an earlier attempt (no
            // range support, restarted): choose the name again.
            (_, None) => Output::Dir(task.dir.clone()),
        };
        let mut req = DownloadRequest::new(task.url.clone(), output);
        req.target_check = Some(self.other_tasks(id));
        req.connections = task.connections;
        req.headers = task.headers.clone();
        req.retry = self.inner.cfg.retry.clone();
        req.min_segment = self.inner.cfg.min_segment;
        req.min_split = self.inner.cfg.min_split;
        req.rate_limit = Some(rate);
        req.checksum = task.checksum.clone();
        req.auth = auth;

        let store = Arc::new(TaskStore {
            db: self.inner.db.clone(),
            id,
        });
        let db = self.inner.db.clone();
        let on_started: crate::OnStarted = Box::new(move |s| {
            if let Err(e) = db.set_started(id, &s.target, s.info.size, s.info.resumable()) {
                tracing::warn!(error = %e, "failed to record task start");
            }
        });
        self.inner
            .engine
            .download_with(req, progress, cancel, store, Some(on_started))
            .await
    }

    /// HLS/DASH task: segments + ffmpeg merge into `<dir>/<name>.mp4`.
    async fn run_media(
        &self,
        task: &TaskInfo,
        cancel: CancelToken,
        progress: Arc<Progress>,
        rate: Arc<RateLimiter>,
    ) -> Result<crate::Completed> {
        let Some(spec) = &task.media else {
            return Err(Error::State("not a media task".into()));
        };
        let targets = &self.inner.engine.targets;
        let check = self.other_tasks(task.id);
        // Held until the download ends: no other download may use the file.
        let (target, _claim) = match &task.target {
            Some(t) => (t.clone(), targets.claim(t, Some(check.as_ref()))?),
            None => {
                let name = task
                    .file_name
                    .clone()
                    .or_else(|| crate::category::guess_name(&task.url))
                    .unwrap_or_else(|| "video".to_string());
                let stem = std::path::Path::new(&crate::filename::sanitize(&name))
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "video".to_string());
                std::fs::create_dir_all(&task.dir)?;
                let candidates = (0..10_000).map(|n| {
                    task.dir
                        .join(crate::filename::numbered(&format!("{stem}.mp4"), n))
                });
                let (target, (), claim) =
                    targets.claim_first(candidates, Some(check.as_ref()), |c| {
                        let free = !c.exists() && !crate::media::work_dir(c).exists();
                        Ok(free.then_some(()))
                    })?;
                self.inner.db.set_started(task.id, &target, None, true)?;
                (target, claim)
            }
        };
        let mut req = crate::media::MediaRequest::new(task.url.clone(), spec.kind, target);
        req.task_id = Some(task.id);
        req.video = spec.video.clone();
        req.audio = spec.audio.clone();
        req.headers = task.headers.clone();
        req.connections = task.connections;
        req.retry = self.inner.cfg.retry.clone();
        req.rate_limit = Some(rate);
        req.ffmpeg = self.ffmpeg();
        req.ytdlp = self.ytdlp();
        let (path, file_stamp) =
            crate::media::download_media_stamped(&self.inner.engine, &req, progress, cancel)
                .await?;
        let size = db::delivered_size(&path, &file_stamp)?;
        Ok(crate::Completed {
            path,
            file_stamp,
            size,
            resumed_from: 0,
            resumable: true,
            connections: task.connections,
        })
    }

    /// Compatibility setter. Production callers install the store before
    /// recovery with `open_with_store` or `with_db_and_store`.
    pub fn set_secret_store(&self, store: Option<Arc<dyn crate::auth::SecretStore>>) {
        let _adding = self
            .inner
            .adding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *self
            .inner
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = SecretMode::Protected(store);
        let running = self.running();
        if running.is_empty() && self.migrate_credentials(None).is_err() {
            tracing::warn!("could not migrate task credentials");
        }
    }

    fn secret_mode(&self) -> SecretMode {
        self.inner
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// A fresh key is staged and verified before the first database write.
    /// A failed transaction invalidates only this attempt, never the old key.
    fn save_request<T>(
        &self,
        id: TaskId,
        data: &RequestSecrets,
        commit: impl FnOnce(Option<&StoredAuth>, &[(String, String)], Option<&str>) -> Result<T>,
    ) -> Result<T> {
        let mode = self.secret_mode();
        let protect = !matches!(mode, SecretMode::Local) && !data.is_empty();
        let auth = data.auth.as_ref().map(|credentials| StoredAuth {
            user: credentials.user.clone(),
            password: if protect {
                String::new()
            } else {
                credentials.password.clone()
            },
            keychain: protect,
        });
        if !protect {
            return commit(auth.as_ref(), &data.headers, None);
        }
        let key = self.inner.db.fresh_secret_key()?;
        mode.write_verified(&key, self.inner.db.credential_owner(id), data)?;
        let result = commit(auth.as_ref(), &[], Some(&key));
        if result.is_err() {
            mode.remove(&key);
        }
        result
    }

    fn remove_request(&self, task: &TaskInfo) {
        if let Some(key) = &task.secret_ref {
            let mode = self.secret_mode();
            let owner = self.inner.db.credential_owner(task.id);
            if mode.load(key, &owner, &task.url).is_ok() {
                mode.remove(key);
            } else {
                tracing::warn!(task = %task.id, "could not confirm credential ownership; kept stored credentials");
            }
        }
    }

    fn load_request(&self, task: &TaskInfo) -> Result<RequestSecrets> {
        let mode = self.secret_mode();
        if let Some(key) = &task.secret_ref {
            let data = mode.load(key, &self.inner.db.credential_owner(task.id), &task.url)?;
            if data.auth.as_ref().map(|a| &a.user) != task.auth_user.as_ref() {
                return Err(credential_error());
            }
            return Ok(data);
        }
        let auth = self.inner.db.task_auth(task.id)?;
        if auth.as_ref().is_some_and(|a| a.keychain) {
            return Err(credential_error());
        }
        let credentials = auth.map(|a| crate::Credentials::new(a.user, a.password));
        let (_, data) = RequestSecrets::from_request(&task.url, credentials, task.headers.clone())?;
        if !data.is_empty() && !matches!(mode, SecretMode::Local) {
            return Err(credential_error());
        }
        Ok(data)
    }

    fn migrate_credentials(&self, id: Option<TaskId>) -> Result<()> {
        let mode = self.secret_mode();
        if matches!(mode, SecretMode::Local) {
            return Ok(());
        }
        let mut migrated = false;
        for old in self.inner.db.legacy_requests(id)? {
            match self.migrate_request(&old, &mode) {
                Ok(changed) => migrated |= changed,
                Err(error) if id.is_some() => return Err(error),
                Err(_) => {
                    // A locked vault must not prevent unrelated public tasks
                    // from starting. Keep the old fields available for retry.
                    self.inner.db.stop_legacy_request(old.id)?;
                    tracing::warn!(task = %old.id, "could not migrate task credentials");
                }
            }
        }
        if migrated {
            self.inner.db.checkpoint_credentials();
        }
        Ok(())
    }

    fn migrate_request(&self, old: &db::LegacyRequest, mode: &SecretMode) -> Result<bool> {
        let stored: Option<StoredAuth> = old
            .auth
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| credential_error())?;
        let auth = match stored {
            Some(a) => {
                if a.user.is_empty() {
                    return Err(credential_error());
                }
                // Numeric keys were shared by all old databases. Read only:
                // deleting one could invalidate a different legacy database.
                let password = if a.keychain {
                    mode.read(&format!("task-{}", old.id))?
                } else {
                    a.password
                };
                Some(crate::Credentials::new(a.user, password))
            }
            None => None,
        };
        let headers = serde_json::from_str(&old.headers).map_err(|_| credential_error())?;
        let (url, data) = RequestSecrets::from_request(&old.url, auth, headers)?;
        let state_url = old
            .state_url
            .as_deref()
            .map(|value| {
                RequestSecrets::from_request(value, None, Vec::new()).map(|(clean, _)| clean)
            })
            .transpose()?;
        if data.is_empty() && old.state_url == state_url {
            return Ok(false);
        }
        self.save_request(old.id, &data, |auth, _, key| {
            self.inner
                .db
                .protect_legacy_request(old, &url, state_url.as_deref(), auth, key)
        })?;
        Ok(true)
    }

    /// Explicit ffmpeg path (settings); `None` = search at runtime.
    pub fn set_ffmpeg(&self, path: Option<PathBuf>) {
        if let Ok(mut f) = self.inner.ffmpeg.lock() {
            *f = path;
        }
    }

    fn ffmpeg(&self) -> Option<PathBuf> {
        self.inner.ffmpeg.lock().ok().and_then(|f| f.clone())
    }

    /// Explicit yt-dlp path (settings); `None` = search at runtime.
    pub fn set_ytdlp(&self, path: Option<PathBuf>) {
        if let Ok(mut f) = self.inner.ytdlp.lock() {
            *f = path;
        }
    }

    pub fn ytdlp(&self) -> Option<PathBuf> {
        self.inner.ytdlp.lock().ok().and_then(|f| f.clone())
    }

    fn finish(
        &self,
        id: TaskId,
        result: Result<crate::Completed>,
        reason: Option<StopReason>,
    ) -> Result<()> {
        match result {
            Ok(done) => {
                let name = done.path.file_name().unwrap_or_default().to_string_lossy();
                let categories = self.categories();
                let category = crate::category::classify(&categories, &name);
                if let Err(error) = self.inner.db.set_completed(id, &done, category) {
                    // The worker is no longer running. A failed delivery must
                    // neither leave a phantom worker nor authorize deletion.
                    return self.set_status(id, TaskStatus::Failed, Some(&error.to_string()));
                }
                tracing::info!(task = %id, path = %done.path.display(), "completed");
                self.emit(Event::Status {
                    id,
                    status: TaskStatus::Completed,
                    error: None,
                });
                Ok(())
            }
            Err(Error::Cancelled) => match reason {
                Some(StopReason::Pause) | None => self.set_status(id, TaskStatus::Paused, None),
                Some(StopReason::Shutdown) => {
                    // Silent: continue on next start.
                    self.inner.db.set_status(id, TaskStatus::Queued, None)
                }
            },
            Err(e) => {
                let msg = e.to_string();
                tracing::warn!(task = %id, error = %msg, "task stopped with error");
                if let Some(401 | 403 | 410) = e.http_status() {
                    return self.set_status(id, TaskStatus::NeedsRefresh, Some(&msg));
                }
                if reason != Some(StopReason::Pause) && e.is_retryable() {
                    let n = self.inner.db.auto_retries(id)? + 1;
                    if n <= self.inner.cfg.max_auto_retries {
                        let at = now() + self.inner.cfg.auto_retry_delay.as_secs() as i64;
                        self.inner.db.set_retry(id, Some(at), n)?;
                    }
                }
                self.set_status(id, TaskStatus::Failed, Some(&msg))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offline_manager() -> Manager {
        Manager::with_db(
            Db::open_in_memory().unwrap(),
            Engine::new(Default::default()).unwrap(),
            ManagerConfig {
                autostart: false,
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[tokio::test]
    async fn replacing_a_published_file_before_commit_does_not_transfer_ownership() {
        use crate::file_identity::Identity;
        use std::fs;

        let m = offline_manager();
        let dir = std::env::temp_dir().join(m.db().fresh_secret_key().unwrap());
        fs::create_dir(&dir).unwrap();
        let id = m
            .add(NewTask::new("https://example.invalid/out", &dir))
            .unwrap();
        let target = dir.join("out");
        m.db()
            .set_status(id, TaskStatus::Downloading, None)
            .unwrap();
        m.db().set_started(id, &target, Some(4), true).unwrap();
        fs::write(&target, b"file").unwrap();
        let file = fs::File::open(&target).unwrap();
        let file_stamp = Identity::opened(&file, true).unwrap().stamp();
        drop(file);
        let done = crate::Completed {
            path: target.clone(),
            file_stamp,
            size: 4,
            resumed_from: 0,
            resumable: true,
            connections: 1,
        };
        fs::rename(&target, dir.join("moved")).unwrap();
        fs::write(&target, b"mine").unwrap();
        let mut events = m.subscribe();
        m.finish(id, Ok(done), None).unwrap();
        let t = m.task(id).unwrap().unwrap();
        assert_eq!(t.status, TaskStatus::Failed);
        assert!(t.completed_at.is_none());
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Status {
                status: TaskStatus::Failed,
                ..
            })
        ));
        assert!(m.verified_target(id).is_err());
        m.remove(id, true).await.unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"mine");
        assert_eq!(fs::read(dir.join("moved")).unwrap(), b"file");
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn stop_queue_pauses_pending_work_before_waiting_for_a_worker() {
        let m = offline_manager();
        let new_task = || {
            m.add(NewTask::new("https://example.invalid/never", "."))
                .unwrap()
        };
        let active = new_task();
        let queued = new_task();
        let retry = new_task();
        m.db()
            .set_status(active, TaskStatus::Downloading, None)
            .unwrap();
        m.db().set_status(retry, TaskStatus::Failed, None).unwrap();
        m.db().set_retry(retry, Some(1), 1).unwrap();
        let cancel = CancelToken::new();
        let stopped = CancelToken::new();
        m.running().insert(
            active,
            Running {
                queue: DEFAULT_QUEUE,
                cancel: cancel.clone(),
                progress: Progress::new(),
                rate: RateLimiter::new(0),
                stop: None,
                stopped: stopped.clone(),
            },
        );
        let flush = async {
            cancel.cancelled().await;
            assert!(m.db().queued(DEFAULT_QUEUE).unwrap().is_empty());
            assert_eq!(m.retry_pending_after_wake().unwrap(), 0);
            let r = m.running().remove(&active).unwrap();
            assert_eq!(r.stop, Some(StopReason::Pause));
            m.finish(active, Err(Error::Cancelled), r.stop).unwrap();
            stopped.cancel();
        };
        let (count, ()) = tokio::join!(m.stop_queue(DEFAULT_QUEUE), flush);
        assert_eq!(count.unwrap(), 3);
        for id in [active, queued, retry] {
            assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Paused);
        }
    }

    #[test]
    fn status_roundtrip() {
        for s in [
            TaskStatus::Queued,
            TaskStatus::Downloading,
            TaskStatus::Paused,
            TaskStatus::Completed,
            TaskStatus::Failed,
            TaskStatus::NeedsRefresh,
        ] {
            assert_eq!(TaskStatus::parse(s.as_str()), Some(s));
        }
        assert_eq!(TaskStatus::parse("bogus"), None);
    }

    #[test]
    fn db_tasks_and_queues() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.queues().unwrap()[0].name, "main");
        let q = db.create_queue("night", 1).unwrap();
        let id = db
            .insert_task(
                TaskId(1),
                &NewRow {
                    url: "http://x/a",
                    dir: Path::new("/tmp"),
                    file_name: None,
                    queue: q,
                    status: TaskStatus::Queued,
                    connections: 4,
                    headers: &[("Cookie".into(), "a=b".into())],
                    category: "other",
                    media: None,
                    auth: None,
                    secret_ref: None,
                    checksum: None,
                    overwrite: false,
                },
            )
            .unwrap();
        let t = db.task(id).unwrap().unwrap();
        assert_eq!(t.queue, q);
        assert_eq!(t.headers, vec![("Cookie".to_string(), "a=b".to_string())]);
        assert_eq!(db.queued(q).unwrap(), vec![id]);
        db.set_status(id, TaskStatus::Downloading, None).unwrap();
        assert_eq!(db.recover().unwrap(), 1);
        assert_eq!(db.task(id).unwrap().unwrap().status, TaskStatus::Queued);
    }

    #[test]
    fn db_state_roundtrip() {
        use crate::state::{STATE_VERSION, SavedState};
        use crate::store::StateStore;
        let db = Db::open_in_memory().unwrap();
        let id = db
            .insert_task(
                TaskId(1),
                &NewRow {
                    url: "http://x/a",
                    dir: Path::new("/tmp"),
                    file_name: None,
                    queue: DEFAULT_QUEUE,
                    status: TaskStatus::Queued,
                    connections: 4,
                    headers: &[],
                    category: "other",
                    media: None,
                    auth: None,
                    secret_ref: None,
                    checksum: None,
                    overwrite: false,
                },
            )
            .unwrap();
        let store = TaskStore { db: db.clone(), id };
        assert_eq!(store.load(Path::new("/tmp/a")).unwrap(), None);
        let st = SavedState {
            version: STATE_VERSION,
            url: "http://x/a".into(),
            resource_id: Some("a".repeat(64)),
            size: 100,
            etag: Some("\"e\"".into()),
            last_modified: None,
            file_stamp: None,
            segments: vec![
                SegmentState {
                    start: 0,
                    pos: 30,
                    end: 60,
                },
                SegmentState {
                    start: 60,
                    pos: 70,
                    end: 100,
                },
            ],
        };
        store.save(Path::new("/tmp/a"), &st).unwrap();
        let mut invalid = st.clone();
        invalid.segments[1].start -= 1;
        assert!(store.save(Path::new("/tmp/a"), &invalid).is_err());
        assert_eq!(store.load(Path::new("/ignored")).unwrap(), Some(st));
        let t = db.task(id).unwrap().unwrap();
        assert_eq!(t.downloaded, 40);
        assert_eq!(t.target, Some(PathBuf::from("/tmp/a")));
        store.clear(Path::new("/tmp/a")).unwrap();
        assert_eq!(store.load(Path::new("/tmp/a")).unwrap(), None);
        assert_eq!(db.task(id).unwrap().unwrap().downloaded, 0);
    }
}
