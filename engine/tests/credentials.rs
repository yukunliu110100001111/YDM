//! Task secrets use an isolated fake keyring and disposable SQLite files.
mod common;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use common::{engine, tempdir};
use engine::{
    Credentials, Error, Manager, ManagerConfig, NewTask, TaskStatus, auth::SecretStore, manager::Db,
};
use testserver::TestServer;

#[derive(Default)]
struct Vault {
    entries: Mutex<HashMap<String, String>>,
    fail_write: AtomicBool,
    fail_read: AtomicBool,
}

impl SecretStore for Vault {
    fn set(&self, key: &str, value: &str) -> engine::Result<()> {
        if self.fail_write.load(Ordering::SeqCst) {
            return Err(Error::State("provider detail: private".into()));
        }
        self.entries
            .lock()
            .unwrap()
            .insert(key.into(), value.into());
        Ok(())
    }

    fn get(&self, key: &str) -> engine::Result<Option<String>> {
        if self.fail_read.load(Ordering::SeqCst) {
            return Err(Error::State("provider detail: private".into()));
        }
        Ok(self.entries.lock().unwrap().get(key).cloned())
    }

    fn delete(&self, key: &str) -> engine::Result<()> {
        self.entries.lock().unwrap().remove(key);
        Ok(())
    }
}

#[test]
fn protected_login_cannot_trigger_legacy_task_id_lookup_or_in_place_replacement() {
    let path = tempdir("secret-downgrade").join("tasks.db");
    let vault = Arc::new(Vault::default());
    let m = Manager::open_with_store(&path, engine(), idle(), Some(vault)).unwrap();
    let id = m.add(sample("https://example.test/a")).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let raw: String = conn
        .query_row("SELECT auth FROM tasks", [], |row| row.get(0))
        .unwrap();
    // Older versions interpreted keychain=true as permission to use task-N.
    assert!(serde_json::from_str::<engine::auth::StoredAuth>(&raw).is_err());
    assert_eq!(
        m.task(id).unwrap().unwrap().auth_user.as_deref(),
        Some("reader")
    );
    assert!(
        conn.execute(
            "UPDATE tasks SET headers=?1, auth=NULL, url='https://example.test/b'",
            [r#"[["Cookie","legacy-cookie"]]"#],
        )
        .is_err()
    );
    assert_eq!(m.task(id).unwrap().unwrap().url, "https://example.test/a");
}

#[tokio::test]
async fn unavailable_vault_cannot_discard_saved_data_on_restart() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("secret-restart");
    let vault = Arc::new(Vault::default());
    let m = Manager::with_db_and_store(
        Db::open_in_memory().unwrap(),
        engine(),
        ManagerConfig::default(),
        Some(vault.clone()),
    )
    .unwrap();
    let mut t = NewTask::new(format!("{}/file?size=2M&rate=512K", server.url()), &dir);
    t.connections = 1;
    t.file_name = Some("partial.bin".into());
    t.headers = vec![("Cookie".into(), "session=private-cookie".into())];
    let id = m.add(t).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while !m.progress(id).is_some_and(|p| p.downloaded > 0) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    m.pause(id).await.unwrap();
    let old = m.task(id).unwrap();
    let segments = m.saved_segments(id).unwrap();
    assert!(!segments.is_empty());
    vault.fail_read.store(true, Ordering::SeqCst);
    assert!(m.restart(id).await.is_err());
    assert_eq!(m.task(id).unwrap(), old);
    assert_eq!(m.saved_segments(id).unwrap(), segments);
    assert!(dir.join("partial.bin.part").is_file());
}

fn idle() -> ManagerConfig {
    ManagerConfig {
        autostart: false,
        ..Default::default()
    }
}

// Download paths are part of the database and can contain "/private/tmp".
// Search for each synthetic secret in the raw database and WAL as well as
// checking the structured fields. Only a missing WAL is optional.
fn assert_no_test_secrets(path: &std::path::Path) {
    let wal = path.with_extension("db-wal");
    for file in [path, wal.as_path()] {
        let bytes = match std::fs::read(file) {
            Ok(bytes) => bytes,
            Err(e) if file == wal && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => panic!("could not read {}: {e}", file.display()),
        };
        for secret in [
            "private-password",
            "private-cookie",
            "private-token",
            "private-proxy",
            "private-api-key",
            "private-custom",
        ] {
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "plaintext test secret in {}",
                file.display()
            );
        }
    }
}

fn sample(url: &str) -> NewTask {
    let mut t = NewTask::new(url, tempdir("secret-destination"));
    t.auth = Some(Credentials::new("reader", "private-password"));
    t.headers = vec![
        ("Cookie".into(), "session=private-cookie".into()),
        ("Authorization".into(), "Bearer private-token".into()),
        ("Proxy-Authorization".into(), "private-proxy".into()),
        ("X-Api-Key".into(), "private-api-key".into()),
        ("X-App-Custom".into(), "private-custom".into()),
    ];
    t
}

#[test]
fn rejected_or_unverified_write_never_inserts_or_announces_a_task() {
    let vault = Arc::new(Vault::default());
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), idle()).unwrap();
    m.set_secret_store(Some(vault.clone()));
    let mut events = m.subscribe();
    for rejected in [true, false] {
        vault.fail_write.store(rejected, Ordering::SeqCst);
        vault.fail_read.store(!rejected, Ordering::SeqCst);
        let err = m.add(sample("https://example.test/a")).unwrap_err();
        assert!(!err.to_string().contains("private"));
        assert!(m.tasks().unwrap().is_empty());
        assert!(vault.entries.lock().unwrap().is_empty());
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn tasks_in_two_databases_have_isolated_keys_and_no_plaintext() {
    let vault = Arc::new(Vault::default());
    let open = || {
        let path = tempdir("secret-db").join("tasks.db");
        let m = Manager::open(&path, engine(), idle()).unwrap();
        m.set_secret_store(Some(vault.clone()));
        let id = m.add(sample("https://example.test/a")).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let (headers, auth): (String, String) = conn
            .query_row("SELECT headers, auth FROM tasks", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(headers, "[]");
        assert!(!auth.contains("private"));
        assert_no_test_secrets(&path);
        (m, id)
    };
    let (a, first) = open();
    let (b, second) = open();
    assert_eq!(first, second);
    assert_eq!(vault.entries.lock().unwrap().len(), 2);
    a.remove(first, false).await.unwrap();
    assert_eq!(vault.entries.lock().unwrap().len(), 1);
    b.remove(second, false).await.unwrap();
    assert!(vault.entries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn missing_secret_fails_before_network_even_for_public_resources() {
    let server = TestServer::spawn_local().await.unwrap();
    let vault = Arc::new(Vault::default());
    let m = Manager::with_db(
        Db::open_in_memory().unwrap(),
        engine(),
        ManagerConfig::default(),
    )
    .unwrap();
    m.set_secret_store(Some(vault.clone()));
    let mut task = sample(&format!("{}/file?size=64", server.url()));
    task.paused = true;
    let id = m.add(task).unwrap();
    vault.entries.lock().unwrap().clear();
    m.resume(id).unwrap();
    m.wait_idle().await.unwrap();
    let task = m.task(id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Failed);
    assert!(task.error.unwrap().contains("credential"));
    assert!(task.target.is_none() && task.retry_at.is_none());
    // A replacement may explicitly opt out of inheriting the missing login.
    let url = format!("{}/file?size=64&replacement=1", server.url());
    assert!(m.preview_refresh(id, &url, None).await.is_err());
    assert!(
        m.preview_refresh(id, &url, Some(vec![]))
            .await
            .unwrap()
            .usable
    );
    m.refresh_checked(id, &url, Some(vec![])).await.unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Completed);
}

#[tokio::test]
async fn protected_header_only_task_authenticates_after_reopen_and_never_crosses_origin() {
    let server = TestServer::spawn_local().await.unwrap();
    let other = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("secret-header");
    let path = dir.join("tasks.db");
    let vault = Arc::new(Vault::default());
    let m = Manager::open_with_store(&path, engine(), idle(), Some(vault.clone())).unwrap();
    let mut t = NewTask::new(format!("{}/file", server.url()), &dir);
    t.paused = true;
    t.headers = vec![("Authorization".into(), "Basic eWRtOnNlY3JldA==".into())];
    let id = m.add(t).unwrap();
    drop(m);
    let m =
        Manager::open_with_store(&path, engine(), ManagerConfig::default(), Some(vault)).unwrap();
    let url = format!("{}/file?size=64&auth=basic", server.url());
    let elsewhere = format!("{}/file?size=64&auth=basic", other.url());
    assert!(m.preview_refresh(id, &url, None).await.unwrap().usable);
    assert_eq!(
        m.preview_refresh(id, &elsewhere, None)
            .await
            .unwrap()
            .reason
            .as_deref(),
        Some("http_401")
    );
    m.refresh_checked(id, &url, None).await.unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Completed);
}

#[test]
fn protected_mode_without_a_provider_allows_only_public_tasks() {
    let m =
        Manager::with_db_and_store(Db::open_in_memory().unwrap(), engine(), idle(), None).unwrap();
    let mut t = sample("https://example.test/secret");
    t.auth = None;
    assert!(m.add(t).is_err());
    assert!(
        m.add(NewTask::new(
            "https://reader:private@example.test/file",
            tempdir("secret-url")
        ))
        .is_err()
    );
    m.add(NewTask::new(
        "https://example.test/public",
        tempdir("plain"),
    ))
    .unwrap();
    assert_eq!(m.tasks().unwrap().len(), 1);
}

#[test]
fn disk_constructors_never_enable_plaintext_by_default() {
    let dir = tempdir("secret-disk-default");
    let path = dir.join("tasks.db");
    let m = Manager::open(&path, engine(), idle()).unwrap();
    assert!(m.add(sample("https://example.test/a")).is_err());
    assert!(m.tasks().unwrap().is_empty());
    drop(m);
    let m = Manager::with_db(Db::open(&path).unwrap(), engine(), idle()).unwrap();
    assert!(m.add(sample("https://example.test/b")).is_err());
    m.add(NewTask::new("https://example.test/c", dir)).unwrap();
    assert_eq!(m.tasks().unwrap().len(), 1);
}

#[tokio::test]
async fn protected_delete_keeps_key_when_sqlite_refuses_the_delete() {
    let path = tempdir("secret-refusal").join("tasks.db");
    let vault = Arc::new(Vault::default());
    let m = Manager::open_with_store(&path, engine(), idle(), Some(vault.clone())).unwrap();
    let id = m.add(sample("https://example.test/x")).unwrap();
    let old = m.task(id).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_delete BEFORE DELETE ON tasks
        BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert!(m.remove(id, false).await.is_err());
    assert_eq!(m.task(id).unwrap(), old);
    assert_eq!(vault.entries.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn copied_database_cannot_read_or_delete_original_credentials() {
    let dir = tempdir("secret-owner");
    let path = dir.join("original.db");
    let copy = dir.join("copy.db");
    let vault = Arc::new(Vault::default());
    let m = Manager::open_with_store(&path, engine(), idle(), Some(vault.clone())).unwrap();
    let id = m.add(sample("https://example.test/x")).unwrap();
    drop(m);
    std::fs::copy(&path, &copy).unwrap();
    let copy = Manager::open_with_store(&copy, engine(), idle(), Some(vault.clone())).unwrap();
    assert!(
        copy.refresh_url(id, "https://example.test/other")
            .await
            .is_err()
    );
    copy.remove(id, false).await.unwrap();
    assert_eq!(vault.entries.lock().unwrap().len(), 1);
    let original = Manager::open_with_store(&path, engine(), idle(), Some(vault.clone())).unwrap();
    original.remove(id, false).await.unwrap();
    assert!(vault.entries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn embedded_credentials_are_removed_on_add_and_refresh_but_still_authenticate() {
    let server = TestServer::spawn_local().await.unwrap();
    let vault = Arc::new(Vault::default());
    let dir = tempdir("embedded-login");
    let path = dir.join("tasks.db");
    let m = Manager::open_with_store(
        &path,
        engine(),
        ManagerConfig::default(),
        Some(vault.clone()),
    )
    .unwrap();
    let url = format!("{}/file?size=64&auth=basic", server.url());
    let login = url.replacen("://", "://ydm:secret@", 1);
    let mut t = NewTask::new(login.clone(), &dir);
    t.paused = true;
    let id = m.add(t).unwrap();
    assert_eq!(m.task(id).unwrap().unwrap().url, url);
    assert!(m.preview_refresh(id, &url, None).await.unwrap().usable);
    m.refresh_checked(id, &login, None).await.unwrap();
    m.wait_idle().await.unwrap();
    let task = m.task(id).unwrap().unwrap();
    assert_eq!(task.url, url);
    assert_eq!(task.status, TaskStatus::Completed);
    assert_eq!(vault.entries.lock().unwrap().len(), 1);
    for file in [path.clone(), path.with_extension("db-wal")] {
        assert!(
            !std::fs::read(file)
                .unwrap_or_default()
                .windows(7)
                .any(|w| w == b"secret@")
        );
    }
}

#[tokio::test]
async fn protected_refresh_commits_before_retiring_the_previous_key() {
    let vault = Arc::new(Vault::default());
    let path = tempdir("secret-refresh").join("tasks.db");
    let m = Manager::open_with_store(&path, engine(), idle(), Some(vault.clone())).unwrap();
    let mut t = sample("https://example.test/old");
    t.paused = true;
    let id = m.add(t).unwrap();
    let old = m.task(id).unwrap();
    let original = vault.entries.lock().unwrap().clone();
    let new = "https://example.test/new";
    let headers = Some(vec![("Cookie".into(), "session=private-new".into())]);
    vault.fail_write.store(true, Ordering::SeqCst);
    assert!(
        m.refresh_with_headers(id, new, headers.clone())
            .await
            .is_err()
    );
    assert_eq!(m.task(id).unwrap(), old);
    assert_eq!(*vault.entries.lock().unwrap(), original);
    vault.fail_write.store(false, Ordering::SeqCst);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_update BEFORE UPDATE OF url ON tasks
        BEGIN SELECT RAISE(FAIL, 'test failure'); END;",
    )
    .unwrap();
    assert!(
        m.refresh_with_headers(id, new, headers.clone())
            .await
            .is_err()
    );
    assert_eq!(m.task(id).unwrap(), old);
    assert_eq!(*vault.entries.lock().unwrap(), original);
    db.execute_batch("DROP TRIGGER reject_update;").unwrap();
    m.refresh_with_headers(id, new, headers).await.unwrap();
    assert_eq!(vault.entries.lock().unwrap().len(), 1);
    assert!(
        vault
            .entries
            .lock()
            .unwrap()
            .values()
            .all(|v| v.contains("private-new") && !v.contains("private-password"))
    );
    assert!(m.task(id).unwrap().unwrap().headers.is_empty());
    m.refresh_url(id, "https://other.example.test/other")
        .await
        .unwrap();
    assert!(vault.entries.lock().unwrap().is_empty());
}

#[test]
fn migration_verifies_writes_before_clearing_legacy_data_and_can_retry() {
    let dir = tempdir("secret-migration");
    let path = dir.join("tasks.db");
    let vault = Arc::new(Vault::default());
    let legacy = Manager::open(&path, engine(), idle()).unwrap();
    let id = legacy
        .add(NewTask::new("https://example.test/a", &dir))
        .unwrap();
    drop(legacy);
    let raw = || {
        rusqlite::Connection::open(&path)
            .unwrap()
            .query_row(
                "SELECT auth || headers || url || state_url FROM tasks",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
    };
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE tasks SET url=?1, state_url=?1, auth=?2, headers=?3",
            [
                "https://reader:private-password@example.test/a",
                r#"{"user":"reader","password":"private-password"}"#,
                r#"[["Cookie","session=private-cookie"]]"#,
            ],
        )
        .unwrap();
    let original = raw();
    vault.fail_read.store(true, Ordering::SeqCst);
    let m = Manager::open_with_store(&path, engine(), idle(), Some(vault.clone())).unwrap();
    assert_eq!(raw(), original);
    assert!(vault.entries.lock().unwrap().is_empty());
    let task = m.task(id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Failed);
    assert!(task.error.unwrap().contains("credential"));
    drop(m);
    vault.fail_read.store(false, Ordering::SeqCst);
    let m = Manager::open_with_store(&path, engine(), idle(), Some(vault.clone())).unwrap();
    assert!(!raw().contains("private"));
    assert_eq!(m.task(id).unwrap().unwrap().url, "https://example.test/a");
    assert!(
        vault
            .entries
            .lock()
            .unwrap()
            .values()
            .any(|v| v.contains("private-password") && v.contains("private-cookie"))
    );
    drop(m);
    assert_no_test_secrets(&path);
}

#[tokio::test]
async fn migrates_old_keychain_before_scheduler_and_keeps_unscoped_legacy_key() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("legacy-key");
    let path = dir.join("tasks.db");
    let vault = Arc::new(Vault::default());
    let legacy = Manager::open(&path, engine(), idle()).unwrap();
    let id = legacy
        .add(NewTask::new(
            format!("{}/file?auth=basic&size=64", server.url()),
            &dir,
        ))
        .unwrap();
    drop(legacy);
    let old_key = format!("task-{id}");
    vault.set(&old_key, "secret").unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE tasks SET auth=?1, headers=?2",
            [
                r#"{"user":"ydm","keychain":true}"#,
                r#"[["Cookie","legacy-cookie"]]"#,
            ],
        )
        .unwrap();
    let m = Manager::open_with_store(
        &path,
        engine(),
        ManagerConfig::default(),
        Some(vault.clone()),
    )
    .unwrap();
    m.wait_idle().await.unwrap();
    let task = m.task(id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Completed);
    assert!(task.headers.is_empty());
    assert!(
        vault
            .entries
            .lock()
            .unwrap()
            .values()
            .any(|v| v.contains("secret") && v.contains("legacy-cookie"))
    );
    m.remove(id, false).await.unwrap();
    assert_eq!(vault.entries.lock().unwrap().len(), 1);
    assert_eq!(vault.get(&old_key).unwrap().as_deref(), Some("secret"));
}
