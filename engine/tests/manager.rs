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
            // Drop the download without Manager::shutdown, but wait on this
            // blocking thread for the old runtime to exit. A detached write
            // or checkpoint could otherwise still hold the .part lock.
            drop(rt);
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
        let segments = db.segments(id).unwrap();
        let saved = segments.iter().map(|s| s.downloaded()).sum::<u64>();
        assert_eq!(saved, t.downloaded);
        saved
    };

    // Second "process": reopening recovers and finishes the task.
    let m = Manager::open(&db_path, engine(), cfg()).unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(
        t.status,
        TaskStatus::Completed,
        "recovery from {before} bytes: {t:?}, error={:?}",
        t.error
    );
    assert!(before > 0);
    assert_eq!(t.downloaded, size);
    assert!(m.saved_segments(id).unwrap().is_empty());
    assert!(!dir.join("c.bin.part").exists());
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
    let key = store.0.lock().unwrap().keys().next().unwrap().clone();
    assert!(key.starts_with("task-v2-"));
    let payload: serde_json::Value =
        serde_json::from_str(&store.get(&key).unwrap().unwrap()).unwrap();
    assert_eq!(payload["auth"]["password"], "secret");
    assert!(store.get(&format!("task-{id}")).unwrap().is_none());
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
    let other_queue = m.create_queue("day", 1).unwrap();
    let mut other = NewTask::new("https://example.invalid/day", tempdir("stop-other"));
    other.queue = other_queue;
    let other = m.add(other).unwrap();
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
    assert_eq!(m.task(other).unwrap().unwrap().status, TaskStatus::Queued);
    m.pause_all().await.unwrap();
    assert_eq!(m.task(other).unwrap().unwrap().status, TaskStatus::Paused);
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
async fn stop_queue_rolls_back_on_error_without_losing_retry_or_emitting_pause() {
    let path = tempdir("stop-rollback").join("tasks.db");
    let m = unscheduled(Db::open(&path).unwrap());
    let add = || {
        m.add(NewTask::new("https://example.invalid/never", "."))
            .unwrap()
    };
    let first = add();
    let second = add();
    m.db()
        .set_status(first, TaskStatus::Failed, Some("offline"))
        .unwrap();
    m.db().set_retry(first, Some(123), 2).unwrap();
    let edit = rusqlite::Connection::open(&path).unwrap();
    edit.execute_batch(&format!(
        "CREATE TRIGGER stop_error BEFORE UPDATE OF status ON tasks
         WHEN OLD.id={} AND NEW.status='paused' BEGIN SELECT RAISE(ABORT, 'test'); END;",
        second.0
    ))
    .unwrap();
    let mut events = m.subscribe();
    assert!(m.stop_queue(engine::DEFAULT_QUEUE).await.is_err());
    assert!(events.try_recv().is_err());
    let task = m.task(first).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Failed);
    assert_eq!(task.retry_at, Some(123));
    assert_eq!(m.db().auto_retries(first).unwrap(), 2);
    assert_eq!(m.task(second).unwrap().unwrap().status, TaskStatus::Queued);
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
    assert_eq!(m.verified_target(id).unwrap(), target);
    std::fs::write(dir.join("new.bin"), b"mine").unwrap();
    std::fs::rename(dir.join("new.bin"), &target).unwrap();
    assert!(m.verified_target(id).is_err());
    assert!(m.remove(id, true).await.is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"mine");
}

#[tokio::test]
async fn reliability_invalid_sqlite_segments_fail_before_request_or_publication() {
    let dir = tempdir("bad-checkpoint");
    let path = dir.join("tasks.db");
    let db = Db::open(&path).unwrap();
    let m = unscheduled(db.clone());
    let id = m
        .add(NewTask::new("https://example.invalid/never", &dir))
        .unwrap();
    let target = dir.join("out.bin");
    let part = dir.join("out.bin.part");
    std::fs::write(&part, b"abcdefg_").unwrap();
    db.set_started(id, &target, Some(8), true).unwrap();
    let edit = rusqlite::Connection::open(&path).unwrap();
    edit.execute(
        "UPDATE tasks SET state_url=url, downloaded=8 WHERE id=?1",
        [id.0],
    )
    .unwrap();
    // Both rows are marked done, their lengths sum to 8, but byte 3 occurs
    // twice and byte 7 is missing. Summed progress is not enough.
    edit.execute("INSERT INTO segments VALUES (?1,0,4,4), (?1,3,7,7)", [id.0])
        .unwrap();
    assert!(m.saved_segments(id).is_err());
    drop(m);
    let m = Manager::with_db(db, engine(), cfg()).unwrap();
    m.wait_idle().await.unwrap();
    let task = m.task(id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Failed);
    assert!(task.error.unwrap().contains("corrupt segment table"));
    assert_eq!(std::fs::read(&part).unwrap(), b"abcdefg_");
    assert!(!target.exists());
    for sql in [
        "UPDATE segments SET pos=-1 WHERE start=3",
        "DELETE FROM segments",
        "UPDATE tasks SET size=-1",
    ] {
        edit.execute(sql, []).unwrap();
        assert!(m.saved_segments(id).is_err());
    }
    m.remove(id, false).await.unwrap();
    assert_eq!(std::fs::read(&part).unwrap(), b"abcdefg_");
    m.shutdown().await;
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
        let swap = std::fs::rename(&part, dir.join(format!("{name}.moved")));
        if cfg!(windows) {
            // The Windows writer denies delete sharing, including renames.
            assert!(swap.is_err());
            m.pause(id).await.unwrap();
            m.remove(id, false).await.unwrap();
            assert!(!part.exists() && !dir.join(name).exists());
            continue;
        }
        swap.unwrap();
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

fn unscheduled(db: std::sync::Arc<Db>) -> Manager {
    Manager::with_db(
        db,
        engine(),
        ManagerConfig {
            autostart: false,
            ..cfg()
        },
    )
    .unwrap()
}

#[test]
fn task_info_reports_retry_without_exposing_request_headers() {
    let m = unscheduled(Db::open_in_memory().unwrap());
    let mut t = NewTask::new("https://example.test/x", tempdir("retry-at"));
    t.headers = vec![("Cookie".into(), "session=private".into())];
    let id = m.add(t).unwrap();
    m.db()
        .set_status(id, TaskStatus::Failed, Some("offline"))
        .unwrap();
    m.db().set_retry(id, Some(12345), 1).unwrap();
    let task = m.task(id).unwrap().unwrap();
    assert_eq!(task.headers[0].1, "session=private");
    let json = serde_json::to_value(&task).unwrap();
    assert!(json.get("headers").is_none());
    assert_eq!(json["retry_at"], 12345);
    m.resume(id).unwrap();
    let list = serde_json::to_value(m.tasks().unwrap()).unwrap();
    assert!(list[0]["retry_at"].is_null());
    assert!(!list.to_string().contains("session=private"));
}

#[test]
fn move_task_invalid_source_cannot_renumber_queue() {
    let m = unscheduled(Db::open_in_memory().unwrap());
    let id = m
        .add(NewTask::new(
            "https://example.test/1",
            tempdir("queue-missing"),
        ))
        .unwrap();
    let before = m.tasks().unwrap();
    assert!(m.move_task(TaskId(id.0 + 1), before[0].queue, 0).is_err());
    assert_eq!(m.tasks().unwrap(), before);
}

#[test]
fn move_task_rolls_back_if_an_update_fails() {
    let dir = tempdir("queue-rollback");
    let path = dir.join("tasks.db");
    let m = unscheduled(Db::open(&path).unwrap());
    let first = m.add(NewTask::new("https://example.test/1", &dir)).unwrap();
    let last = m.add(NewTask::new("https://example.test/2", &dir)).unwrap();
    let before = m.tasks().unwrap();
    let c = rusqlite::Connection::open(&path).unwrap();
    for rejection in ["FAIL, 'test failure'", "IGNORE"] {
        c.execute_batch(&format!(
            "DROP TRIGGER IF EXISTS reject_move;
             CREATE TRIGGER reject_move BEFORE UPDATE OF position ON tasks
             WHEN NEW.id = {} BEGIN SELECT RAISE({rejection}); END;",
            first.0
        ))
        .unwrap();
        assert!(
            m.move_task(last, before[0].queue, 0).is_err(),
            "{rejection}"
        );
        assert_eq!(m.tasks().unwrap(), before);
    }
}

#[test]
fn move_task_deleted_anchor_id_is_not_recycled() {
    let dir = tempdir("queue-recycled");
    let path = dir.join("tasks.db");
    let m = unscheduled(Db::open(&path).unwrap());
    let anchor = m.add(NewTask::new("https://example.test/1", &dir)).unwrap();
    m.db().delete_task(anchor).unwrap();
    drop(m);
    let m = unscheduled(Db::open(&path).unwrap());
    let replacement = m.add(NewTask::new("https://example.test/2", &dir)).unwrap();
    assert_ne!(replacement, anchor);
}

#[test]
fn move_task_before_requires_a_current_destination_anchor() {
    let m = unscheduled(Db::open_in_memory().unwrap());
    let dir = tempdir("queue-anchor");
    let src = engine::DEFAULT_QUEUE;
    let dst = m.create_queue("secondary", 1).unwrap();
    let add = |queue| {
        let mut t = NewTask::new("https://example.test/x", &dir);
        t.queue = queue;
        m.add(t).unwrap()
    };
    let (a, b, c, d) = (add(src), add(src), add(dst), add(dst));
    let before = m.tasks().unwrap();
    for (queue, anchor) in [
        (engine::QueueId(999), None),
        (src, Some(a)),
        (dst, Some(b)),
        (dst, Some(TaskId(999))),
    ] {
        assert!(m.move_task_before(a, queue, anchor).is_err());
        assert_eq!(m.tasks().unwrap(), before);
    }

    m.move_task_before(a, dst, Some(d)).unwrap();
    assert_eq!(m.db().queued(src).unwrap(), [b]);
    assert_eq!(m.db().queued(dst).unwrap(), [c, a, d]);
    m.move_task_before(d, dst, Some(c)).unwrap();
    assert_eq!(m.db().queued(dst).unwrap(), [d, c, a]);
    m.move_task_before(d, dst, None).unwrap();
    assert_eq!(m.db().queued(dst).unwrap(), [c, a, d]);
    m.move_task(b, dst, 1).unwrap();
    assert_eq!(m.db().queued(dst).unwrap(), [c, b, a, d]);
    m.db().delete_task(d).unwrap();
    let before = m.tasks().unwrap();
    assert!(m.move_task_before(c, dst, Some(d)).is_err());
    assert_eq!(m.tasks().unwrap(), before);
}

fn queue_error(result: engine::Result<()>, code: &str) {
    let error = result.unwrap_err();
    assert!(
        matches!(&error, engine::Error::State(s) if s == code),
        "{error}"
    );
}

#[test]
fn custom_queue_rename_validates_without_changing_tasks_or_limits() {
    let m = unscheduled(Db::open_in_memory().unwrap());
    let q = m.create_queue("阅读", 4).unwrap();
    let other = m.create_queue(" 文档 ", 1).unwrap();
    let mut t = NewTask::new("https://example.test/1", tempdir("queue-rename"));
    t.queue = q;
    m.add(t).unwrap();
    let before = m.queues().unwrap();
    let tasks = m.tasks().unwrap();
    queue_error(
        m.rename_queue(engine::DEFAULT_QUEUE, "new"),
        "queue_default",
    );
    queue_error(
        m.rename_queue(engine::QueueId(222), "new"),
        "queue_not_found",
    );
    queue_error(m.rename_queue(q, "\n\t　 "), "queue_name_empty");
    queue_error(m.rename_queue(q, &"文".repeat(65)), "queue_name_too_long");
    queue_error(m.rename_queue(q, " 文档"), "queue_name_taken");
    queue_error(m.rename_queue(other, "main"), "queue_name_taken");
    assert_eq!(m.queues().unwrap(), before);

    let name = "文".repeat(64);
    m.rename_queue(q, &format!(" {name}  ")).unwrap();
    m.rename_queue(q, &name).unwrap();
    let mut expected = before;
    expected[1].name = name;
    assert_eq!(m.queues().unwrap(), expected);
    assert_eq!(m.tasks().unwrap(), tasks);
}

#[test]
fn custom_queue_delete_rejects_all_task_states_and_never_recycles_ids() {
    let dir = tempdir("queue-delete");
    let path = dir.join("tasks.db");
    let m = unscheduled(Db::open(&path).unwrap());
    let q = m.create_queue("下载", 1).unwrap();
    let mut t = NewTask::new("https://example.test/1", &dir);
    t.queue = q;
    let id = m.add(t).unwrap();
    let before = m.queues().unwrap();
    queue_error(m.delete_empty_queue(engine::DEFAULT_QUEUE), "queue_default");
    queue_error(
        m.delete_empty_queue(engine::QueueId(222)),
        "queue_not_found",
    );
    for status in [
        TaskStatus::Paused,
        TaskStatus::Completed,
        TaskStatus::Failed,
        TaskStatus::NeedsRefresh,
        TaskStatus::Downloading,
        TaskStatus::Queued,
    ] {
        m.db().set_status(id, status, None).unwrap();
        let task = m.task(id).unwrap();
        queue_error(m.delete_empty_queue(q), "queue_not_empty");
        assert_eq!(m.task(id).unwrap(), task);
        assert_eq!(m.queues().unwrap(), before);
    }

    m.move_task_before(id, engine::DEFAULT_QUEUE, None).unwrap();
    m.delete_empty_queue(q).unwrap();
    queue_error(m.delete_empty_queue(q), "queue_not_found");
    assert_eq!(m.queues().unwrap().len(), 1);
    drop(m);
    let m = unscheduled(Db::open(&path).unwrap());
    let replacement = m.create_queue("下载", 2).unwrap();
    assert!(replacement.0 > q.0);
    assert!(m.move_task_before(id, q, None).is_err());
    assert_eq!(m.task(id).unwrap().unwrap().queue, engine::DEFAULT_QUEUE);
    queue_error(m.rename_queue(q, "stale"), "queue_not_found");
}

#[test]
fn custom_queue_delete_rolls_back_if_recording_id_fails() {
    let path = tempdir("queue-delete-rollback").join("tasks.db");
    let m = unscheduled(Db::open(&path).unwrap());
    let q = m.create_queue("下载", 1).unwrap();
    let before = m.queues().unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_meta BEFORE INSERT ON meta
         BEGIN SELECT RAISE(FAIL, 'test failure'); END;",
        )
        .unwrap();
    assert!(m.delete_empty_queue(q).is_err());
    assert_eq!(m.queues().unwrap(), before);
}

#[tokio::test]
async fn checked_refresh_only_reuses_verified_partial_bytes() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("checked-refresh");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let url = format!("{}/file?size=2M&seed=124", s.url());
    let id = interrupted(&m, url.clone(), &dir, false).await;
    let old = m.task(id).unwrap().unwrap();
    let part = dir.join("shared.bin.part");
    let hash = file_sha(&part);
    let segments = m.saved_segments(id).unwrap();
    let mut events = m.subscribe();

    for (path, reason, size) in [
        ("file?size=2M&seed=125", "remote_changed", 2 << 20),
        ("file?size=1M&seed=124", "remote_changed", 1 << 20),
        ("file?size=2M&seed=124&range=0", "remote_changed", 2 << 20),
        ("dl/other?size=2M&seed=124", "unverifiable", 2 << 20),
    ] {
        let next = format!("{}/{path}", s.url());
        let check = m.preview_refresh(id, &next, None).await.unwrap();
        assert!(!check.usable, "{check:?}");
        assert_eq!(check.reason.as_deref(), Some(reason));
        assert_eq!(check.server_size, Some(size));
        assert_eq!(check.resumable_bytes, 0);
        assert!(m.refresh_checked(id, &next, None).await.is_err());
    }

    let check = m.preview_refresh(id, &url, None).await.unwrap();
    assert!(check.usable && check.reason.is_none());
    assert_eq!(check.server_size, Some(2 << 20));
    assert_eq!(check.resumable_bytes, old.downloaded);
    assert_eq!(m.task(id).unwrap().unwrap(), old);
    assert_eq!(m.saved_segments(id).unwrap(), segments);
    assert_eq!(file_sha(&part), hash);
    assert!(events.try_recv().is_err());
    m.refresh_checked(id, &url, None).await.unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(
        file_sha(&dir.join("shared.bin")),
        expected_sha(124, 2 << 20)
    );
    assert!(!m.preview_refresh(id, &url, None).await.unwrap().usable);
    assert!(m.refresh_checked(id, &url, None).await.is_err());
}

#[tokio::test]
async fn checked_refresh_keeps_unverifiable_and_replaced_partials() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("checked-partial");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let url = format!("{}/file?size=2M&seed=126&etag=0", s.url());
    let id = interrupted(&m, url.clone(), &dir, false).await;
    let old = m.task(id).unwrap().unwrap();
    let check = m.preview_refresh(id, &url, None).await.unwrap();
    assert_eq!(check.reason.as_deref(), Some("unverifiable"));
    assert!(m.refresh_checked(id, &url, None).await.is_err());

    let part = dir.join("shared.bin.part");
    std::fs::rename(&part, dir.join("original")).unwrap();
    std::fs::write(&part, vec![7; 2 << 20]).unwrap();
    let check = m.preview_refresh(id, &old.url, None).await.unwrap();
    assert_eq!(check.reason.as_deref(), Some("partial_changed"));
    assert!(m.refresh_checked(id, &old.url, None).await.is_err());
    assert_eq!(m.task(id).unwrap().unwrap(), old);
    assert_eq!(std::fs::read(part).unwrap(), vec![7; 2 << 20]);
}

#[tokio::test]
async fn checked_refresh_probes_again_and_scopes_credentials() {
    let s = TestServer::spawn_local().await.unwrap();
    let other = TestServer::spawn_local().await.unwrap();
    let m = unscheduled(Db::open_in_memory().unwrap());
    let mut task = NewTask::new(format!("{}/file", s.url()), tempdir("checked-auth"));
    task.headers = vec![("Cookie".into(), "session=private".into())];
    task.auth = Some(engine::Credentials::new("ydm", "secret"));
    task.paused = true;
    let id = m.add(task).unwrap();
    let old = m.task(id).unwrap().unwrap();
    let same = format!("{}/file?auth=basic", s.url());
    assert!(m.preview_refresh(id, &same, None).await.unwrap().usable);
    let other_auth = format!("{}/file?auth=basic", other.url());
    for (url, headers) in [(&same, Some(vec![])), (&other_auth, None)] {
        let check = m.preview_refresh(id, url, headers).await.unwrap();
        assert_eq!(check.reason.as_deref(), Some("http_401"));
    }
    let expires = format!(
        "{}/file?key=private&fail_after=1&fail=2&fail_status=403",
        other.url()
    );
    let check = m.preview_refresh(id, &expires, None).await.unwrap();
    assert!(check.usable);
    assert_eq!(check.resumable_bytes, 0);
    let error = m.refresh_checked(id, &expires, None).await.unwrap_err();
    assert!(!error.to_string().contains("private"));
    let invalid = vec![("Cookie".into(), "private\nheader".into())];
    let bad = m.preview_refresh(id, &same, Some(invalid)).await.unwrap();
    assert_eq!(bad.reason.as_deref(), Some("invalid_headers"));
    assert_eq!(m.task(id).unwrap().unwrap(), old);

    let fresh = format!("{}/file?seed=9", other.url());
    m.refresh_checked(id, &fresh, None).await.unwrap();
    let task = m.task(id).unwrap().unwrap();
    assert_eq!(task.url, fresh);
    assert_eq!(task.status, TaskStatus::Queued);
    assert!(task.auth_user.is_none() && task.headers.is_empty());
}

#[tokio::test]
async fn checked_refresh_rejects_task_changed_during_probe() {
    let s = TestServer::spawn_local().await.unwrap();
    let m = unscheduled(Db::open_in_memory().unwrap());
    let mut t = NewTask::new(format!("{}/file", s.url()), tempdir("checked-race"));
    t.paused = true;
    let id = m.add(t).unwrap();
    let fresh = format!("{}/file?seed=9", s.url());
    let (result, newer) = tokio::join!(biased; m.refresh_checked(id, &fresh, None), async {
        m.resume(id).unwrap();
        m.task(id).unwrap().unwrap()
    });
    assert!(result.is_err());
    assert_eq!(m.task(id).unwrap().unwrap(), newer);
}

#[tokio::test]
async fn checked_refresh_rejects_busy_task_without_stopping_it() {
    let s = TestServer::spawn_local().await.unwrap();
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let mut t = NewTask::new(
        format!("{}/file?size=2M&rate=64K", s.url()),
        tempdir("checked-busy"),
    );
    t.connections = 1;
    let id = m.add(t).unwrap();
    wait_status(&m, id, TaskStatus::Downloading).await;
    let url = format!("{}/file?size=2M", s.url());
    let check = m.preview_refresh(id, &url, None).await.unwrap();
    assert_eq!(check.reason.as_deref(), Some("task_busy"));
    assert!(m.refresh_checked(id, &url, None).await.is_err());
    assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Downloading);
    m.remove(id, false).await.unwrap();
}

#[tokio::test]
async fn checked_refresh_rejects_ignored_database_update_without_events() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("checked-db");
    let path = dir.join("tasks.db");
    let m = unscheduled(Db::open(&path).unwrap());
    let mut t = NewTask::new(format!("{}/file", s.url()), &dir);
    t.paused = true;
    let id = m.add(t).unwrap();
    let old = m.task(id).unwrap();
    let mut events = m.subscribe();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_refresh BEFORE UPDATE OF url ON tasks
         BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    assert!(
        m.refresh_checked(id, &format!("{}/file?seed=9", s.url()), None)
            .await
            .is_err()
    );
    assert_eq!(m.task(id).unwrap(), old);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn checked_refresh_media_checks_playlist_without_creating_output() {
    let s = TestServer::spawn_local().await.unwrap();
    let m = unscheduled(Db::open_in_memory().unwrap());
    let dir = tempdir("checked-hls");
    let mut t = NewTask::new(format!("{}/hls/master.m3u8", s.url()), &dir);
    t.paused = true;
    t.media = Some(engine::MediaSpec {
        kind: engine::media::MediaKind::Hls,
        video: None,
        audio: None,
    });
    let id = m.add(t).unwrap();
    let old = m.task(id).unwrap().unwrap();
    let bad = format!("{}/file?size=32", s.url());
    assert!(!m.preview_refresh(id, &bad, None).await.unwrap().usable);
    assert!(m.refresh_checked(id, &bad, None).await.is_err());
    let good = format!("{}/hls/master.m3u8?refresh=1", s.url());
    let check = m.preview_refresh(id, &good, None).await.unwrap();
    assert!(check.usable);
    assert_eq!(check.resumable_bytes, 0);
    assert_eq!(check.server_size, None);
    assert_eq!(m.task(id).unwrap().unwrap(), old);
    assert_eq!(dir.read_dir().unwrap().count(), 0);
}

#[test]
fn retry_after_wake_only_requeues_pending_failures_and_keeps_retry_budget() {
    let m = unscheduled(Db::open_in_memory().unwrap());
    let dir = tempdir("wake-pending");
    let add = |status, retry_at| {
        let id = m.add(NewTask::new("https://example.test/1", &dir)).unwrap();
        m.db().set_status(id, status, Some("offline")).unwrap();
        m.db().set_retry(id, retry_at, 2).unwrap();
        id
    };
    let pending = add(TaskStatus::Failed, Some(i64::MAX));
    add(TaskStatus::Failed, None);
    add(TaskStatus::Paused, Some(99));
    add(TaskStatus::Completed, Some(99));
    add(TaskStatus::NeedsRefresh, Some(99));
    let old = m.tasks().unwrap();
    let mut events = m.subscribe();
    assert_eq!(m.retry_pending_after_wake().unwrap(), 1);
    let current = m.tasks().unwrap();
    assert_eq!(&current[1..], &old[1..]);
    assert_eq!(current[0].status, TaskStatus::Queued);
    assert!(current[0].retry_at.is_none() && current[0].error.is_none());
    assert_eq!(m.db().auto_retries(pending).unwrap(), 2);
    assert_eq!(
        events.try_recv().unwrap(),
        Event::Status {
            id: pending,
            status: TaskStatus::Queued,
            error: None
        }
    );
    assert_eq!(m.retry_pending_after_wake().unwrap(), 0);
    assert!(events.try_recv().is_err());
}

#[test]
fn retry_after_wake_rolls_back_without_emitting_partial_events() {
    let dir = tempdir("wake-rollback");
    let path = dir.join("tasks.db");
    let m = unscheduled(Db::open(&path).unwrap());
    for _ in 0..2 {
        let id = m.add(NewTask::new("https://example.test/1", &dir)).unwrap();
        m.db()
            .set_status(id, TaskStatus::Failed, Some("offline"))
            .unwrap();
        m.db().set_retry(id, Some(99), 1).unwrap();
    }
    let before = m.tasks().unwrap();
    let mut events = m.subscribe();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER reject_retry BEFORE UPDATE OF status ON tasks
         WHEN NEW.id = {} BEGIN SELECT RAISE(FAIL, 'test failure'); END;",
            before[1].id.0
        ))
        .unwrap();
    assert!(m.retry_pending_after_wake().is_err());
    assert_eq!(m.tasks().unwrap(), before);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn task_info_invalid_request_does_not_echo_private_header_in_error() {
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let mut t = NewTask::new("http://127.0.0.1/invalid", tempdir("private-header"));
    t.headers = vec![("Cookie".into(), "session=private\nwrong".into())];
    let id = m.add(t).unwrap();
    wait_status(&m, id, TaskStatus::Failed).await;
    let json = serde_json::to_string(&m.task(id).unwrap().unwrap()).unwrap();
    assert!(!json.contains("session=private"));
}

#[tokio::test]
async fn diagnostics_hide_signed_url_in_errors_and_preserve_original_request() {
    let s = TestServer::spawn_local().await.unwrap();
    let url = format!(
        "{}/file?key=private&fail=5&fail_status=403#private",
        s.url()
    );
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let mut events = m.subscribe();
    let id = m.add(NewTask::new(&url, tempdir("private-url"))).unwrap();
    wait_status(&m, id, TaskStatus::NeedsRefresh).await;
    let task = m.task(id).unwrap().unwrap();
    assert_eq!(task.url, url);
    assert!(!format!("{task:?}").contains("private"));
    let error = task.error.unwrap();
    assert!(error.contains("403"));
    assert!(!error.contains("private"));
    while let Ok(event) = events.try_recv() {
        assert!(!format!("{event:?}").contains("private"));
    }
    let valid = format!("{}/file?size=11&token=private", s.url());
    let info = m.engine().probe(&valid, &[]).await.unwrap();
    assert_eq!(info.size, Some(11));
    assert_eq!(info.final_url.as_str(), valid);
    assert!(!format!("{info:?}").contains("private"));
}

#[tokio::test]
async fn checkpoint_does_not_turn_range_support_into_a_resume_promise() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("unverified-range");
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg()).unwrap();
    let id = m
        .add(NewTask::new(
            format!(
                "{}/file?size=1M&name=file.bin&seed=7&etag=0&lastmod=0",
                server.url()
            ),
            &dir,
        ))
        .unwrap();
    m.wait_idle().await.unwrap();
    let task = m.task(id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Completed);
    assert_eq!(task.resumable, Some(false));
    assert_eq!(file_sha(&dir.join("file.bin")), expected_sha(7, 1 << 20));
    m.shutdown().await;
}
