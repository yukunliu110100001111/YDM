//! Phase 2 engine features: dynamic segmentation, slow connections, per-host
//! limits with 429 back-off, speed limits.

mod common;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use common::*;
use engine::{CancelToken, Engine, EngineConfig, Progress, RateLimiter, SlowPolicy};
use testserver::TestServer;

async fn server() -> TestServer {
    TestServer::spawn_local().await.unwrap()
}

async fn get_num(s: &TestServer, path: &str) -> u32 {
    reqwest::get(format!("{}{path}", s.url()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn idle_connections_split_remaining_work() {
    let s = server().await;
    let dir = tempdir("split");
    // One initial segment (min_segment = whole file), 4 connections, rate
    // limited per connection: the 3 idle connections must split the work.
    let size = 2 * 1024 * 1024;
    let mut req = request(
        format!(
            "{}/file?size={size}&seed=21&rate=512K&name=sp.bin&key=sp",
            s.url()
        ),
        &dir,
    );
    req.connections = 4;
    req.min_segment = size;
    req.min_split = 128 * 1024;
    let progress = Progress::new();
    let started = Instant::now();
    let done = engine()
        .download(req, progress.clone(), CancelToken::new())
        .await
        .unwrap();
    let secs = started.elapsed().as_secs_f64();
    assert_eq!(file_sha(&done.path), expected_sha(21, size));
    // Single connection would need ~4 s; splitting into 4 gives ~1 s.
    assert!(secs < 2.5, "took {secs:.2}s");
    assert!(progress.snapshot().segments.len() >= 4);
    assert!(get_num(&s, "/stats/concurrent?key=sp").await >= 3);
}

#[tokio::test]
async fn resume_with_fewer_segments_than_connections_still_splits() {
    let s = server().await;
    let dir = tempdir("split-resume");
    let size = 2 * 1024 * 1024;
    let url = format!("{}/file?size={size}&seed=22&rate=512K&name=sr.bin", s.url());
    let mut req = request(url, &dir);
    req.connections = 1;
    req.min_split = 128 * 1024;
    let cancel = CancelToken::new();
    let task = {
        let (req, cancel) = (req.clone(), cancel.clone());
        tokio::spawn(async move { engine().download(req, Progress::new(), cancel).await })
    };
    tokio::time::sleep(Duration::from_millis(400)).await;
    cancel.cancel();
    assert!(task.await.unwrap().is_err());
    // Resume with 4 connections: the single saved segment gets split.
    req.connections = 4;
    let started = Instant::now();
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert!(done.connections >= 3, "used {}", done.connections);
    assert!(started.elapsed().as_secs_f64() < 2.5);
    assert_eq!(file_sha(&done.path), expected_sha(22, size));
}

#[tokio::test]
async fn slow_connection_is_reconnected() {
    let s = server().await;
    let dir = tempdir("slow");
    let size = 4 * 1024 * 1024;
    // 2 connections; the first segment GET is crippled to 16 KiB/s while the
    // other runs at 1 MiB/s. Without reconnecting, the slow half (2 MiB)
    // would take minutes.
    let eng = Engine::new(EngineConfig {
        slow: SlowPolicy {
            ratio: 0.3,
            seconds: 2,
        },
        ..EngineConfig::default()
    })
    .unwrap();
    let mut req = request(
        format!(
            "{}/file?size={size}&seed=23&rate=1M&name=slow.bin&key=slow&slow_first=2&slow_rate=16K",
            s.url()
        ),
        &dir,
    );
    req.connections = 2;
    // Disable splitting so the test proves reconnecting, not stealing.
    req.min_split = u64::MAX / 2;
    let started = Instant::now();
    let done = eng
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    let secs = started.elapsed().as_secs_f64();
    assert_eq!(file_sha(&done.path), expected_sha(23, size));
    assert!(secs < 10.0, "took {secs:.1}s");
    // HEAD + 2 initial GETs + at least one reconnect.
    assert!(get_num(&s, "/stats?key=slow").await >= 4);
}

#[tokio::test]
async fn per_host_connection_limit_is_respected() {
    let s = server().await;
    let dir = tempdir("hostlimit");
    let eng = Engine::new(EngineConfig {
        max_connections_per_host: 2,
        ..EngineConfig::default()
    })
    .unwrap();
    let size = 1024 * 1024;
    let mut req = request(
        format!(
            "{}/file?size={size}&seed=24&rate=1M&name=h.bin&key=hl",
            s.url()
        ),
        &dir,
    );
    req.connections = 8;
    req.min_segment = 64 * 1024;
    let done = eng
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(24, size));
    assert!(get_num(&s, "/stats/concurrent?key=hl").await <= 2);
}

#[tokio::test]
async fn host_limit_is_shared_between_downloads() {
    let s = server().await;
    let dir = tempdir("hostshare");
    let eng = Engine::new(EngineConfig {
        max_connections_per_host: 3,
        ..EngineConfig::default()
    })
    .unwrap();
    let mut tasks = Vec::new();
    for i in 0..3 {
        let mut req = request(
            format!(
                "{}/file?size=512K&seed={}&rate=1M&name=m{i}.bin&key=share",
                s.url(),
                30 + i
            ),
            &dir,
        );
        req.connections = 4;
        req.min_segment = 64 * 1024;
        let eng = eng.clone();
        tasks.push(tokio::spawn(async move {
            eng.download(req, Progress::new(), CancelToken::new()).await
        }));
    }
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    assert!(get_num(&s, "/stats/concurrent?key=share").await <= 3);
}

#[tokio::test]
async fn too_many_requests_lowers_concurrency_and_succeeds() {
    let s = server().await;
    let dir = tempdir("429");
    let size = 1024 * 1024;
    // HEAD passes, then 3 segment requests get 429 with Retry-After: 1.
    let mut req = request(
        format!(
            "{}/file?size={size}&seed=25&name=t.bin&key=tm&fail_after=1&fail=3&fail_status=429&retry_after=1",
            s.url()
        ),
        &dir,
    );
    req.connections = 4;
    req.min_segment = 64 * 1024;
    let eng = engine();
    let started = Instant::now();
    let done = eng
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(25, size));
    // Retry-After was honoured.
    assert!(started.elapsed() >= Duration::from_millis(900));
    let host = s.addr.ip().to_string();
    assert!(eng.host_limits().slot(&host).limit() < 16);
}

#[tokio::test]
async fn global_speed_limit_applies_and_can_change_live() {
    let s = server().await;
    let dir = tempdir("rate");
    let eng = Engine::new(EngineConfig {
        global_rate_limit: 512 * 1024,
        ..EngineConfig::default()
    })
    .unwrap();
    let size = 1024 * 1024;
    let mut req = request(
        format!("{}/file?size={size}&seed=26&name=g.bin", s.url()),
        &dir,
    );
    req.connections = 4;
    let started = Instant::now();
    let done = eng
        .download(req.clone(), Progress::new(), CancelToken::new())
        .await
        .unwrap();
    let limited = started.elapsed().as_secs_f64();
    assert_eq!(file_sha(&done.path), expected_sha(26, size));
    // 1 MiB at 512 KiB/s ≈ 2 s (minus the 128 KiB burst).
    assert!(limited > 1.5, "too fast: {limited:.2}s");

    // Raise the limit while a second download runs.
    let progress = Progress::new();
    let task = {
        let (eng, mut req, progress) = (eng.clone(), req.clone(), progress.clone());
        req.output = engine::Output::File(dir.join("g2.bin"));
        tokio::spawn(async move { eng.download(req, progress, CancelToken::new()).await })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    eng.global_limit().set_rate(0);
    let started = Instant::now();
    task.await.unwrap().unwrap();
    assert!(
        started.elapsed().as_secs_f64() < 1.0,
        "unlimiting did not take effect"
    );
    assert_eq!(file_sha(&dir.join("g2.bin")), expected_sha(26, size));
}

#[tokio::test]
async fn per_task_speed_limit() {
    let s = server().await;
    let dir = tempdir("taskrate");
    let size = 512 * 1024;
    let mut req = request(
        format!("{}/file?size={size}&seed=27&name=t.bin", s.url()),
        &dir,
    );
    req.connections = 4;
    req.rate_limit = Some(RateLimiter::new(256 * 1024));
    let started = Instant::now();
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    let secs = started.elapsed().as_secs_f64();
    assert_eq!(file_sha(&done.path), expected_sha(27, size));
    assert!(secs > 1.2, "too fast: {secs:.2}s");
}

#[test]
fn limiter_is_shareable() {
    fn check<T: Send + Sync>() {}
    check::<Arc<RateLimiter>>();
}
