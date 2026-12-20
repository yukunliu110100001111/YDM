//! Task/queue manager: persistence, queues, pause/resume, crash recovery,
//! link refresh.

mod common;

use std::time::Duration;

use common::*;
use engine::{Event, Manager, ManagerConfig, NewTask, TaskId, TaskStatus, manager::Db};
use testserver::TestServer;

fn cfg() -> ManagerConfig {
    ManagerConfig {
        retry: fast_retry(),
        auto_retry_delay: Duration::from_secs(1),
        max_auto_retries: 3,
        min_segment: 64 * 1024,
        min_split: 128 * 1024,
        autostart: true,
    }
}

async fn wait_status(m: &Manager, id: TaskId, want: TaskStatus) {
    for _ in 0..400 {
        if m.task(id).unwrap().unwrap().status == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "task {id} never reached {want}, is {:?}",
        m.task(id).unwrap().unwrap()
    );
}

#[tokio::test]
async fn tasks_download_and_complete() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-basic");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let mut events = m.subscribe();
    let a = m
        .add(NewTask::new(
            format!("{}/file?size=1M&seed=40&name=a.bin", s.url()),
            &dir,
        ))
        .unwrap();
    let mut nt = NewTask::new(format!("{}/file?size=300K&seed=41", s.url()), &dir);
    nt.file_name = Some("chosen.dat".into());
    let b = m.add(nt).unwrap();
    m.wait_idle().await.unwrap();
    let ta = m.task(a).unwrap().unwrap();
    let tb = m.task(b).unwrap().unwrap();
    assert_eq!(ta.status, TaskStatus::Completed);
    assert_eq!(tb.status, TaskStatus::Completed);
    assert_eq!(ta.target, Some(dir.join("a.bin")));
    assert_eq!(tb.target, Some(dir.join("chosen.dat")));
    assert_eq!(ta.size, Some(1 << 20));
    assert!(ta.completed_at.is_some());
    assert_eq!(file_sha(&dir.join("a.bin")), expected_sha(40, 1 << 20));
    assert_eq!(
        file_sha(&dir.join("chosen.dat")),
        expected_sha(41, 300 * 1024)
    );
    // Saved segment progress is cleared after completion.
    assert!(m.saved_segments(a).unwrap().is_empty());
    // Events were sent.
    let mut saw_completed = 0;
    while let Ok(e) = events.try_recv() {
        if matches!(
            e,
            Event::Status {
                status: TaskStatus::Completed,
                ..
            }
        ) {
            saw_completed += 1;
        }
    }
    assert_eq!(saw_completed, 2);
}

#[tokio::test]
async fn queue_concurrency_limit_and_order() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-queue");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let q = m.create_queue("one-at-a-time", 1).unwrap();
    let mut ids = Vec::new();
    for i in 0..3 {
        let mut nt = NewTask::new(
            format!(
                "{}/file?size=256K&seed={}&rate=512K&name=q{i}.bin",
                s.url(),
                50 + i
            ),
            &dir,
        );
        nt.queue = q;
        nt.paused = true;
        ids.push(m.add(nt).unwrap());
    }
    // Reorder: last task first.
    m.move_task(ids[2], q, 0).unwrap();
    for id in &ids {
        m.resume(*id).unwrap();
    }
    // Never more than one downloading in this queue, and q2 starts first.
    let mut first = None;
    for _ in 0..200 {
        let downloading: Vec<_> = m
            .tasks()
            .unwrap()
            .into_iter()
            .filter(|t| t.status == TaskStatus::Downloading)
            .collect();
        assert!(downloading.len() <= 1);
        if first.is_none() {
            first = downloading.first().map(|t| t.id);
        }
        if m.tasks()
            .unwrap()
            .iter()
            .all(|t| t.status == TaskStatus::Completed)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(first, Some(ids[2]));
    m.wait_idle().await.unwrap();
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(m.task(*id).unwrap().unwrap().status, TaskStatus::Completed);
        assert_eq!(
            file_sha(&dir.join(format!("q{i}.bin"))),
            expected_sha(50 + i as u64, 256 * 1024)
        );
    }
}

#[tokio::test]
async fn pause_and_resume_keep_progress() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-pause");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let size = 2 * 1024 * 1024;
    let mut nt = NewTask::new(
        format!("{}/file?size={size}&seed=60&rate=256K&name=p.bin", s.url()),
        &dir,
    );
    nt.connections = 4;
    let id = m.add(nt).unwrap();
    wait_status(&m, id, TaskStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(m.progress(id).unwrap().downloaded > 0);
    m.pause(id).await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Paused);
    assert!(t.downloaded > 0 && t.downloaded < size, "{}", t.downloaded);
    assert!(!m.saved_segments(id).unwrap().is_empty());
    assert!(m.progress(id).is_none());
    // Change the URL's rate by refreshing to an unthrottled URL for the same file.
    m.refresh_url(
        id,
        &format!("{}/file?size={size}&seed=60&name=p.bin", s.url()),
    )
    .await
    .unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Completed);
    assert_eq!(file_sha(&dir.join("p.bin")), expected_sha(60, size));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crash_recovery_resumes_from_database() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-crash");
    let db_path = dir.join("ydm.db");
    let size = 2 * 1024 * 1024;
    let url = format!("{}/file?size={size}&seed=61&rate=128K&name=c.bin", s.url());

    // First "process": run in a separate runtime and kill it mid-download
    // without any shutdown (simulates a crash / force quit).
    let id = {
        let db_path = db_path.clone();
        let dir = dir.clone();
        let url = url.clone();
        tokio::task::spawn_blocking(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let id = rt.block_on(async {
                let m = Manager::open(&db_path, engine(), cfg()).unwrap();
                let mut nt = NewTask::new(url, &dir);
                nt.connections = 4;
                let id = m.add(nt).unwrap();
                // Wait until some progress is in the database.
                for _ in 0..100 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    if m.task(id).unwrap().unwrap().downloaded > 0 {
                        break;
                    }
                }
                id
            });
            rt.shutdown_background(); // abrupt: tasks are dropped mid-flight
            id
        })
        .await
        .unwrap()
    };

    let before = {
        let db = Db::open(&db_path).unwrap();
        let t = db.task(id).unwrap().unwrap();
        assert_eq!(
            t.status,
            TaskStatus::Downloading,
            "left as downloading by the crash"
        );
        assert!(t.downloaded > 0 && t.downloaded < size, "{t:?}");
        t.downloaded
    };

    // Second "process": reopening recovers and finishes the task.
    let m = Manager::open(&db_path, engine(), cfg()).unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{t:?}");
    assert!(before > 0);
    assert_eq!(file_sha(&dir.join("c.bin")), expected_sha(61, size));
}

#[tokio::test]
async fn expired_link_needs_refresh_then_continues() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-refresh");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let size = 1024 * 1024;
    // HEAD + first segment requests succeed partly: every response is cut
    // after 100 KiB, and from request 4 on the link returns 403.
    let expired = format!(
        "{}/file?size={size}&seed=62&name=r.bin&drop=100K&key=exp&fail_after=3&fail=1000&fail_status=403",
        s.url()
    );
    let mut nt = NewTask::new(expired, &dir);
    nt.connections = 2;
    let id = m.add(nt).unwrap();
    wait_status(&m, id, TaskStatus::NeedsRefresh).await;
    let t = m.task(id).unwrap().unwrap();
    assert!(t.error.unwrap().contains("403"));
    assert!(t.downloaded > 0, "kept partial data");

    // Fresh link for the same file.
    m.refresh_url(id, &format!("{}/file?size={size}&seed=62", s.url()))
        .await
        .unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed);
    assert_eq!(t.target, Some(dir.join("r.bin")));
    assert_eq!(file_sha(&dir.join("r.bin")), expected_sha(62, size));
}

#[tokio::test]
async fn refresh_to_different_file_is_rejected() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-refresh-bad");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let size = 1024 * 1024;
    let mut nt = NewTask::new(
        format!("{}/file?size={size}&seed=63&rate=256K&name=x.bin", s.url()),
        &dir,
    );
    nt.connections = 2;
    let id = m.add(nt).unwrap();
    wait_status(&m, id, TaskStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    m.pause(id).await.unwrap();
    // A different file (other seed → other ETag) at the "new" link.
    m.refresh_url(id, &format!("{}/file?size={size}&seed=64", s.url()))
        .await
        .unwrap();
    wait_status(&m, id, TaskStatus::Failed).await;
    let t = m.task(id).unwrap().unwrap();
    assert!(t.error.unwrap().contains("changed"));
}

#[tokio::test]
async fn temporary_failures_are_retried_automatically() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-autoretry");
    let mut c = cfg();
    c.retry.max_retries = 0; // fail the run on the first error
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), c).unwrap();
    // First 2 requests 503 → first run fails; automatic retry 1 s later works.
    let id = m
        .add(NewTask::new(
            format!(
                "{}/file?size=100K&seed=65&name=ar.bin&key=ar&fail=2",
                s.url()
            ),
            &dir,
        ))
        .unwrap();
    wait_status(&m, id, TaskStatus::Failed).await;
    m.wait_idle().await.unwrap();
    assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Completed);
    assert_eq!(file_sha(&dir.join("ar.bin")), expected_sha(65, 100 * 1024));
}

#[tokio::test]
async fn permanent_failure_is_not_retried() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-404");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let id = m
        .add(NewTask::new(format!("{}/missing", s.url()), &dir))
        .unwrap();
    wait_status(&m, id, TaskStatus::Failed).await;
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Failed);
    assert!(t.error.unwrap().contains("404"));
}

#[tokio::test]
async fn remove_running_task_deletes_partial_data() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-remove");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let id = m
        .add(NewTask::new(
            format!("{}/file?size=2M&seed=66&rate=256K&name=rm.bin", s.url()),
            &dir,
        ))
        .unwrap();
    wait_status(&m, id, TaskStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(dir.join("rm.bin.part").exists());
    m.remove(id, false).await.unwrap();
    assert!(m.task(id).unwrap().is_none());
    assert!(!dir.join("rm.bin.part").exists());
}

#[tokio::test]
async fn remove_completed_task_optionally_deletes_file() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-remove-done");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let a = m
        .add(NewTask::new(
            format!("{}/file?size=10K&name=keep.bin", s.url()),
            &dir,
        ))
        .unwrap();
    let b = m
        .add(NewTask::new(
            format!("{}/file?size=10K&name=del.bin", s.url()),
            &dir,
        ))
        .unwrap();
    m.wait_idle().await.unwrap();
    m.remove(a, false).await.unwrap();
    m.remove(b, true).await.unwrap();
    assert!(dir.join("keep.bin").exists());
    assert!(!dir.join("del.bin").exists());
    assert!(m.tasks().unwrap().is_empty());
}

#[tokio::test]
async fn task_speed_limit_changes_live() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-rate");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let mut nt = NewTask::new(
        format!("{}/file?size=2M&seed=67&name=rl.bin", s.url()),
        &dir,
    );
    nt.paused = true;
    let id = m.add(nt).unwrap();
    m.set_task_rate_limit(id, 128 * 1024).unwrap();
    m.resume(id).unwrap();
    wait_status(&m, id, TaskStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let slow = m.progress(id).map(|p| p.downloaded).unwrap_or(0);
    assert!(slow < 512 * 1024, "limit not applied: {slow}");
    m.set_task_rate_limit(id, 0).unwrap();
    let started = std::time::Instant::now();
    m.wait_idle().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(file_sha(&dir.join("rl.bin")), expected_sha(67, 2 << 20));
}

#[tokio::test]
async fn shutdown_keeps_tasks_queued_for_next_start() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-shutdown");
    let db_path = dir.join("ydm.db");
    let size = 2 * 1024 * 1024;
    let m = Manager::open(&db_path, engine(), cfg()).unwrap();
    let id = m
        .add(NewTask::new(
            format!("{}/file?size={size}&seed=68&rate=128K&name=sd.bin", s.url()),
            &dir,
        ))
        .unwrap();
    wait_status(&m, id, TaskStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    m.shutdown().await;
    assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Queued);
    drop(m);
    let m2 = Manager::open(&db_path, engine(), cfg()).unwrap();
    m2.wait_idle().await.unwrap();
    assert_eq!(m2.task(id).unwrap().unwrap().status, TaskStatus::Completed);
    assert_eq!(file_sha(&dir.join("sd.bin")), expected_sha(68, size));
}

#[tokio::test]
async fn categories_and_duplicates() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-cat");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    // Guessed from the URL path.
    let a = m
        .add(NewTask::new(format!("{}/movie.mkv", s.url()), &dir))
        .unwrap();
    m.pause(a).await.unwrap();
    assert_eq!(m.task(a).unwrap().unwrap().category, "video");
    // Unknown at add time ("file"), refined from Content-Disposition name.
    let b = m
        .add(NewTask::new(
            format!("{}/file?size=10K&name=pack.zip", s.url()),
            &dir,
        ))
        .unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(m.task(b).unwrap().unwrap().category, "compressed");
    // Duplicate detection by URL and by target path.
    let url = format!("{}/file?size=10K&name=pack.zip", s.url());
    assert_eq!(m.find_duplicates(&url, None).unwrap(), vec![b]);
    assert_eq!(
        m.find_duplicates("http://other/", Some(&dir.join("pack.zip")))
            .unwrap(),
        vec![b]
    );
    assert!(m.find_duplicates("http://other/", None).unwrap().is_empty());
}

#[tokio::test]
async fn batch_template_adds_one_task_per_url() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-batch");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let urls = engine::batch::expand(&format!(
        "{}/file?size=100K&seed=[7-9]&name=part[1-1]-[a-b].bin",
        s.url()
    ))
    .unwrap();
    assert_eq!(urls.len(), 6);
    let ids: Vec<TaskId> = urls
        .iter()
        .map(|u| m.add(NewTask::new(u.clone(), &dir)).unwrap())
        .collect();
    m.wait_idle().await.unwrap();
    for (i, id) in ids.iter().enumerate() {
        let t = m.task(*id).unwrap().unwrap();
        assert_eq!(t.status, TaskStatus::Completed);
        let seed = 7 + (i / 2) as u64;
        assert_eq!(
            file_sha(t.target.as_ref().unwrap()),
            expected_sha(seed, 100 << 10)
        );
    }
    // Same names from different seeds were numbered, not overwritten.
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 6, "{names:?}");
}

#[tokio::test]
async fn tasks_keep_credentials_and_verify_checksums() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-auth");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let size = 150u64 << 10;
    let sha: String = expected_sha(81, size)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut t = NewTask::new(
        format!(
            "{}/file?size={size}&seed=81&auth=digest&name=a.bin",
            s.url()
        ),
        &dir,
    );
    t.auth = Some(engine::Credentials::new("ydm", "secret"));
    t.checksum = Some(sha.parse().unwrap());
    let ok = m.add(t).unwrap();

    let mut bad = NewTask::new(
        format!("{}/file?size=10K&seed=82&name=b.bin", s.url()),
        &dir,
    );
    bad.checksum = Some("0".repeat(32).parse().unwrap());
    let bad = m.add(bad).unwrap();
    m.wait_idle().await.unwrap();

    let t = m.task(ok).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
    assert_eq!(t.auth_user.as_deref(), Some("ydm"));
    assert_eq!(
        t.checksum.as_ref().map(|c| c.hex.as_str()),
        Some(sha.as_str())
    );
    // The password is not part of the task info sent to UIs.
    assert!(!serde_json::to_string(&t).unwrap().contains("secret"));
    assert_eq!(file_sha(t.target.as_ref().unwrap()), expected_sha(81, size));

    let b = m.task(bad).unwrap().unwrap();
    assert_eq!(b.status, TaskStatus::Failed);
    assert!(b.error.unwrap().contains("checksum"));
}

#[tokio::test]
async fn schedules_start_and_stop_queues_and_report_when_done() {
    use engine::schedule::{AfterDone, LocalTime, Outcome, Runner, Schedule};
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-sched");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let night = m.create_queue("night", 2).unwrap();
    let mut ids = Vec::new();
    for seed in [91, 92] {
        let mut t = NewTask::new(
            format!("{}/file?size=100K&seed={seed}&name=n{seed}.bin", s.url()),
            &dir,
        );
        t.queue = night;
        t.paused = true;
        ids.push(m.add(t).unwrap());
    }
    // A slow task in the same queue that the stop time will pause.
    let mut slow = NewTask::new(
        format!("{}/file?size=4M&seed=93&rate=256K&name=slow.bin", s.url()),
        &dir,
    );
    slow.queue = night;
    slow.paused = true;
    let slow = m.add(slow).unwrap();

    let schedules = vec![Schedule {
        enabled: true,
        queue: night,
        start: "02:00".into(),
        stop: "06:30".into(),
        days: vec![],
        when_done: AfterDone::Sleep,
    }];
    let mut r = Runner::new();
    let t = LocalTime::new;
    assert!(
        r.tick(&m, &schedules, t(2, 1, 59))
            .await
            .unwrap()
            .is_empty()
    );
    let out = r.tick(&m, &schedules, t(2, 2, 0)).await.unwrap();
    assert_eq!(out, vec![Outcome::Started(night)]);
    for id in &ids {
        wait_status(&m, *id, TaskStatus::Completed).await;
    }
    wait_status(&m, slow, TaskStatus::Downloading).await;
    // Still busy: no after-done action yet.
    assert!(r.tick(&m, &schedules, t(2, 2, 1)).await.unwrap().is_empty());

    // Stop time pauses the slow task and disarms the after-done action.
    let out = r.tick(&m, &schedules, t(2, 6, 30)).await.unwrap();
    assert_eq!(out, vec![Outcome::Stopped(night)]);
    assert_eq!(m.task(slow).unwrap().unwrap().status, TaskStatus::Paused);
    assert!(r.armed().is_empty());

    // Next night: start again, let it finish, then the action fires once.
    r.tick(&m, &schedules, t(3, 1, 59)).await.unwrap();
    assert_eq!(
        r.tick(&m, &schedules, t(3, 2, 0)).await.unwrap(),
        vec![Outcome::Started(night)]
    );
    m.set_task_rate_limit(slow, 0).unwrap();
    wait_status(&m, slow, TaskStatus::Completed).await;
    assert_eq!(
        r.tick(&m, &schedules, t(3, 2, 1)).await.unwrap(),
        vec![Outcome::WhenDone(AfterDone::Sleep)]
    );
    assert!(r.tick(&m, &schedules, t(3, 2, 2)).await.unwrap().is_empty());
    // Local time comes from SQLite.
    let now = m.local_time().unwrap();
    assert!(now.weekday < 7 && now.minute < 1440);
}

#[tokio::test]
async fn passwords_go_to_the_secret_store() {
    use std::{collections::HashMap, sync::Mutex};
    #[derive(Default)]
    struct Mem(Mutex<HashMap<String, String>>);
    use engine::auth::SecretStore as _;
    impl engine::auth::SecretStore for Mem {
        fn set(&self, k: &str, v: &str) -> engine::Result<()> {
            self.0.lock().unwrap().insert(k.into(), v.into());
            Ok(())
        }
        fn get(&self, k: &str) -> engine::Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(k).cloned())
        }
        fn delete(&self, k: &str) -> engine::Result<()> {
            self.0.lock().unwrap().remove(k);
            Ok(())
        }
    }
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-keychain");
    let db_path = dir.join("t.db");
    let store = std::sync::Arc::new(Mem::default());
    let m = Manager::open(&db_path, engine(), cfg()).unwrap();
    m.set_secret_store(Some(store.clone()));
    let mut t = NewTask::new(
        format!("{}/file?size=50K&seed=95&auth=basic&name=k.bin", s.url()),
        &dir,
    );
    t.auth = Some(engine::Credentials::new("ydm", "secret"));
    let id = m.add(t).unwrap();
    m.wait_idle().await.unwrap();
    let info = m.task(id).unwrap().unwrap();
    assert_eq!(info.status, TaskStatus::Completed, "{:?}", info.error);
    assert_eq!(
        store.get(&format!("task-{id}")).unwrap().as_deref(),
        Some("secret")
    );
    // The database file does not contain the password.
    m.shutdown().await;
    let raw = std::fs::read(&db_path).unwrap();
    let wal = std::fs::read(dir.join("t.db-wal")).unwrap_or_default();
    assert!(!raw.windows(6).chain(wal.windows(6)).any(|w| w == b"secret"));
    m.remove(id, false).await.unwrap();
    assert!(store.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn chosen_name_never_replaces_an_existing_file() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-noclobber");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    std::fs::write(dir.join("report.pdf"), b"my own file").unwrap();

    let mut nt = NewTask::new(format!("{}/file?size=200K&seed=90", s.url()), &dir);
    nt.file_name = Some("report.pdf".into());
    let id = m.add(nt).unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
    assert_eq!(t.target, Some(dir.join("report (1).pdf")));
    assert_eq!(
        std::fs::read(dir.join("report.pdf")).unwrap(),
        b"my own file"
    );
    assert_eq!(
        file_sha(&dir.join("report (1).pdf")),
        expected_sha(90, 200 << 10)
    );

    // Replacing is only done when asked for.
    let mut nt = NewTask::new(format!("{}/file?size=100K&seed=91", s.url()), &dir);
    nt.file_name = Some("report.pdf".into());
    nt.overwrite = true;
    let id = m.add(nt).unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
    assert!(t.overwrite);
    assert_eq!(t.target, Some(dir.join("report.pdf")));
    assert_eq!(
        file_sha(&dir.join("report.pdf")),
        expected_sha(91, 100 << 10)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn same_name_tasks_get_separate_files() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-samename");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let size = 1u64 << 20;
    // Started together, throttled so that they overlap.
    let ids: Vec<TaskId> = (0..3)
        .map(|i| {
            let mut nt = NewTask::new(
                format!("{}/file?size={size}&seed={}&rate=512K", s.url(), 92 + i),
                &dir,
            );
            nt.file_name = Some("a.bin".into());
            nt.connections = 2;
            m.add(nt).unwrap()
        })
        .collect();
    m.wait_idle().await.unwrap();
    let mut targets = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let t = m.task(*id).unwrap().unwrap();
        assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
        let target = t.target.unwrap();
        assert_eq!(
            file_sha(&target),
            expected_sha(92 + i as u64, size),
            "{target:?}"
        );
        targets.push(target);
    }
    targets.sort();
    targets.dedup();
    assert_eq!(targets.len(), 3, "{targets:?}");
}

#[tokio::test]
async fn paused_task_keeps_its_name_from_new_tasks() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-pausedname");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let size = 2u64 << 20;
    // Server without range support: pausing deletes the partial data, so
    // only the database knows the name is in use.
    let mut nt = NewTask::new(
        format!(
            "{}/file?size={size}&seed=95&rate=256K&range=0&name=p.bin",
            s.url()
        ),
        &dir,
    );
    nt.connections = 1;
    let a = m.add(nt).unwrap();
    wait_status(&m, a, TaskStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    m.pause(a).await.unwrap();
    assert_eq!(m.task(a).unwrap().unwrap().target, Some(dir.join("p.bin")));

    let mut nt = NewTask::new(format!("{}/file?size=100K&seed=96", s.url()), &dir);
    nt.file_name = Some("p.bin".into());
    let b = m.add(nt).unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(
        m.task(b).unwrap().unwrap().target,
        Some(dir.join("p (1).bin"))
    );

    m.refresh_url(
        a,
        &format!("{}/file?size={size}&seed=95&range=0&name=p.bin", s.url()),
    )
    .await
    .unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(a).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
    assert_eq!(t.target, Some(dir.join("p.bin")));
    assert_eq!(file_sha(&dir.join("p.bin")), expected_sha(95, size));
    assert_eq!(
        file_sha(&dir.join("p (1).bin")),
        expected_sha(96, 100 << 10)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_overwriting_tasks_never_share_a_file() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-overwrite-busy");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let size = 1u64 << 20;
    let ids: Vec<TaskId> = (0..2)
        .map(|i| {
            let mut nt = NewTask::new(
                format!("{}/file?size={size}&seed={}&rate=256K", s.url(), 97 + i),
                &dir,
            );
            nt.file_name = Some("o.bin".into());
            nt.overwrite = true;
            nt.connections = 2;
            m.add(nt).unwrap()
        })
        .collect();
    m.wait_idle().await.unwrap();
    let tasks: Vec<_> = ids.iter().map(|id| m.task(*id).unwrap().unwrap()).collect();
    let done: Vec<_> = tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.status == TaskStatus::Completed)
        .collect();
    let busy: Vec<_> = tasks
        .iter()
        .filter(|t| t.status == TaskStatus::Failed)
        .collect();
    assert_eq!((done.len(), busy.len()), (1, 1), "{tasks:?}");
    assert!(
        busy[0]
            .error
            .as_deref()
            .unwrap()
            .contains("another download")
    );
    let (i, _) = done[0];
    assert_eq!(
        file_sha(&dir.join("o.bin")),
        expected_sha(97 + i as u64, size)
    );
}

#[tokio::test]
async fn restart_downloads_a_changed_file_again() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-restart");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let size = 1024 * 1024;
    let mut nt = NewTask::new(
        format!("{}/file?size={size}&seed=65&rate=256K&name=y.bin", s.url()),
        &dir,
    );
    nt.connections = 2;
    let id = m.add(nt).unwrap();
    wait_status(&m, id, TaskStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    m.pause(id).await.unwrap();
    // The file behind the link changed: resuming is refused...
    m.refresh_url(
        id,
        &format!("{}/file?size={size}&seed=66&name=y.bin", s.url()),
    )
    .await
    .unwrap();
    wait_status(&m, id, TaskStatus::Failed).await;
    m.resume(id).unwrap();
    wait_status(&m, id, TaskStatus::Failed).await;
    assert!(
        m.task(id)
            .unwrap()
            .unwrap()
            .error
            .unwrap()
            .contains("changed")
    );

    // ... and "download again" starts over with the new file.
    m.restart(id).await.unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
    assert_eq!(t.target, Some(dir.join("y.bin")));
    assert_eq!(t.downloaded, size);
    assert_eq!(file_sha(&dir.join("y.bin")), expected_sha(66, size));
    assert!(!dir.join("y.bin.part").exists());
}

#[tokio::test]
async fn restart_after_checksum_mismatch_and_of_finished_task() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("mgr-restart-done");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let mut nt = NewTask::new(
        format!("{}/file?size=50K&seed=67&name=z.bin", s.url()),
        &dir,
    );
    nt.checksum = Some("0".repeat(64).parse().unwrap());
    let bad = m.add(nt).unwrap();
    let good = m
        .add(NewTask::new(
            format!("{}/file?size=60K&seed=68&name=w.bin", s.url()),
            &dir,
        ))
        .unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(m.task(bad).unwrap().unwrap().status, TaskStatus::Failed);
    assert_eq!(m.task(good).unwrap().unwrap().status, TaskStatus::Completed);

    // A failed checksum fails again on restart (same file), but runs.
    m.restart(bad).await.unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(bad).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Failed);
    assert!(t.error.unwrap().contains("checksum"));

    // Downloading a finished task again keeps the first copy.
    m.restart(good).await.unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(good).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
    assert_eq!(t.target, Some(dir.join("w (1).bin")));
    assert_eq!(file_sha(&dir.join("w.bin")), expected_sha(68, 60 << 10));
    assert_eq!(file_sha(&dir.join("w (1).bin")), expected_sha(68, 60 << 10));
}

/// A task marked downloading but not (yet, or any more) registered as running
/// is still in flight, so `wait_idle` must keep waiting. CI once saw
/// `ydm task run` return while its only task was being started.
#[tokio::test]
async fn wait_idle_waits_for_tasks_marked_downloading() {
    let dir = tempdir("mgr-idle");
    let mut c = cfg();
    c.autostart = false;
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), c).unwrap();
    let id = m
        .add(NewTask::new("http://127.0.0.1:9/x.bin".to_string(), &dir))
        .unwrap();
    m.db()
        .set_status(id, TaskStatus::Downloading, None)
        .unwrap();
    let early = tokio::time::timeout(Duration::from_millis(300), m.wait_idle()).await;
    assert!(
        early.is_err(),
        "wait_idle returned while a task was downloading"
    );
    m.db().set_status(id, TaskStatus::Completed, None).unwrap();
    tokio::time::timeout(Duration::from_secs(5), m.wait_idle())
        .await
        .expect("wait_idle should return once the task is done")
        .unwrap();
}

/// A deterministic interruption with actual data on disk and a saved segment table.
async fn interrupted(m: &Manager, url: String, dir: &std::path::Path, overwrite: bool) -> TaskId {
    let mut nt = NewTask::new(format!("{url}&rate=512K"), dir);
    nt.file_name = Some("shared.bin".into());
    nt.connections = 1;
    nt.overwrite = overwrite;
    let id = m.add(nt).unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while !m.progress(id).is_some_and(|p| p.downloaded > 0) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    m.pause(id).await.unwrap();
    assert!(m.task(id).unwrap().unwrap().downloaded > 0);
    id
}

#[tokio::test]
async fn reliability_resume_respects_original_overwrite_choice() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("resume-collision");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let url = format!("{}/file?size=2M&seed=115", s.url());
    let id = interrupted(&m, url.clone(), &dir, false).await;
    std::fs::write(dir.join("shared.bin"), b"new arrival").unwrap();
    m.refresh_url(id, &url).await.unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
    assert_eq!(t.target, Some(dir.join("shared (1).bin")));
    assert_eq!(
        std::fs::read(dir.join("shared.bin")).unwrap(),
        b"new arrival"
    );
    assert_eq!(
        file_sha(&dir.join("shared (1).bin")),
        expected_sha(115, 2 << 20)
    );
}

#[tokio::test]
async fn reliability_failed_verification_preserves_original_in_every_mode() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("failed-overwrite");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    for query in ["size=32K", "size=32K&range=0", "size=0"] {
        let path = dir.join("old.bin");
        std::fs::write(&path, b"known good").unwrap();
        let mut nt = NewTask::new(format!("{}/file?{query}", s.url()), &dir);
        nt.file_name = Some("old.bin".into());
        nt.overwrite = true;
        nt.checksum = Some("0".repeat(64).parse().unwrap());
        let id = m.add(nt).unwrap();
        m.wait_idle().await.unwrap();
        let t = m.task(id).unwrap().unwrap();
        assert_eq!(t.status, TaskStatus::Failed, "{query}: {t:?}");
        assert!(t.error.unwrap().contains("checksum"));
        assert!(std::fs::read(&path).unwrap() == b"known good", "{query}");
        m.remove(id, false).await.unwrap();
    }
}

#[tokio::test]
async fn reliability_refresh_unverifiable_file_keeps_saved_bytes() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("unverified-refresh");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let url = format!("{}/file?size=2M&seed=116&etag=0&lastmod=0", s.url());
    let id = interrupted(&m, url, &dir, false).await;
    let part = dir.join("shared.bin.part");
    let hash = file_sha(&part);
    let segments = m.saved_segments(id).unwrap();
    for query in [
        "size=2M&seed=117&etag=0&lastmod=0",
        "size=32K&seed=117&range=0",
        "size=0",
    ] {
        m.refresh_url(id, &format!("{}/file?{query}", s.url()))
            .await
            .unwrap();
        m.wait_idle().await.unwrap();
        let t = m.task(id).unwrap().unwrap();
        assert_eq!(t.status, TaskStatus::Failed, "{query}: {t:?}");
        assert_eq!(m.saved_segments(id).unwrap(), segments);
        assert_eq!(file_sha(&part), hash);
        assert!(!dir.join("shared.bin").exists());
    }
    m.restart(id).await.unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(file_sha(&dir.join("shared.bin")), expected_sha(117, 0));
}

#[tokio::test]
async fn reliability_history_removal_leaves_other_download_intact() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("delete-isolation");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let old = m
        .add(NewTask::new(
            format!("{}/file?size=1K&name=shared.bin", s.url()),
            &dir,
        ))
        .unwrap();
    m.wait_idle().await.unwrap();
    let url = format!("{}/file?size=2M&seed=118", s.url());
    let id = interrupted(&m, url.clone(), &dir, true).await;
    let part = dir.join("shared.bin.part");
    let before = file_sha(&part);
    m.remove(old, false).await.unwrap();
    assert!(
        part.exists(),
        "removing history also removed another task's partial data"
    );
    assert_eq!(file_sha(&part), before);
    m.refresh_url(id, &url).await.unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(
        file_sha(&dir.join("shared.bin")),
        expected_sha(118, 2 << 20)
    );
}

#[tokio::test]
async fn reliability_stop_queue_includes_pending_final_retry() {
    let m = Manager::with_db(
        Db::open_in_memory().unwrap(),
        engine(),
        ManagerConfig {
            autostart: false,
            ..cfg()
        },
    )
    .unwrap();
    let mut t = NewTask::new("http://127.0.0.1/never-requested", tempdir("stop-retry"));
    t.paused = true;
    let q = t.queue;
    let id = m.add(t).unwrap();
    m.db()
        .set_status(id, TaskStatus::Failed, Some("offline"))
        .unwrap();
    m.db()
        .set_retry(id, Some(i64::MAX), cfg().max_auto_retries)
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), m.wait_idle())
            .await
            .is_err()
    );
    assert_eq!(m.stop_queue(q).await.unwrap(), 1);
    assert!(!m.has_pending_retries(q).unwrap());
    assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Paused);
    m.db().set_retry(id, None, 1).unwrap();
    m.db()
        .set_status(id, TaskStatus::Failed, Some("permanent"))
        .unwrap();
    tokio::time::timeout(Duration::from_millis(500), m.wait_idle())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn reliability_cancel_during_rate_limit_wait() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("cancel-throttled");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let mut task = NewTask::new(format!("{}/file?size=128K&seed=121", s.url()), &dir);
    task.paused = true;
    let id = m.add(task).unwrap();
    m.set_task_rate_limit(id, 1).unwrap();
    m.resume(id).unwrap();
    wait_status(&m, id, TaskStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    tokio::time::timeout(Duration::from_secs(2), m.pause(id))
        .await
        .unwrap()
        .unwrap();
    m.set_task_rate_limit(id, 0).unwrap();
    m.resume(id).unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(
        file_sha(&m.task(id).unwrap().unwrap().target.unwrap()),
        expected_sha(121, 128 << 10)
    );
}

#[tokio::test]
async fn reliability_delete_history_after_target_replacement() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("replace-original");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let id = m
        .add(NewTask::new(
            format!("{}/file?size=4&name=doc.bin", s.url()),
            &dir,
        ))
        .unwrap();
    m.wait_idle().await.unwrap();
    let target = dir.join("doc.bin");
    std::fs::write(dir.join("new.bin"), b"mine").unwrap();
    std::fs::rename(dir.join("new.bin"), &target).unwrap();
    let _ = m.remove(id, true).await;
    assert_eq!(std::fs::read(&target).unwrap(), b"mine");
}

#[tokio::test]
async fn reliability_another_task_cannot_claim_paused_part_as_output() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("reserved-part");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let url = format!("{}/file?size=2M&seed=105", s.url());
    let first = interrupted(&m, url.clone(), &dir, false).await;
    let part = dir.join("shared.bin.part");
    let before = file_sha(&part);
    let mut second = NewTask::new(format!("{}/file?size=8K", s.url()), &dir);
    second.file_name = Some("shared.bin.part".into());
    second.overwrite = true;
    let second = m.add(second).unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(m.task(second).unwrap().unwrap().status, TaskStatus::Failed);
    assert_eq!(file_sha(&part), before);
    m.refresh_url(first, &url).await.unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(
        file_sha(&dir.join("shared.bin")),
        expected_sha(105, 2 << 20)
    );
}

#[tokio::test]
async fn reliability_swapped_part_is_never_published_or_deleted() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("live-swap");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    for pause in [true, false] {
        let name = format!("doc-{pause}.bin");
        let mut t = NewTask::new(
            format!("{}/file?size=512K&rate=512K&name={name}", s.url()),
            &dir,
        );
        t.connections = 1;
        let id = m.add(t).unwrap();
        tokio::time::timeout(Duration::from_secs(8), async {
            while !m.progress(id).is_some_and(|p| p.downloaded > 0) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let part = dir.join(format!("{name}.part"));
        std::fs::rename(&part, dir.join(format!("{name}.moved"))).unwrap();
        std::fs::File::create_new(&part)
            .unwrap()
            .set_len(512 << 10)
            .unwrap();
        if pause {
            m.pause(id).await.unwrap();
        }
        m.wait_idle().await.unwrap();
        assert_ne!(m.task(id).unwrap().unwrap().status, TaskStatus::Completed);
        m.remove(id, false).await.unwrap();
        assert!(part.is_file() && !dir.join(name).exists());
    }
}

#[tokio::test]
async fn reliability_refresh_drops_stale_site_credentials() {
    let m = Manager::with_db(
        Db::open_in_memory().unwrap(),
        engine(),
        ManagerConfig {
            autostart: false,
            ..cfg()
        },
    )
    .unwrap();
    let mut t = NewTask::new("https://a.example.test/file", tempdir("changed-site"));
    t.headers = vec![
        ("Cookie".into(), "old=1".into()),
        ("Authorization".into(), "old".into()),
    ];
    t.auth = Some(engine::Credentials::new("sample", "sample"));
    t.paused = true;
    let id = m.add(t).unwrap();
    m.refresh_url(id, "https://b.example.test/file")
        .await
        .unwrap();
    let refreshed = m.task(id).unwrap().unwrap();
    assert!(refreshed.headers.is_empty() && refreshed.auth_user.is_none());
}

#[tokio::test]
async fn reliability_simultaneous_stops_wait_for_worker() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("wait-worker");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let id = m
        .add(NewTask::new(
            format!("{}/file?size=2M&rate=128K", s.url()),
            &dir,
        ))
        .unwrap();
    wait_status(&m, id, TaskStatus::Downloading).await;
    let (a, b) = tokio::join!(biased; m.pause(id), async {
        m.remove(id, false).await.unwrap();
        m.task(id).unwrap().is_none()
    });
    let _ = a;
    assert!(
        b,
        "remove returned before the worker acknowledged cancellation"
    );
}
