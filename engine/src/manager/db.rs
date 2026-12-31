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
    resource_id   TEXT,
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
    credential_ref TEXT,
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
    for col in [
        "media",
        "auth",
        "checksum",
        "file_stamp",
        "credential_ref",
        "resource_id",
    ] {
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
    // Older versions replaced the URL or headers without rotating the
    // reference, making the new manager replay a stale request on upgrade.
    conn.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS protect_task_request
         BEFORE UPDATE OF url, headers, auth ON tasks
         WHEN OLD.credential_ref IS NOT NULL AND NEW.credential_ref IS OLD.credential_ref
         BEGIN SELECT RAISE(ABORT, 'protected request requires a new credential reference'); END;",
    )?;
    Ok(())
}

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

// Old clients deserialize StoredAuth and interpret keychain=true as
// permission to fetch task-N. Never publish that shape for a protected row.
#[derive(serde::Serialize, serde::Deserialize)]
struct ProtectedLogin {
    protected_user: String,
}

fn encode_auth(auth: Option<&crate::auth::StoredAuth>) -> Result<Option<String>> {
    auth.map(|auth| {
        if auth.keychain {
            serde_json::to_string(&ProtectedLogin {
                protected_user: auth.user.clone(),
            })
        } else {
            serde_json::to_string(auth)
        }
    })
    .transpose()
    .map_err(|_| crate::auth::credential_error())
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
    pub secret_ref: Option<&'a str>,
    pub checksum: Option<&'a crate::Checksum>,
    pub overwrite: bool,
}

pub(super) enum Placement {
    Index(usize),
    Before(Option<TaskId>),
}

/// Read old request fields exactly, including invalid data. Migration must
/// never replace a parse error with an empty password or header list.
pub(super) struct LegacyRequest {
    pub id: TaskId,
    pub url: String,
    pub state_url: Option<String>,
    pub auth: Option<String>,
    pub headers: String,
}

/// A path is not a permanent file identity. For a live partial only the
/// file identity and preallocated length are stable across crash recovery.
/// For completed files, also protect in-place edits since completion.
fn file_stamp(path: &Path, finished: bool) -> Option<String> {
    use crate::file_identity::Identity;
    Identity::at(path, finished).ok().map(Identity::stamp)
}

/// Compare against evidence from the writer. A path lookup after publication
/// can disprove ownership, but must never establish it.
pub(super) fn delivered_size(path: &Path, expected: &str) -> Result<u64> {
    crate::file_identity::Identity::at(path, true)
        .ok()
        .filter(|observed| observed.stamp() == expected)
        .map(|observed| observed.size)
        .ok_or_else(|| Error::State("downloaded file missing or replaced during delivery".into()))
}

fn byte_count(n: u64) -> Result<i64> {
    i64::try_from(n).map_err(|_| Error::State("file size exceeds database limits".into()))
}

fn offset(row: &Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let n = row.get::<_, i64>(index)?;
    u64::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, n))
}

/// Thread-safe handle to the database.
#[derive(Debug)]
pub struct Db {
    conn: Mutex<Connection>,
    path: Option<PathBuf>,
    scope: String,
}

impl Db {
    pub fn open(path: &Path) -> Result<Arc<Self>> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn, Some(path.canonicalize()?))
    }

    /// Inspect an existing database without running migrations or crash recovery.
    pub fn snapshot(path: &Path) -> Result<Arc<Self>> {
        if !path.try_exists()? {
            return Self::open_in_memory();
        }
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::wrap(conn, Some(path.canonicalize()?))
    }

    fn wrap(conn: Connection, path: Option<PathBuf>) -> Result<Arc<Self>> {
        use sha2::{Digest, Sha256};
        // A scope read from an imported database would let the copy access
        // or delete credentials owned by the original installation.
        let scope = match &path {
            Some(p) => crate::auth::hex(&Sha256::digest(p.as_os_str().as_encoded_bytes())),
            None => conn.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?,
        };
        Ok(Arc::new(Self {
            conn: Mutex::new(conn),
            path,
            scope,
        }))
    }

    pub(super) fn credential_owner(&self, id: TaskId) -> String {
        format!("{}:{}", self.scope, id.0)
    }

    /// Keep a separate advisory lock file. SQLite owns its own locking
    /// protocol. The OS releases this lock even when a downloader is killed.
    pub(super) fn claim_manager(&self) -> Result<Option<std::fs::File>> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        let mut name = path.as_os_str().to_owned();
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
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(conn: Connection, path: Option<PathBuf>) -> Result<Arc<Self>> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "secure_delete", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', '1')",
            [],
        )?;
        Self::wrap(conn, path)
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

    pub(super) fn fresh_secret_key(&self) -> Result<String> {
        Ok(self.lock().query_row(
            "SELECT 'task-v2-' || lower(hex(randomblob(16)))",
            [],
            |row| row.get(0),
        )?)
    }

    pub(super) fn legacy_requests(&self, id: Option<TaskId>) -> Result<Vec<LegacyRequest>> {
        let c = self.lock();
        let mut stmt = c.prepare(
            "SELECT id, url, state_url, auth, headers FROM tasks
             WHERE credential_ref IS NULL AND (?1 IS NULL OR id=?1)
               AND (auth IS NOT NULL OR headers<>'[]' OR instr(url,'@')>0 OR instr(state_url,'@')>0)",
        )?;
        let rows = stmt.query_map([id.map(|id| id.0)], |r| {
            Ok(LegacyRequest {
                id: TaskId(r.get(0)?),
                url: r.get(1)?,
                state_url: r.get(2)?,
                auth: r.get(3)?,
                headers: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Atomically replace only the row whose original values were verified.
    pub(super) fn protect_legacy_request(
        &self,
        old: &LegacyRequest,
        url: &str,
        state_url: Option<&str>,
        auth: Option<&crate::auth::StoredAuth>,
        key: Option<&str>,
    ) -> Result<()> {
        let auth = encode_auth(auth)?;
        let changed = self.lock().execute(
            "UPDATE tasks SET url=?6, state_url=?7, auth=?8, headers='[]', credential_ref=?9
             WHERE id=?1 AND url=?2 AND state_url IS ?3 AND auth IS ?4 AND headers=?5 AND credential_ref IS NULL",
            params![old.id.0, old.url, old.state_url, old.auth, old.headers, url, state_url, auth, key],
        )?;
        if changed != 1 {
            return Err(Error::State("task_changed".into()));
        }
        Ok(())
    }

    pub(super) fn stop_legacy_request(&self, id: TaskId) -> Result<()> {
        self.lock().execute(
            "UPDATE tasks SET status='failed', retry_at=NULL, error=?2
             WHERE id=?1 AND credential_ref IS NULL
               AND (status='queued' OR (status='failed' AND retry_at IS NOT NULL))",
            params![id.0, crate::auth::credential_error().to_string()],
        )?;
        Ok(())
    }

    pub(super) fn checkpoint_credentials(&self) {
        // A separate read-only snapshot may temporarily prevent truncation.
        let result = self
            .lock()
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                r.get::<_, i64>(0)
            });
        if !matches!(result, Ok(0)) {
            tracing::warn!("could not truncate SQLite WAL after credential migration");
        }
    }

    /// Called while holding the manager's add lock. No placeholder row is
    /// visible to the scheduler while the credential provider is in use.
    pub(super) fn next_task_id(&self) -> Result<TaskId> {
        Ok(self.lock().query_row(
            "SELECT MAX(COALESCE((SELECT MAX(id) FROM tasks), 0),
                        COALESCE((SELECT CAST(value AS INTEGER) FROM meta
                                  WHERE key='highest_deleted_task'), 0)) + 1",
            [],
            |r| Ok(TaskId(r.get(0)?)),
        )?)
    }

    pub(crate) fn insert_task(&self, id: TaskId, t: &NewRow<'_>) -> Result<TaskId> {
        let headers = serde_json::to_string(t.headers).map_err(|e| Error::State(e.to_string()))?;
        let media = t
            .media
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::State(e.to_string()))?;
        let auth = encode_auth(t.auth)?;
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
        let changed = c.execute(
            "INSERT INTO tasks (id, url, dir, file_name, queue_id, position, status, connections,
                                headers, created_at, category, media, auth, checksum, overwrite, credential_ref)
             VALUES (?16, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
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
                t.overwrite,
                t.secret_ref,
                id.0
            ],
        )?;
        if changed != 1 {
            return Err(Error::State("could not save task".into()));
        }
        Ok(TaskId(c.last_insert_rowid()))
    }

    fn row_to_task(r: &Row<'_>) -> rusqlite::Result<TaskInfo> {
        let headers: String = r.get("headers")?;
        let status: String = r.get("status")?;
        let secret_ref: Option<String> = migrated(r, "credential_ref", None)?;
        let auth_user = migrated::<Option<String>>(r, "auth", None)?.and_then(|value| {
            if secret_ref.is_some() {
                serde_json::from_str::<ProtectedLogin>(&value)
                    .ok()
                    .map(|a| a.protected_user)
            } else {
                serde_json::from_str::<crate::auth::StoredAuth>(&value)
                    .ok()
                    .map(|a| a.user)
            }
        });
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
            secret_ref,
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
            auth_user,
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
        a.flatten()
            .map(|value| serde_json::from_str(&value).map_err(|_| crate::auth::credential_error()))
            .transpose()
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
        let changed = self.lock().execute(
            "UPDATE tasks SET status = ?2, error = ?3 WHERE id = ?1",
            params![id.0, status.as_str(), error],
        )?;
        if changed != 1 {
            return Err(Error::State(format!("could not update task {id}")));
        }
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

    /// Pause waiting work in a single transaction. A failed update must not
    /// clear the retry deadline on a task that was not actually paused.
    pub(super) fn pause_pending(&self, queue: Option<QueueId>) -> Result<Vec<TaskId>> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let ids = tx
            .prepare(
                "UPDATE tasks SET status='paused', error=NULL, retry_at=NULL, auto_retries=0
                 WHERE (?1 IS NULL OR queue_id=?1) AND
                   (status='queued' OR (status='failed' AND retry_at IS NOT NULL))
                 RETURNING id",
            )?
            .query_map([queue.map(|q| q.0)], |row| Ok(TaskId(row.get(0)?)))?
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
                size.map(byte_count).transpose()?,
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
                    file_stamp = NULL, resumable = NULL, state_url = NULL, resource_id = NULL,
                    etag = NULL, last_modified = NULL,
                    error = NULL, retry_at = NULL, auto_retries = 0, completed_at = NULL
             WHERE id = ?1",
            [id.0],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn set_completed(
        &self,
        id: TaskId,
        done: &crate::Completed,
        category: &str,
    ) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let changed = tx.execute(
            "UPDATE tasks SET status = 'completed', target = ?2, size = ?3, downloaded = ?3,
                    error = NULL, retry_at = NULL, auto_retries = 0, completed_at = ?4, file_stamp = ?5,
                    state_url = NULL, resource_id = NULL, etag = NULL, last_modified = NULL,
                    category = CASE WHEN category = ?6 THEN ?7 ELSE category END
             WHERE id = ?1 AND status = 'downloading'",
            params![id.0, done.path.to_string_lossy(), byte_count(done.size)?, now(), done.file_stamp,
                    crate::category::OTHER, category],
        )?;
        if changed != 1 {
            return Err(Error::State(format!("could not complete task {id}")));
        }
        tx.execute("DELETE FROM segments WHERE task_id = ?1", [id.0])?;
        if delivered_size(&done.path, &done.file_stamp)? != done.size {
            return Err(Error::State("downloaded file size changed".into()));
        }
        tx.commit()?;
        Ok(())
    }

    /// Explicit restart/removal may discard a proven partial even when its
    /// segment table is unreadable. Never use a completed file's stamp here.
    pub(super) fn partial_stamp(&self, id: TaskId) -> Result<Option<String>> {
        Ok(self.lock().query_row(
            "SELECT file_stamp FROM tasks WHERE id=?1 AND state_url IS NOT NULL AND status != 'completed'",
            [id.0],
            |row| row.get(0),
        ).optional()?.flatten())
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
        auth: Option<&crate::auth::StoredAuth>,
        secret_ref: Option<&str>,
    ) -> Result<()> {
        let auth = encode_auth(auth)?;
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
            "UPDATE tasks SET url=?2, headers=?3, auth=?4, credential_ref=?5,
                status='queued', error=NULL, retry_at=NULL, auto_retries=0 WHERE id=?1",
            params![task.id.0, url, json, auth, secret_ref],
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
    pub(super) fn move_task(
        &self,
        id: TaskId,
        queue: QueueId,
        placement: Placement,
    ) -> Result<QueueId> {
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
        Ok(source)
    }

    pub fn delete_task(&self, id: TaskId) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        if tx.execute("DELETE FROM tasks WHERE id = ?1", [id.0])? == 1 {
            Self::remember_deleted(&tx, "highest_deleted_task", id.0)?;
        } else if tx
            .prepare("SELECT 1 FROM tasks WHERE id=?1")?
            .exists([id.0])?
        {
            return Err(Error::State("could not delete task".into()));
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

    pub(super) fn load_state(&self, id: TaskId) -> Result<Option<SavedState>> {
        let c = self.lock();
        let head = c
            .query_row("SELECT * FROM tasks WHERE id = ?1", [id.0], |r| {
                Ok((
                    r.get::<_, Option<String>>("state_url")?,
                    r.get::<_, Option<i64>>("size")?,
                    r.get::<_, Option<String>>("etag")?,
                    r.get::<_, Option<String>>("last_modified")?,
                    migrated(r, "file_stamp", None)?,
                    migrated(r, "resource_id", None)?,
                ))
            })
            .optional()?;
        let Some((url, size, etag, last_modified, file_stamp, resource_id)) = head else {
            return Ok(None);
        };
        let mut st =
            c.prepare("SELECT start, pos, end FROM segments WHERE task_id = ?1 ORDER BY start")?;
        let segments = st
            .query_map([id.0], |r| {
                Ok(SegmentState {
                    start: offset(r, 0)?,
                    pos: offset(r, 1)?,
                    end: offset(r, 2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if url.is_none() && segments.is_empty() {
            return Ok(None);
        }
        let (Some(url), Some(size)) = (url, size) else {
            return Err(Error::State("incomplete resume metadata".into()));
        };
        let state = SavedState {
            version: STATE_VERSION,
            url,
            resource_id,
            size: u64::try_from(size).map_err(|_| Error::State("negative resume size".into()))?,
            etag,
            last_modified,
            file_stamp,
            segments,
        };
        state.validate()?;
        Ok(Some(state))
    }

    fn save_state(&self, id: TaskId, target: &Path, s: &SavedState) -> Result<()> {
        s.validate()?;
        let mut c = self.lock();
        let tx = c.transaction()?;
        let changed = tx.execute(
            "UPDATE tasks SET target = ?2, state_url = ?3, size = ?4, etag = ?5,
                    last_modified = ?6, downloaded = ?7,
                    file_stamp = CASE WHEN state_url IS NULL THEN ?8 ELSE COALESCE(file_stamp, ?8) END,
                    resource_id = ?9
             WHERE id = ?1",
            params![
                id.0,
                target.to_string_lossy(),
                s.url,
                byte_count(s.size)?,
                s.etag,
                s.last_modified,
                byte_count(s.downloaded())?,
                s.file_stamp,
                s.resource_id
            ],
        )?;
        if changed != 1 {
            return Err(Error::State(format!("could not save state for task {id}")));
        }
        tx.execute("DELETE FROM segments WHERE task_id = ?1", [id.0])?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO segments (task_id, start, pos, end) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for seg in &s.segments {
                if ins.execute(params![
                    id.0,
                    byte_count(seg.start)?,
                    byte_count(seg.pos)?,
                    byte_count(seg.end)?
                ])? != 1
                {
                    return Err(Error::State(format!(
                        "could not save segment for task {id}"
                    )));
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn clear_state(&self, id: TaskId) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM segments WHERE task_id = ?1", [id.0])?;
        // The part is no longer available. If verification or delivery
        // fails next, do not advertise bytes that cannot be resumed.
        tx.execute(
            "UPDATE tasks SET state_url = NULL, resource_id = NULL,
                    etag = NULL, last_modified = NULL, downloaded = 0,
                    file_stamp = NULL WHERE id = ?1 AND status != 'completed'",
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
