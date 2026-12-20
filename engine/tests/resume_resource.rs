//! A strong ETag identifies a representation within one resource. Two
//! resources behind one redirect are allowed to use the same value.
mod common;

use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

use common::*;
use engine::{
    CancelToken, Error, Manager, ManagerConfig, NewTask, Output, Progress, TaskStatus, manager::Db,
    state::SavedState,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

const SIZE: usize = 512 * 1024;
const TOKEN: &str = "temporary-final-signature";

async fn fixture() -> (String, Arc<AtomicU8>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let phase = Arc::new(AtomicU8::new(0));
    let current = phase.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = socket.accept().await {
            let mode = current.load(Ordering::Acquire);
            let mut reader = BufReader::new(&mut stream);
            let mut request = String::new();
            if reader.read_line(&mut request).await.unwrap() == 0 {
                continue;
            }
            let mut offset = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(range) = line.to_lowercase().strip_prefix("range: bytes=") {
                    offset = range.split_once('-').unwrap().0.parse::<usize>().unwrap();
                }
            }
            if request.contains(" /latest ") {
                let path = if mode == 1 { "b" } else { "a" };
                let response = format!(
                    "HTTP/1.1 302 Found\r\nLocation: /{path}?sig={TOKEN}{mode}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(response.as_bytes()).await.unwrap();
                continue;
            }
            let tag =
                if mode == 0 && (request.contains(" /direct ") || request.contains(" /dated ")) {
                    ""
                } else if request.contains(" /dated ") {
                    "Last-Modified: Thu, 01 Jan 1970 00:00:00 GMT\r\n"
                } else {
                    "ETag: \"shared\"\r\n"
                };
            let head = request.starts_with("HEAD ");
            let status = if head {
                "200 OK".to_owned()
            } else {
                format!(
                    "206 Partial Content\r\nContent-Range: bytes {offset}-{}/{SIZE}",
                    SIZE - 1
                )
            };
            let response = format!(
                "HTTP/1.1 {status}\r\n{tag}Accept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                SIZE - offset
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            if !head {
                // Truncate the first attempt after a known prefix.
                let count = if mode == 0 { SIZE / 2 } else { SIZE - offset };
                let byte = if mode == 1 { b'B' } else { b'A' };
                stream.write_all(&vec![byte; count]).await.unwrap();
            }
        }
    });
    (base, phase)
}

async fn failed_then_changed(endpoint: &str) {
    let (base, phase) = fixture().await;
    let dir = tempdir(endpoint);
    let mut req = request(format!("{base}/{endpoint}"), &dir);
    req.output = Output::File(dir.join("test.bin"));
    req.connections = 1;
    req.retry.max_retries = 0;
    let eng = engine();
    let run = || eng.download(req.clone(), Progress::new(), CancelToken::new());
    assert!(run().await.is_err());
    let part = dir.join("test.bin.part");
    let checkpoint = dir.join("test.bin.ydm");
    let saved = SavedState::load(&checkpoint).unwrap().unwrap();
    assert_eq!(saved.downloaded(), (SIZE / 2) as u64);
    let bytes = std::fs::read(&checkpoint).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains(TOKEN));
    let original = file_sha(&part);
    phase.store(1, Ordering::Release);
    let result = run().await;
    assert!(matches!(result, Err(Error::RemoteChanged)), "{result:?}");
    assert_eq!(std::fs::read(&checkpoint).unwrap(), bytes);
    assert_eq!(file_sha(&part), original);
    assert!(!dir.join("test.bin").exists());
    if endpoint == "latest" {
        // Original resource, original strong ETag, new query signature.
        phase.store(2, Ordering::Release);
        let done = run().await.unwrap();
        assert_eq!(done.resumed_from, saved.downloaded());
        assert_eq!(std::fs::read(done.path).unwrap(), vec![b'A'; SIZE]);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn redirected_resource_cannot_reuse_another_paths_etag() {
    failed_then_changed("latest").await;
}

#[tokio::test]
async fn first_validator_after_interruption_does_not_authenticate_old_bytes() {
    failed_then_changed("direct").await;
    failed_then_changed("dated").await;
}

#[tokio::test]
async fn legacy_checkpoint_can_only_infer_a_direct_destination() {
    for endpoint in ["stable", "latest"] {
        let (base, phase) = fixture().await;
        let dir = tempdir("resource-legacy");
        let mut req = request(format!("{base}/{endpoint}"), &dir);
        req.output = Output::File(dir.join("test.bin"));
        req.connections = 1;
        req.retry.max_retries = 0;
        let eng = engine();
        let run = || eng.download(req.clone(), Progress::new(), CancelToken::new());
        assert!(run().await.is_err());
        let checkpoint = dir.join("test.bin.ydm");
        let mut saved = SavedState::load(&checkpoint).unwrap().unwrap();
        assert!(saved.resource_id.take().is_some());
        saved.save(&checkpoint).unwrap();
        phase.store(2, Ordering::Release);
        if endpoint == "stable" {
            let done = run().await.unwrap();
            assert_eq!(done.resumed_from, saved.downloaded());
            assert_eq!(std::fs::read(done.path).unwrap(), vec![b'A'; SIZE]);
        } else {
            assert!(matches!(run().await, Err(Error::RemoteChanged)));
            assert!(dir.join("test.bin.part").is_file());
            assert_eq!(SavedState::load(&checkpoint).unwrap().unwrap(), saved);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[tokio::test]
async fn manager_preflight_checks_final_resource_against_sqlite() {
    let (base, phase) = fixture().await;
    let dir = tempdir("resource-db");
    let url = format!("{base}/latest");
    let config = ManagerConfig {
        retry: engine::RetryPolicy {
            max_retries: 0,
            ..Default::default()
        },
        max_auto_retries: 0,
        ..Default::default()
    };
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), config).unwrap();
    let mut task = NewTask::new(url.clone(), &dir);
    task.connections = 1;
    task.file_name = Some("test.bin".into());
    let id = m.add(task).unwrap();
    m.wait_idle().await.unwrap();
    let old = m.task(id).unwrap().unwrap();
    assert_eq!(old.status, TaskStatus::Failed);
    assert_eq!(old.downloaded, (SIZE / 2) as u64);
    phase.store(1, Ordering::Release);
    let check = m.preview_refresh(id, &url, None).await.unwrap();
    assert!(!check.usable, "{check:?}");
    assert_eq!(m.task(id).unwrap().unwrap(), old);
    phase.store(2, Ordering::Release);
    m.refresh_checked(id, &url, None).await.unwrap();
    m.wait_idle().await.unwrap();
    assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Completed);
    assert_eq!(
        std::fs::read(dir.join("test.bin")).unwrap(),
        vec![b'A'; SIZE]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn legacy_database_is_readable_before_and_after_migration() {
    let dir = tempdir("resource-migrate");
    let path = dir.join("legacy.db");
    drop(Db::open(&path).unwrap());
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "ALTER TABLE tasks DROP COLUMN resource_id;
             INSERT INTO tasks(id,url,dir,queue_id,position,status,connections,created_at,state_url,size)
             VALUES(1,'https://example.test/a','.',1,1,'paused',1,0,'https://example.test/a',100);
             INSERT INTO segments(task_id,start,pos,end) VALUES(1,0,50,100);"
        ).unwrap();
    }
    let id = engine::TaskId(1);
    let snapshot = Db::snapshot(&path).unwrap();
    let before = snapshot.segments(id).unwrap();
    assert_eq!(before[0].pos, 50);
    drop(snapshot);
    assert_eq!(Db::open(&path).unwrap().segments(id).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}
