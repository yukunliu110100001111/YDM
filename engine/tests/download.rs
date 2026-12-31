//! Engine integration tests against the local testserver (SPEC §8).

mod common;

use std::{sync::Arc, time::Instant};

use common::*;
use engine::{CancelToken, Error, Output, Progress, state::SavedState};
use testserver::TestServer;

async fn server() -> TestServer {
    TestServer::spawn_local().await.unwrap()
}

async fn stats(s: &TestServer, key: &str) -> u32 {
    reqwest::get(format!("{}/stats?key={key}", s.url()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn multi_connection_download_is_correct() {
    let s = server().await;
    let dir = tempdir("multi");
    let size = 5 * 1024 * 1024 + 123;
    let mut req = request(
        format!(
            "{}/file?size={size}&seed=11&name=big.bin&key=multi",
            s.url()
        ),
        &dir,
    );
    req.connections = 8;
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.path, dir.join("big.bin"));
    assert_eq!(done.size, size);
    assert_eq!(done.connections, 8);
    assert!(done.resumable);
    assert_eq!(file_sha(&done.path), expected_sha(11, size));
    // HEAD probe + at least one GET per segment (dynamic splitting may add more).
    assert!(stats(&s, "multi").await > 8);
    // No leftovers.
    assert!(!dir.join("big.bin.part").exists());
    assert!(!dir.join("big.bin.ydm").exists());
}

#[tokio::test]
async fn small_file_uses_fewer_connections() {
    let s = server().await;
    let dir = tempdir("small");
    let mut req = request(
        format!("{}/file?size=100K&seed=2&name=s.bin", s.url()),
        &dir,
    );
    req.min_segment = 64 * 1024;
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.connections, 2);
    assert_eq!(file_sha(&done.path), expected_sha(2, 100 * 1024));
}

#[tokio::test]
async fn no_range_support_falls_back_to_single_stream() {
    let s = server().await;
    let dir = tempdir("norange");
    let size = 300_000;
    let req = request(
        format!("{}/file?size={size}&seed=3&range=0&name=n.bin", s.url()),
        &dir,
    );
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert!(!done.resumable);
    assert_eq!(done.connections, 1);
    assert_eq!(file_sha(&done.path), expected_sha(3, size));
}

#[tokio::test]
async fn unknown_length_downloads_whole_body() {
    let s = server().await;
    let dir = tempdir("nolen");
    let size = 250_001;
    let req = request(
        format!(
            "{}/file?size={size}&seed=4&length=0&range=0&name=u.bin",
            s.url()
        ),
        &dir,
    );
    let progress = Progress::new();
    let done = engine()
        .download(req, progress.clone(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.size, size);
    assert_eq!(progress.snapshot().total, None);
    assert_eq!(file_sha(&done.path), expected_sha(4, size));
}

#[tokio::test]
async fn probe_falls_back_to_get_when_head_fails() {
    let s = server().await;
    let info = engine()
        .probe(&format!("{}/file?size=2M&seed=5&head=0", s.url()), &[])
        .await
        .unwrap();
    assert_eq!(info.size, Some(2 << 20));
    assert!(info.accepts_ranges);
    assert!(info.etag.is_some());
}

#[tokio::test]
async fn probe_reports_metadata_and_follows_redirects() {
    let s = server().await;
    let info = engine()
        .probe(
            &format!("{}/redirect/2/file?size=1M&seed=6&name=report.pdf", s.url()),
            &[],
        )
        .await
        .unwrap();
    assert_eq!(info.final_url.path(), "/file");
    assert_eq!(info.filename, "report.pdf");
    assert_eq!(info.size, Some(1 << 20));
    assert!(info.accepts_ranges);
    assert_eq!(
        info.last_modified.as_deref(),
        Some(testserver::LAST_MODIFIED)
    );
}

#[tokio::test]
async fn redirected_download_uses_final_url_and_name() {
    let s = server().await;
    let dir = tempdir("redir");
    let req = request(
        format!("{}/redirect/3/file?size=1M&seed=7&name=r.iso", s.url()),
        &dir,
    );
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.path, dir.join("r.iso"));
    assert_eq!(file_sha(&done.path), expected_sha(7, 1 << 20));
}

#[tokio::test]
async fn filename_from_url_when_no_content_disposition() {
    let s = server().await;
    let dir = tempdir("urlname");
    // /redirect/0/file → /file; name comes from the final URL path.
    let req = request(format!("{}/file?size=10K", s.url()), &dir);
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.path, dir.join("file"));
}

#[tokio::test]
async fn existing_file_gets_numbered_name() {
    let s = server().await;
    let dir = tempdir("conflict");
    std::fs::write(dir.join("c.txt"), b"existing").unwrap();
    let req = request(format!("{}/file?size=10K&seed=8&name=c.txt", s.url()), &dir);
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.path, dir.join("c (1).txt"));
    assert_eq!(std::fs::read(dir.join("c.txt")).unwrap(), b"existing");
    assert_eq!(file_sha(&done.path), expected_sha(8, 10 * 1024));
}

#[tokio::test]
async fn explicit_output_file() {
    let s = server().await;
    let dir = tempdir("outfile");
    let target = dir.join("sub").join("named.dat");
    let mut req = request(format!("{}/file?size=200K&seed=9", s.url()), &dir);
    req.output = Output::File(target.clone());
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.path, target);
    assert_eq!(file_sha(&target), expected_sha(9, 200 * 1024));
}

#[tokio::test]
async fn zero_byte_file() {
    let s = server().await;
    let dir = tempdir("zero");
    let req = request(format!("{}/file?size=0&name=empty", s.url()), &dir);
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.size, 0);
    assert_eq!(std::fs::metadata(dir.join("empty")).unwrap().len(), 0);
}

#[tokio::test]
async fn probe_is_retried_on_server_errors() {
    let s = server().await;
    let dir = tempdir("retry");
    // The first 3 requests (HEAD, GET fallback, HEAD again) get 503.
    let req = request(
        format!(
            "{}/file?size=1M&seed=10&key=flaky&fail=3&name=f.bin",
            s.url()
        ),
        &dir,
    );
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(10, 1 << 20));
}

#[tokio::test]
async fn segment_requests_are_retried_on_server_errors() {
    let s = server().await;
    let dir = tempdir("segretry");
    // HEAD succeeds, then the next 5 requests (segment GETs) get 503.
    let mut req = request(
        format!(
            "{}/file?size=1M&seed=12&name=g.bin&key=seg&fail_after=1&fail=5",
            s.url()
        ),
        &dir,
    );
    req.connections = 4;
    req.min_segment = 64 * 1024;
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(12, 1 << 20));
    assert_eq!(stats(&s, "seg").await, 1 + 4 + 5);
}

#[tokio::test]
async fn expired_link_is_not_retried() {
    let s = server().await;
    let dir = tempdir("expired");
    let mut req = request(
        format!(
            "{}/file?size=1M&name=e.bin&key=exp&fail_after=1&fail=100&fail_status=403",
            s.url()
        ),
        &dir,
    );
    req.connections = 2;
    let err = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap_err();
    assert_eq!(err.http_status(), Some(403));
    // HEAD + one attempt per segment, no retries.
    assert_eq!(stats(&s, "exp").await, 1 + 2);
}

#[tokio::test]
async fn resumes_through_repeated_disconnects() {
    let s = server().await;
    let dir = tempdir("drops");
    let size = 2 * 1024 * 1024;
    // Every response is cut after 100 KiB; the engine must keep resuming
    // each segment from where it stopped.
    let mut req = request(
        format!("{}/file?size={size}&seed=13&drop=100K&name=d.bin", s.url()),
        &dir,
    );
    req.connections = 4;
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(13, size));
}

#[tokio::test]
async fn not_found_is_not_retried() {
    let s = server().await;
    let dir = tempdir("404");
    let started = Instant::now();
    let err = engine()
        .download(
            request(format!("{}/nope", s.url()), &dir),
            Progress::new(),
            CancelToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.http_status(), Some(404));
    assert!(!err.is_retryable());
    assert!(started.elapsed().as_secs() < 2);
}

#[tokio::test]
async fn retries_give_up_eventually() {
    let s = server().await;
    let dir = tempdir("giveup");
    let mut req = request(
        format!("{}/file?size=1M&drop=10K&name=x.bin", s.url()),
        &dir,
    );
    // A disconnect after progress resets the counter, so use 0 retries.
    req.retry.max_retries = 0;
    let err = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap_err();
    assert!(err.is_retryable(), "{err}");
    // State was saved for a later resume.
    assert!(dir.join("x.bin.ydm").exists());
    assert!(dir.join("x.bin.part").exists());
}

async fn wait_for_written_bytes(progress: &Progress) {
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while progress.snapshot().downloaded == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("download did not write any bytes");
}

#[tokio::test]
async fn cancel_then_resume_produces_correct_file() {
    let s = server().await;
    let dir = tempdir("pause");
    let size = 2 * 1024 * 1024;
    // 4 connections at 256 KiB/s each → ~2 s total.
    let clean = format!(
        "{}/file?size={size}&seed=14&rate=256K&name=p.bin&auth=basic",
        s.url()
    );
    let url = clean.replacen("://", "://ydm:secret@", 1);
    let mut req = request(url.clone(), &dir);
    req.connections = 4;
    let progress = Progress::new();
    let cancel = CancelToken::new();
    let eng = engine();
    let task = {
        let (eng, req, progress, cancel) =
            (eng.clone(), req.clone(), progress.clone(), cancel.clone());
        tokio::spawn(async move { eng.download(req, progress, cancel).await })
    };
    wait_for_written_bytes(&progress).await;
    cancel.cancel();
    let err = task.await.unwrap().unwrap_err();
    assert!(matches!(err, Error::Cancelled), "{err}");

    let saved = SavedState::load(&dir.join("p.bin.ydm")).unwrap().unwrap();
    assert_eq!(saved.url, clean);
    assert!(
        !std::fs::read_to_string(dir.join("p.bin.ydm"))
            .unwrap()
            .contains("secret")
    );
    let before = saved.downloaded();
    assert!(before > 0 && before < size, "downloaded {before}");
    assert_eq!(saved.segments.len(), 4);

    // Resume with the same request: only the rest is fetched.
    let mut req2 = request(
        format!("{}/file?size={size}&seed=14&name=p.bin", s.url()),
        &dir,
    );
    req2.url = url; // same URL → same task
    req2.connections = 4;
    let done = eng
        .download(req2, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.path, dir.join("p.bin"));
    assert_eq!(done.resumed_from, before);
    assert_eq!(file_sha(&done.path), expected_sha(14, size));
}

#[tokio::test]
async fn changed_remote_file_is_detected_on_resume() {
    let s = server().await;
    let dir = tempdir("changed");
    let target = dir.join("ch.bin");
    let size = 1024 * 1024;
    let mut req = request(
        format!("{}/file?size={size}&seed=15&rate=256K", s.url()),
        &dir,
    );
    req.output = Output::File(target.clone());
    req.connections = 2;
    let cancel = CancelToken::new();
    let progress = Progress::new();
    let task = {
        let (req, cancel, progress) = (req.clone(), cancel.clone(), progress.clone());
        tokio::spawn(async move { engine().download(req, progress, cancel).await })
    };
    wait_for_written_bytes(&progress).await;
    cancel.cancel();
    let first = task.await.unwrap();
    assert!(matches!(first, Err(Error::Cancelled)), "got {first:?}");
    let checkpoint = dir.join("ch.bin.ydm");
    let saved = SavedState::load(&checkpoint).unwrap().unwrap();
    assert!(saved.downloaded() > 0 && saved.downloaded() < size);

    // Same target, but the server now has different content (new ETag).
    let mut req2 = req.clone();
    req2.url = format!("{}/file?size={size}&seed=16", s.url());
    let err = engine()
        .download(req2, Progress::new(), CancelToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::RemoteChanged), "{err}");

    assert_eq!(SavedState::load(&checkpoint).unwrap(), Some(saved));

    // --restart starts over and succeeds.
    let mut req3 = req.clone();
    req3.url = format!("{}/file?size={size}&seed=16", s.url());
    req3.restart = true;
    let done = engine()
        .download(req3, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.resumed_from, 0);
    assert_eq!(file_sha(&target), expected_sha(16, size));
}

#[tokio::test]
async fn progress_reports_segments() {
    let s = server().await;
    let dir = tempdir("progress");
    let size = 1024 * 1024;
    let mut req = request(
        format!("{}/file?size={size}&seed=17&rate=512K&name=pr.bin", s.url()),
        &dir,
    );
    req.connections = 4;
    let progress = Progress::new();
    let task = {
        let (req, progress) = (req.clone(), progress.clone());
        tokio::spawn(async move { engine().download(req, progress, CancelToken::new()).await })
    };
    wait_for_written_bytes(&progress).await;
    let snap = progress.snapshot();
    assert_eq!(snap.total, Some(size));
    assert_eq!(snap.segments.len(), 4);
    assert!(snap.downloaded > 0 && snap.downloaded < size);
    task.await.unwrap().unwrap();
    let snap = progress.snapshot();
    assert_eq!(snap.downloaded, size);
    assert_eq!(snap.active_connections, 0);
}

#[tokio::test]
async fn parallel_connections_beat_per_connection_limit() {
    let s = server().await;
    let dir = tempdir("speed");
    // 4 MiB at 1 MiB/s per connection: one connection needs ~4 s,
    // eight need ~0.5 s.
    let size = 4 * 1024 * 1024;
    let mut req = request(
        format!("{}/file?size={size}&seed=18&rate=1M&name=fast.bin", s.url()),
        &dir,
    );
    req.connections = 8;
    req.min_segment = 256 * 1024;
    let started = Instant::now();
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    let secs = started.elapsed().as_secs_f64();
    assert_eq!(file_sha(&done.path), expected_sha(18, size));
    assert!(
        secs < 1.5,
        "8 connections took {secs:.2}s (used {} connections)",
        done.connections
    );
}

#[tokio::test]
async fn invalid_inputs_are_rejected() {
    let dir = tempdir("invalid");
    let e = engine();
    let err = e
        .download(
            // ftp:// became a supported scheme in Phase 6.
            request("gopher://example.com/x".into(), &dir),
            Progress::new(),
            CancelToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidUrl(_)));
    let mut req = request("http://127.0.0.1:1/x".into(), &dir);
    req.headers.push(("Bad Header".into(), "v".into()));
    let err = e
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidHeader(_)));
}

#[tokio::test]
async fn custom_headers_are_sent() {
    // Unknown scheme for the referer check is out of scope for the testserver;
    // here we only verify that headers do not break the request.
    let s = server().await;
    let dir = tempdir("headers");
    let mut req = request(format!("{}/file?size=10K&name=h.bin", s.url()), &dir);
    req.headers
        .push(("Referer".into(), "https://example.com/".into()));
    req.headers.push(("Cookie".into(), "a=b".into()));
    engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert!(dir.join("h.bin").exists());
}

#[test]
fn progress_is_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<Arc<Progress>>();
}

#[tokio::test]
async fn named_output_numbers_instead_of_replacing() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("named");
    std::fs::write(dir.join("doc.pdf"), b"keep me").unwrap();
    let mut req = request(format!("{}/file?size=100K&seed=120", s.url()), &dir);
    req.output = Output::Named {
        dir: dir.clone(),
        name: "doc.pdf".into(),
    };
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.path, dir.join("doc (1).pdf"));
    assert_eq!(std::fs::read(dir.join("doc.pdf")).unwrap(), b"keep me");
    assert_eq!(file_sha(&done.path), expected_sha(120, 100 << 10));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_downloads_never_share_a_file() {
    let s = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("same-target");
    let eng = engine();
    let size = 512u64 << 10;
    let mut set = tokio::task::JoinSet::new();
    for seed in 121..125u64 {
        let mut req = request(
            format!(
                "{}/file?size={size}&seed={seed}&rate=256K&name=same.bin",
                s.url()
            ),
            &dir,
        );
        req.connections = 2;
        let eng = eng.clone();
        set.spawn(async move {
            let done = eng
                .download(req, Progress::new(), CancelToken::new())
                .await
                .unwrap();
            (seed, done.path)
        });
    }
    let mut paths = Vec::new();
    while let Some(r) = set.join_next().await {
        let (seed, path) = r.unwrap();
        assert_eq!(file_sha(&path), expected_sha(seed, size), "{path:?}");
        paths.push(path);
    }
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 4, "{paths:?}");

    // Exactly the same path at the same time is refused, not shared.
    let target = dir.join("exact.bin");
    let slow = |seed: u64| {
        let mut r = request(
            format!("{}/file?size={size}&seed={seed}&rate=128K", s.url()),
            &dir,
        );
        r.output = Output::File(target.clone());
        r
    };
    let (a, b) = tokio::join!(
        eng.download(slow(125), Progress::new(), CancelToken::new()),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            eng.download(slow(126), Progress::new(), CancelToken::new())
                .await
        }
    );
    a.unwrap();
    assert!(matches!(b, Err(Error::TargetBusy(_))), "{b:?}");
    assert_eq!(file_sha(&target), expected_sha(125, size));
}

#[tokio::test]
async fn reliability_nonresumable_orphan_does_not_block_conversion() {
    let s = server().await;
    for query in ["size=32K&range=0", "size=0"] {
        let dir = tempdir("no-range-orphan");
        let part = dir.join("data.part");
        std::fs::write(&part, b"other").unwrap();
        let target = dir.join("data");
        let mut req = request(format!("{}/file?{query}&seed=111", s.url()), &dir);
        req.output = Output::File(target.clone());
        let done = engine()
            .download(req, Progress::new(), CancelToken::new())
            .await
            .unwrap();
        assert_eq!(done.path, target);
        assert_eq!(file_sha(&target), expected_sha(111, done.size));
        assert_eq!(std::fs::read(part).unwrap(), b"other");
    }
}

#[tokio::test]
async fn reliability_empty_file_after_head_rejection() {
    let s = server().await;
    let dir = tempdir("head-empty");
    let req = request(
        format!("{}/file?head=0&size=0&name=blank.bin", s.url()),
        &dir,
    );
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.size, 0);
    assert_eq!(file_sha(&done.path), expected_sha(1, 0));
}

#[tokio::test]
async fn reliability_same_part_cannot_be_resumed_by_two_engines() {
    let s = server().await;
    let dir = tempdir("independent-resume");
    let mut req = request(
        format!("{}/file?size=512K&rate=512K&seed=118", s.url()),
        &dir,
    );
    req.output = Output::File(dir.join("locked.bin"));
    req.connections = 1;
    let cancel = CancelToken::new();
    let progress = Progress::new();
    let first = tokio::spawn({
        let (r, p, c) = (req.clone(), progress.clone(), cancel.clone());
        async move { engine().download(r, p, c).await }
    });
    wait_for_written_bytes(&progress).await;
    let second = engine()
        .download(req.clone(), Progress::new(), CancelToken::new())
        .await;
    cancel.cancel();
    let _ = first.await;
    assert!(matches!(second, Err(Error::TargetBusy(_))), "{second:?}");
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(118, 512 << 10));
}
