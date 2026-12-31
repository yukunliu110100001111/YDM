//! Real sidecar resume and restart must be bound to the file that was paused.
mod common;

use std::{fs, path::Path, time::Duration};

use common::{engine, expected_sha, file_sha, request, tempdir};
use engine::{CancelToken, DownloadRequest, Error, Output, Progress, state::SavedState};
use testserver::TestServer;

const SIZE: usize = 512 << 10;

async fn pause(s: &TestServer, dir: &Path) -> DownloadRequest {
    let mut req = request(
        format!("{}/file?size={SIZE}&rate=512K&seed=218", s.url()),
        dir,
    );
    req.output = Output::File(dir.join("payload.bin"));
    req.connections = 1;
    let token = CancelToken::new();
    let progress = Progress::new();
    let worker = tokio::spawn({
        let (req, token, progress) = (req.clone(), token.clone(), progress.clone());
        async move { engine().download(req, progress, token).await }
    });
    tokio::time::timeout(Duration::from_secs(8), async {
        while progress.snapshot().downloaded == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    token.cancel();
    assert!(matches!(worker.await.unwrap(), Err(Error::Cancelled)));
    let state = SavedState::load(&dir.join("payload.bin.ydm"))
        .unwrap()
        .unwrap();
    assert!(state.downloaded() > 0 && state.downloaded() < SIZE as u64);
    req
}

async fn must_preserve(req: &DownloadRequest, dir: &Path) {
    let part = dir.join("payload.bin.part");
    let data = fs::read(&part).unwrap();
    let sidecar = dir.join("payload.bin.ydm");
    let json = fs::read(&sidecar).unwrap();
    for restart in [false, true] {
        let mut req = req.clone();
        req.restart = restart;
        let result = engine()
            .download(req, Progress::new(), CancelToken::new())
            .await;
        assert!(
            result.is_err(),
            "unexpected success, restart={restart}: {result:?}"
        );
        assert_eq!(fs::read(&part).unwrap(), data);
        assert_eq!(fs::read(&sidecar).unwrap(), json);
        assert!(!dir.join("payload.bin").exists());
    }
}

#[tokio::test]
async fn same_name_size_and_mtime_do_not_authorize_resume_or_restart() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("identity-replaced");
    let req = pause(&s, &dir).await;
    let part = dir.join("payload.bin.part");
    let original = dir.join("original");
    let modified = part.metadata().unwrap().modified().unwrap();
    fs::rename(&part, &original).unwrap();
    fs::write(&part, vec![7; SIZE]).unwrap();
    fs::File::options()
        .write(true)
        .open(&part)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    must_preserve(&req, &dir).await;
    fs::remove_file(&part).unwrap();
    fs::rename(original, &part).unwrap();
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert!(done.resumed_from > 0);
    assert_eq!(file_sha(&done.path), expected_sha(218, SIZE as u64));
}

#[tokio::test]
async fn hard_link_does_not_authorize_resume_or_restart() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("identity-hard-link");
    let req = pause(&s, &dir).await;
    let part = dir.join("payload.bin.part");
    let other = dir.join("other");
    fs::hard_link(&part, &other).unwrap();
    let before = file_sha(&other);
    must_preserve(&req, &dir).await;
    assert_eq!(file_sha(&other), before);
}

#[tokio::test]
async fn linked_sidecars_cannot_grant_access_to_a_partial() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("identity-linked-state");
    let req = pause(&s, &dir).await;
    let state = dir.join("payload.bin.ydm");
    let alias = dir.join("linked-state");
    fs::hard_link(&state, &alias).unwrap();
    must_preserve(&req, &dir).await;
    #[cfg(unix)]
    {
        fs::remove_file(&state).unwrap();
        std::os::unix::fs::symlink(&alias, &state).unwrap();
        must_preserve(&req, &dir).await;
    }
}

#[tokio::test]
async fn legacy_sidecar_without_file_identity() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("identity-legacy");
    let req = pause(&s, &dir).await;
    let path = dir.join("payload.bin.ydm");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("file_stamp");
    fs::write(path, serde_json::to_vec(&json).unwrap()).unwrap();
    #[cfg(windows)]
    must_preserve(&req, &dir).await;
    #[cfg(unix)]
    {
        let done = engine()
            .download(req, Progress::new(), CancelToken::new())
            .await
            .unwrap();
        assert!(done.resumed_from > 0);
        assert_eq!(file_sha(&done.path), expected_sha(218, SIZE as u64));
    }
}

#[tokio::test]
async fn saving_state_does_not_truncate_an_unrelated_hard_link() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("identity-sidecar");
    let other = dir.join("other");
    fs::write(&other, b"private file").unwrap();
    fs::hard_link(&other, dir.join("payload.bin.ydm.tmp")).unwrap();
    fs::hard_link(&other, dir.join("payload.bin.ydm.tmp0")).unwrap();
    pause(&s, &dir).await;
    assert_eq!(fs::read(other).unwrap(), b"private file");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_returns_only_after_all_writers_release_the_part() {
    let s = TestServer::spawn_local().await.unwrap();
    for _ in 0..4 {
        let dir = tempdir("identity-drain");
        let mut req = request(
            format!("{}/file?size=16M&rate=1M&name=parallel.bin", s.url()),
            &dir,
        );
        req.connections = 8;
        let cancel = CancelToken::new();
        let progress = Progress::new();
        let worker = tokio::spawn({
            let (cancel, progress) = (cancel.clone(), progress.clone());
            async move { engine().download(req, progress, cancel).await }
        });
        tokio::time::timeout(Duration::from_secs(8), async {
            while progress.snapshot().active_connections < 8 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        // All writers have a partial buffer to flush on cancellation.
        tokio::time::sleep(Duration::from_millis(110)).await;
        cancel.cancel();
        assert!(matches!(worker.await.unwrap(), Err(Error::Cancelled)));
        let file = fs::File::options()
            .read(true)
            .write(true)
            .open(dir.join("parallel.bin.part"))
            .unwrap();
        file.try_lock()
            .expect("a detached writer still owns the file");
        let saved = SavedState::load(&dir.join("parallel.bin.ydm"))
            .unwrap()
            .unwrap();
        assert!(
            saved.segments.iter().all(|s| s.pos > s.start),
            "lost a buffered write: {:?}",
            saved.segments
        );
        drop(file);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[tokio::test]
async fn unrelated_sidecar_replacement_is_not_overwritten_or_removed() {
    use engine::{FileStore, StateStore};
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("swapped-checkpoint");
    pause(&s, &dir).await;
    let store = FileStore::default();
    let target = dir.join("payload.bin");
    let path = dir.join("payload.bin.ydm");
    let state = store.load(&target).unwrap().unwrap();
    std::fs::rename(&path, dir.join("prior")).unwrap();
    std::fs::write(&path, b"unrelated").unwrap();
    assert!(store.save(&target, &state).is_err());
    store.clear(&target).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"unrelated");
    let stream = dir.join("stream");
    assert!(store.load(&stream).unwrap().is_none());
    let another = dir.join("stream.ydm");
    std::fs::write(&another, b"unrelated").unwrap();
    assert!(store.save(&stream, &state).is_err());
    store.clear(&stream).unwrap();
    assert_eq!(std::fs::read(&another).unwrap(), b"unrelated");
}
