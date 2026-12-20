//! SQLite persistence for tasks, queues and per-segment progress
//! (SPEC §3.3: progress is written about once per second, not per chunk).

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{QueueId, QueueInfo, TaskId, TaskInfo, TaskStatus};
use crate::{
    Error, Result,
    progress::SegmentState,
    state::{STATE_VERSION, SavedState},
    store::StateStore,
};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS queues (
    id             INTEGER PRIMARY KEY,
    name           TEXT NOT NULL UNIQUE,
    max_concurrent INTEGER NOT NULL DEFAULT 3
);
INSERT OR IGNORE INTO queues (id, name, max_concurrent) VALUES (1, 'main', 3);
CREATE TABLE IF NOT EXISTS tasks (
    id            INTEGER PRIMARY KEY,
    url           TEXT NOT NULL,
    dir           TEXT NOT NULL,
    file_name     TEXT,
    target        TEXT,
    queue_id      INTEGER NOT NULL REFERENCES queues(id),
    position      REAL NOT NULL,
    status        TEXT NOT NULL,
    connections   INTEGER NOT NULL,
    headers       TEXT NOT NULL DEFAULT '[]',
    rate_limit    INTEGER NOT NULL DEFAULT 0,
    size          INTEGER,
    downloaded    INTEGER NOT NULL DEFAULT 0,
    resumable     INTEGER,
    state_url     TEXT,
    etag          TEXT,
    last_modified TEXT,
    error         TEXT,
    retry_at      INTEGER,
    auto_retries  INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL,
    completed_at  INTEGER,
    category      TEXT NOT NULL DEFAULT 'other',
    media         TEXT,
    auth          TEXT,
    checksum      TEXT,
    file_stamp    TEXT,
    overwrite     INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS tasks_queue ON tasks (queue_id, position);
CREATE TABLE IF NOT EXISTS segments (
    task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    start   INTEGER NOT NULL,
    pos     INTEGER NOT NULL,
    end     INTEGER NOT NULL,
    PRIMARY KEY (task_id, start)
);
"#;

/// Add columns introduced after a database was created.
fn migrate(conn: &Connection) -> Result<()> {
    let mut st = conn.prepare("PRAGMA table_info(tasks)")?;
    let cols: Vec<String> = st
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    if !cols.iter().any(|c| c == "category") {
        conn.execute(
            "ALTER TABLE tasks ADD COLUMN category TEXT NOT NULL DEFAULT 'other'",
            [],
        )?;
    }
    for col in ["media", "auth", "checksum", "file_stamp"] {
        if !cols.iter().any(|c| c == col) {
            conn.execute(&format!("ALTER TABLE tasks ADD COLUMN {col} TEXT"), [])?;
        }
    }
    if !cols.iter().any(|c| c == "overwrite") {
        conn.execute(
            "ALTER TABLE tasks ADD COLUMN overwrite INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn db_err(e: rusqlite::Error) -> Error {
    Error::State(format!("database: {e}"))
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        db_err(e)
    }
}

/// Fields for a new task row.
pub(crate) struct NewRow<'a> {
    pub url: &'a str,
    pub dir: &'a Path,
    pub file_name: Option<&'a str>,
    pub queue: QueueId,
    pub status: TaskStatus,
    pub connections: usize,
    pub headers: &'a [(String, String)],
    pub category: &'a str,
    pub media: Option<&'a super::MediaSpec>,
    pub auth: Option<&'a crate::auth::StoredAuth>,
    pub checksum: Option<&'a crate::Checksum>,
    pub overwrite: bool,
}

pub(super) enum Placement {
    Index(usize),
    Before(Option<TaskId>),
}

/// A path is not a permanent file identity. For a live partial only the
/// file identity and preallocated length are stable across crash recovery.
/// For completed files, also protect in-place edits since completion.
fn file_stamp(path: &Path, finished: bool) -> Option<String> {
    let m = path.symlink_metadata().ok()?;
    if !m.is_file() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        if m.nlink() != 1 {
            return None;
        }
        format!("{}:{}", m.dev(), m.ino())
    };
    #[cfg(not(unix))]
    let identity = format!("{:?}", m.created().ok()?);
    let modified = if finished {
        m.modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos()
    } else {
        0
    };
    Some(format!("{identity}:{}:{modified}", m.len()))
}

/// Thread-safe handle to the database.
#[derive(Debug)]
pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Arc<Self>> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// Inspect an existing database without running migrations or crash recovery.
    pub fn snapshot(path: &Path) -> Result<Arc<Self>> {
        if !path.try_exists()? {
            return Self::open_in_memory();
        }
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Arc::new(Self {
            conn: Mutex::new(conn),
        }))
    }

    /// Keep a separate advisory lock file. SQLite owns its own locking
    /// protocol. The OS releases this lock even when a downloader is killed.
    pub(super) fn claim_manager(&self) -> Result<Option<std::fs::File>> {
        let Some(path) = self
            .lock()
            .path()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
        else {
            return Ok(None);
        };
        let mut name = path.canonicalize()?.into_os_string();
        name.push(".manager.lock");
        let file = std::fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(name)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => Err(Error::State(
                "another YDM instance is managing this database; use that instance or close it first".into()
            )),
            Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }

    pub fn open_in_memory() -> Result<Arc<Self>> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Arc<Self>> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', '1')",
            [],
        )?;
        Ok(Arc::new(Self {
            conn: Mutex::new(conn),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Preserve the ID high water mark in older databases without rebuilding
    /// tables to add AUTOINCREMENT. Always called in the deletion transaction.
    fn remember_deleted(tx: &rusqlite::Transaction<'_>, key: &str, id: i64) -> Result<()> {
        if tx.execute(
            "INSERT INTO meta(key,value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=MAX(CAST(value AS INTEGER), ?2)",
            params![key, id],
        )? != 1
        {
            return Err(Error::State("could not reserve deleted ID".into()));
        }
        Ok(())
    }

    // ---- queues ----------------------------------------------------------

    pub fn create_queue(&self, name: &str, max_concurrent: usize) -> Result<QueueId> {
        let c = self.lock();
        c.execute(
            "INSERT INTO queues (id, name, max_concurrent)
             VALUES (MAX(COALESCE((SELECT MAX(id) FROM queues), 0),
                         COALESCE((SELECT CAST(value AS INTEGER) FROM meta
                                   WHERE key='highest_deleted_queue'), 0)) + 1,
                     ?1, ?2)",
            params![name, max_concurrent as i64],
        )?;
        Ok(QueueId(c.last_insert_rowid()))
    }

    fn require_custom_queue(tx: &rusqlite::Transaction<'_>, id: QueueId) -> Result<()> {
        if id == super::DEFAULT_QUEUE {
            return Err(Error::State("queue_default".into()));
        }
        if !tx
            .prepare("SELECT 1 FROM queues WHERE id=?1")?
            .exists([id.0])?
        {
            return Err(Error::State("queue_not_found".into()));
        }
        Ok(())
    }

    pub(super) fn rename_queue(&self, id: QueueId, name: &str) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        Self::require_custom_queue(&tx, id)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::State("queue_name_empty".into()));
        }
        if name.chars().count() > 64 {
            return Err(Error::State("queue_name_too_long".into()));
        }
        // Existing CLI-created names may include surrounding Unicode whitespace.
        {
            let mut names = tx.prepare("SELECT name FROM queues WHERE id<>?1")?;
            for other in names.query_map([id.0], |row| row.get::<_, String>(0))? {
                if other?.trim() == name {
                    return Err(Error::State("queue_name_taken".into()));
                }
            }
        }
        if tx.execute("UPDATE queues SET name=?2 WHERE id=?1", params![id.0, name])? != 1 {
            return Err(Error::State("queue_not_found".into()));
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn delete_empty_queue(&self, id: QueueId) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        Self::require_custom_queue(&tx, id)?;
        if tx.execute(
            "DELETE FROM queues WHERE id=?1 AND NOT EXISTS
             (SELECT 1 FROM tasks WHERE queue_id=?1)",
            [id.0],
        )? != 1
        {
            return Err(Error::State("queue_not_empty".into()));
        }
        Self::remember_deleted(&tx, "highest_deleted_queue", id.0)?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_queue_limit(&self, id: QueueId, max_concurrent: usize) -> Result<()> {
        self.lock().execute(
            "UPDATE queues SET max_concurrent = ?2 WHERE id = ?1",
            params![id.0, max_concurrent.max(1) as i64],
        )?;
        Ok(())
    }

    pub fn queues(&self) -> Result<Vec<QueueInfo>> {
        let c = self.lock();
        let mut st = c.prepare("SELECT id, name, max_concurrent FROM queues ORDER BY id")?;
        let rows = st.query_map([], |r| {
            Ok(QueueInfo {
                id: QueueId(r.get(0)?),
                name: r.get(1)?,
                max_concurrent: r.get::<_, i64>(2)? as usize,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn queue_exists(&self, id: QueueId) -> Result<bool> {
        Ok(self
            .lock()
            .query_row("SELECT 1 FROM queues WHERE id = ?1", [id.0], |_| Ok(()))
            .optional()?
            .is_some())
    }

    // ---- tasks -----------------------------------------------------------

    pub(crate) fn insert_task(&self, t: &NewRow<'_>) -> Result<TaskId> {
        let headers = serde_json::to_string(t.headers).map_err(|e| Error::State(e.to_string()))?;
        let media = t
            .media
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::State(e.to_string()))?;
        let auth = t
            .auth
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::State(e.to_string()))?;
        let checksum = t.checksum.map(ToString::to_string);
        let c = self.lock();
        let pos: f64 = c.query_row(
            "SELECT COALESCE(MAX(position), 0) + 1 FROM tasks WHERE queue_id = ?1",
            [t.queue.0],
            |r| r.get(0),
        )?;
        // SQLite normally recycles the highest deleted rowid. A delayed
        // command (including a move relative to an anchor) must never be
        // applied to a different task. This also covers pre-existing tables.
        c.execute(
            "INSERT INTO tasks (id, url, dir, file_name, queue_id, position, status, connections,
                                headers, created_at, category, media, auth, checksum, overwrite)
             VALUES (MAX(COALESCE((SELECT MAX(id) FROM tasks), 0),
                         COALESCE((SELECT CAST(value AS INTEGER) FROM meta
                                   WHERE key='highest_deleted_task'), 0)) + 1,
                     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                t.url,
                t.dir.to_string_lossy(),
                t.file_name,
                t.queue.0,
                pos,
                t.status.as_str(),
                t.connections as i64,
                headers,
                now(),
                t.category,
                media,
                auth,
                checksum,
                t.overwrite
            ],
        )?;
        Ok(TaskId(c.last_insert_rowid()))
    }

    fn row_to_task(r: &Row<'_>) -> rusqlite::Result<TaskInfo> {
        let headers: String = r.get("headers")?;
        // A read-only CLI snapshot may predate any of the additive migrations.
        fn migrated<T: rusqlite::types::FromSql>(
            r: &Row<'_>,
            col: &str,
            fallback: T,
        ) -> rusqlite::Result<T> {
            match r.get(col) {
                Err(rusqlite::Error::InvalidColumnName(_)) => Ok(fallback),
                other => other,
            }
        }
        let status: String = r.get("status")?;
        Ok(TaskInfo {
            id: TaskId(r.get("id")?),
            url: r.get("url")?,
            dir: PathBuf::from(r.get::<_, String>("dir")?),
            file_name: r.get("file_name")?,
            target: r.get::<_, Option<String>>("target")?.map(PathBuf::from),
            queue: QueueId(r.get("queue_id")?),
            position: r.get("position")?,
            status: TaskStatus::parse(&status).unwrap_or(TaskStatus::Failed),
            connections: r.get::<_, i64>("connections")? as usize,
            headers: serde_json::from_str(&headers).unwrap_or_default(),
            rate_limit: r.get::<_, i64>("rate_limit")? as u64,
            size: r.get::<_, Option<i64>>("size")?.map(|v| v as u64),
            downloaded: r.get::<_, i64>("downloaded")? as u64,
            resumable: r.get::<_, Option<bool>>("resumable")?,
            error: r.get("error")?,
            retry_at: migrated(r, "retry_at", None)?,
            created_at: r.get("created_at")?,
            completed_at: r.get("completed_at")?,
            category: migrated(r, "category", "other".to_string())?,
            media: migrated::<Option<String>>(r, "media", None)?
                .and_then(|m| serde_json::from_str(&m).ok()),
            auth_user: migrated::<Option<String>>(r, "auth", None)?
                .and_then(|a| serde_json::from_str::<crate::auth::StoredAuth>(&a).ok())
                .map(|c| c.user),
            checksum: migrated::<Option<String>>(r, "checksum", None)?.and_then(|c| c.parse().ok()),
            overwrite: migrated(r, "overwrite", false)?,
        })
    }

    /// Stored credentials of a task (kept out of [`TaskInfo`] so the
    /// password never reaches the UI).
    pub(crate) fn task_auth(&self, id: TaskId) -> Result<Option<crate::auth::StoredAuth>> {
        let a: Option<Option<String>> = self
            .lock()
            .query_row("SELECT auth FROM tasks WHERE id = ?1", [id.0], |r| r.get(0))
            .optional()?;
        Ok(a.flatten().and_then(|a| serde_json::from_str(&a).ok()))
    }

    pub(crate) fn set_auth(&self, id: TaskId, auth: &crate::auth::StoredAuth) -> Result<()> {
        let json = serde_json::to_string(auth).map_err(|e| Error::State(e.to_string()))?;
        self.lock().execute(
            "UPDATE tasks SET auth = ?2 WHERE id = ?1",
            params![id.0, json],
        )?;
        Ok(())
    }

    pub fn task(&self, id: TaskId) -> Result<Option<TaskInfo>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT * FROM tasks WHERE id = ?1",
                [id.0],
                Self::row_to_task,
            )
            .optional()?)
    }

    pub fn tasks(&self) -> Result<Vec<TaskInfo>> {
        let c = self.lock();
        let mut st = c.prepare("SELECT * FROM tasks ORDER BY queue_id, position")?;
        let rows = st.query_map([], Self::row_to_task)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Queued tasks of a queue in order.
    pub fn queued(&self, queue: QueueId) -> Result<Vec<TaskId>> {
        let c = self.lock();
        let mut st = c.prepare(
            "SELECT id FROM tasks WHERE queue_id = ?1 AND status = 'queued' ORDER BY position",
        )?;
        let rows = st.query_map([queue.0], |r| Ok(TaskId(r.get(0)?)))?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn set_status(&self, id: TaskId, status: TaskStatus, error: Option<&str>) -> Result<()> {
        self.lock().execute(
            "UPDATE tasks SET status = ?2, error = ?3 WHERE id = ?1",
            params![id.0, status.as_str(), error],
        )?;
        Ok(())
    }

    pub fn set_retry(&self, id: TaskId, retry_at: Option<i64>, auto_retries: u32) -> Result<()> {
        self.lock().execute(
            "UPDATE tasks SET retry_at = ?2, auto_retries = ?3 WHERE id = ?1",
            params![id.0, retry_at, auto_retries],
        )?;
        Ok(())
    }

    pub fn auto_retries(&self, id: TaskId) -> Result<u32> {
        Ok(self.lock().query_row(
            "SELECT auto_retries FROM tasks WHERE id = ?1",
            [id.0],
            |r| r.get(0),
        )?)
    }

    /// A retry counter records past attempts. Only a deadline schedules future work.
    pub fn retry_pending(&self, id: TaskId) -> Result<bool> {
        Ok(self.lock().query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id = ?1 AND status = 'failed' AND retry_at IS NOT NULL)",
            [id.0], |row| row.get(0),
        )?)
    }

    pub(super) fn busy(&self) -> Result<bool> {
        Ok(self.lock().query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE status IN ('queued','downloading')
             OR (status = 'failed' AND retry_at IS NOT NULL))",
            [],
            |row| row.get(0),
        )?)
    }

    /// Claim only a still-queued row. A stale scheduler snapshot cannot
    /// override a pause or start a second worker for the same task.
    pub(super) fn claim_queued(&self, id: TaskId) -> Result<bool> {
        Ok(self.lock().execute(
            "UPDATE tasks SET status='downloading', error=NULL WHERE id=?1 AND status='queued'",
            [id.0],
        )? == 1)
    }

    /// Keep the check and claim in a single statement. The retry counter
    /// survives both scheduled retries and early retries after wake.
    pub(super) fn queue_retries(&self, through: i64) -> Result<Vec<TaskId>> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let ids = tx
            .prepare(
                "UPDATE tasks SET status='queued', error=NULL, retry_at=NULL
                 WHERE status='failed' AND retry_at IS NOT NULL AND retry_at<=?1
                 RETURNING id",
            )?
            .query_map([through], |row| Ok(TaskId(row.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?;
        tx.commit()?;
        Ok(ids)
    }

    /// Failed tasks whose automatic retry time has come.
    pub fn due_retries(&self, now: i64) -> Result<Vec<TaskId>> {
        let c = self.lock();
        let mut st = c.prepare(
            "SELECT id FROM tasks WHERE status = 'failed' AND retry_at IS NOT NULL AND retry_at <= ?1",
        )?;
        let rows = st.query_map([now], |r| Ok(TaskId(r.get(0)?)))?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Failed tasks in `queue` waiting for an automatic retry.
    pub fn pending_retries(&self, queue: QueueId) -> Result<bool> {
        Ok(self
            .lock()
            .query_row(
                "SELECT 1 FROM tasks WHERE queue_id = ?1 AND status = 'failed'
                 AND retry_at IS NOT NULL LIMIT 1",
                [queue.0],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Local wall-clock time from SQLite (which uses the C library's
    /// time-zone rules), so the engine needs no time-zone dependency.
    pub fn local_time(&self) -> Result<crate::schedule::LocalTime> {
        let (w, h, m): (i64, i64, i64) = self.lock().query_row(
            "SELECT CAST(strftime('%w','now','localtime') AS INTEGER),
                    CAST(strftime('%H','now','localtime') AS INTEGER),
                    CAST(strftime('%M','now','localtime') AS INTEGER)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        // SQLite: 0 = Sunday. Ours: 0 = Monday.
        Ok(crate::schedule::LocalTime::new(
            ((w + 6) % 7) as u8,
            h as u16,
            m as u16,
        ))
    }

    pub fn set_started(
        &self,
        id: TaskId,
        target: &Path,
        size: Option<u64>,
        resumable: bool,
    ) -> Result<()> {
        self.lock().execute(
            "UPDATE tasks SET target = ?2, size = ?3, resumable = ?4 WHERE id = ?1",
            params![
                id.0,
                target.to_string_lossy(),
                size.map(|s| s as i64),
                resumable
            ],
        )?;
        Ok(())
    }

    /// Whether a task other than `except` that has not finished saves to
    /// `path` (its partial data or merge output would be there).
    pub fn target_in_use(&self, path: &Path, except: TaskId) -> Result<bool> {
        Ok(self
            .lock()
            .query_row(
                "SELECT 1 FROM tasks WHERE (target = ?1 OR target || '.part' = ?1 OR target = ?1 || '.part')
                 AND id != ?2 AND status != 'completed'
                 LIMIT 1",
                params![path.to_string_lossy(), except.0],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Forget everything about an earlier attempt (destination, progress,
    /// errors) and queue the task to start from scratch.
    pub fn reset(&self, id: TaskId) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM segments WHERE task_id = ?1", [id.0])?;
        tx.execute(
            "UPDATE tasks SET status = 'queued', target = NULL, size = NULL, downloaded = 0,
                    file_stamp = NULL, resumable = NULL, state_url = NULL, etag = NULL, last_modified = NULL,
                    error = NULL, retry_at = NULL, auto_retries = 0, completed_at = NULL
             WHERE id = ?1",
            [id.0],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_completed(&self, id: TaskId, path: &Path, size: u64) -> Result<()> {
        self.lock().execute(
            "UPDATE tasks SET status = 'completed', target = ?2, size = ?3, downloaded = ?3,
                    error = NULL, retry_at = NULL, auto_retries = 0, completed_at = ?4, file_stamp = ?5
             WHERE id = ?1",
            params![id.0, path.to_string_lossy(), size as i64, now(), file_stamp(path, true)],
        )?;
        Ok(())
    }

    /// None means an old database with no proof of ownership. Never use a
    /// missing stamp to authorize deletion of an existing file.
    pub(super) fn same_file(
        &self,
        id: TaskId,
        path: &Path,
        finished: bool,
    ) -> Result<Option<bool>> {
        let stamp: Option<String> = self.lock().query_row(
            "SELECT file_stamp FROM tasks WHERE id = ?1",
            [id.0],
            |row| row.get(0),
        )?;
        Ok(stamp.map(|s| file_stamp(path, finished).as_ref() == Some(&s)))
    }

    pub fn set_category(&self, id: TaskId, category: &str) -> Result<()> {
        self.lock().execute(
            "UPDATE tasks SET category = ?2 WHERE id = ?1",
            params![id.0, category],
        )?;
        Ok(())
    }

    /// Unfinished tasks with the same URL, or any task whose target has
    /// this path (duplicate detection, SPEC §4).
    pub fn find_duplicates(&self, url: &str, target: Option<&Path>) -> Result<Vec<TaskId>> {
        let c = self.lock();
        let mut st = c.prepare(
            "SELECT id FROM tasks WHERE url = ?1 OR (?2 IS NOT NULL AND target = ?2) ORDER BY id",
        )?;
        let t = target.map(|p| p.to_string_lossy().into_owned());
        let rows = st.query_map(params![url, t], |r| Ok(TaskId(r.get(0)?)))?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub(super) fn queue_refresh(
        &self,
        task: &TaskInfo,
        url: &str,
        headers: &[(String, String)],
        clear_auth: bool,
    ) -> Result<()> {
        let json = serde_json::to_string(headers).map_err(|e| Error::State(e.to_string()))?;
        // A probe may span a pause, retry, edit or removal. Compare the
        // snapshot in the same transaction that replaces the request.
        let mut c = self.lock();
        let tx = c.transaction()?;
        let current = tx
            .query_row(
                "SELECT * FROM tasks WHERE id=?1",
                [task.id.0],
                Self::row_to_task,
            )
            .optional()?;
        if current.as_ref() != Some(task) {
            return Err(Error::State("task_changed".into()));
        }
        let changed = tx.execute(
            "UPDATE tasks SET url=?2, headers=?3, auth=CASE WHEN ?4 THEN NULL ELSE auth END,
                status='queued', error=NULL, retry_at=NULL, auto_retries=0 WHERE id=?1",
            params![task.id.0, url, json, clear_auth],
        )?;
        if changed != 1 {
            return Err(Error::State("task_changed".into()));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_url(&self, id: TaskId, url: &str) -> Result<()> {
        self.lock().execute(
            "UPDATE tasks SET url = ?2 WHERE id = ?1",
            params![id.0, url],
        )?;
        Ok(())
    }

    pub fn set_rate_limit(&self, id: TaskId, bps: u64) -> Result<()> {
        self.lock().execute(
            "UPDATE tasks SET rate_limit = ?2 WHERE id = ?1",
            params![id.0, bps as i64],
        )?;
        Ok(())
    }

    pub fn set_position(&self, id: TaskId, queue: QueueId, position: f64) -> Result<()> {
        self.lock().execute(
            "UPDATE tasks SET queue_id = ?2, position = ?3 WHERE id = ?1",
            params![id.0, queue.0, position],
        )?;
        Ok(())
    }

    /// Resolve an anchor against the full queue and commit both queue orders
    /// together. A stale UI snapshot must not turn a missing anchor into "last".
    pub(super) fn move_task(&self, id: TaskId, queue: QueueId, placement: Placement) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let (source, old_position) = tx
            .query_row(
                "SELECT queue_id, position FROM tasks WHERE id=?1",
                [id.0],
                |r| Ok((QueueId(r.get(0)?), r.get::<_, f64>(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::State(format!("no such task {id}")))?;
        if !tx
            .prepare("SELECT 1 FROM queues WHERE id=?1")?
            .exists([queue.0])?
        {
            return Err(Error::State(format!("no such queue {queue}")));
        }
        {
            let mut rows = tx.prepare(
                "SELECT id, position FROM tasks WHERE queue_id=?1 AND id<>?2 ORDER BY position, id",
            )?;
            let mut update = tx.prepare("UPDATE tasks SET queue_id=?2, position=?3 WHERE id=?1")?;
            for q in std::iter::once(queue).chain((source != queue).then_some(source)) {
                let mut order = rows
                    .query_map(params![q.0, id.0], |r| {
                        Ok((TaskId(r.get(0)?), r.get::<_, f64>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                if q == queue {
                    let index = match placement {
                        Placement::Index(i) => i.min(order.len()),
                        Placement::Before(None) => order.len(),
                        Placement::Before(Some(anchor)) => order
                            .iter()
                            .position(|&(i, _)| i == anchor)
                            .ok_or_else(|| {
                                Error::State(format!("invalid anchor {anchor} in queue {queue}"))
                            })?,
                    };
                    order.insert(index, (id, old_position));
                }
                for (i, (task, old)) in order.into_iter().enumerate() {
                    let position = (i + 1) as f64;
                    if old == position && (task != id || source == queue) {
                        continue;
                    }
                    if update.execute(params![task.0, q.0, position])? != 1 {
                        return Err(Error::State(format!("could not move task {task}")));
                    }
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_task(&self, id: TaskId) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        if tx.execute("DELETE FROM tasks WHERE id = ?1", [id.0])? == 1 {
            Self::remember_deleted(&tx, "highest_deleted_task", id.0)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Crash recovery: tasks left `downloading` by a crashed process go back
    /// to the queue. Returns how many were recovered.
    pub fn recover(&self) -> Result<usize> {
        Ok(self.lock().execute(
            "UPDATE tasks SET status = 'queued' WHERE status = 'downloading'",
            [],
        )?)
    }

    // ---- resume state ----------------------------------------------------

    fn load_state(&self, id: TaskId) -> Result<Option<SavedState>> {
        let c = self.lock();
        let head = c
            .query_row(
                "SELECT state_url, size, etag, last_modified FROM tasks WHERE id = ?1",
                [id.0],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((Some(url), Some(size), etag, last_modified)) = head else {
            return Ok(None);
        };
        let mut st =
            c.prepare("SELECT start, pos, end FROM segments WHERE task_id = ?1 ORDER BY start")?;
        let segments = st
            .query_map([id.0], |r| {
                Ok(SegmentState {
                    start: r.get::<_, i64>(0)? as u64,
                    pos: r.get::<_, i64>(1)? as u64,
                    end: r.get::<_, i64>(2)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if segments.is_empty() {
            return Ok(None);
        }
        Ok(Some(SavedState {
            version: STATE_VERSION,
            url,
            size: size as u64,
            etag,
            last_modified,
            segments,
        }))
    }

    fn save_state(&self, id: TaskId, target: &Path, s: &SavedState) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        tx.execute(
            "UPDATE tasks SET target = ?2, state_url = ?3, size = ?4, etag = ?5,
                    last_modified = ?6, downloaded = ?7, resumable = 1,
                    file_stamp = CASE WHEN state_url IS NULL THEN ?8 ELSE COALESCE(file_stamp, ?8) END
             WHERE id = ?1",
            params![
                id.0,
                target.to_string_lossy(),
                s.url,
                s.size as i64,
                s.etag,
                s.last_modified,
                s.downloaded() as i64,
                file_stamp(&crate::filename::part_path(target), false)
            ],
        )?;
        tx.execute("DELETE FROM segments WHERE task_id = ?1", [id.0])?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO segments (task_id, start, pos, end) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for seg in &s.segments {
                ins.execute(params![
                    id.0,
                    seg.start as i64,
                    seg.pos as i64,
                    seg.end as i64
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn clear_state(&self, id: TaskId) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM segments WHERE task_id = ?1", [id.0])?;
        tx.execute(
            "UPDATE tasks SET state_url = NULL, etag = NULL, last_modified = NULL WHERE id = ?1",
            [id.0],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn segments(&self, id: TaskId) -> Result<Vec<SegmentState>> {
        Ok(self.load_state(id)?.map(|s| s.segments).unwrap_or_default())
    }
}

/// [`StateStore`] for one task, backed by the database.
pub(crate) struct TaskStore {
    pub db: Arc<Db>,
    pub id: TaskId,
}

impl StateStore for TaskStore {
    fn load(&self, target: &Path) -> Result<Option<SavedState>> {
        let state = self.db.load_state(self.id)?;
        if state.is_some()
            && self
                .db
                .same_file(self.id, &crate::filename::part_path(target), false)?
                == Some(false)
        {
            return Err(Error::State(
                "partial file missing or replaced; restart explicitly".into(),
            ));
        }
        Ok(state)
    }

    fn save(&self, target: &Path, state: &SavedState) -> Result<()> {
        self.db.save_state(self.id, target, state)
    }

    fn clear(&self, _target: &Path) -> Result<()> {
        self.db.clear_state(self.id)
    }
}
