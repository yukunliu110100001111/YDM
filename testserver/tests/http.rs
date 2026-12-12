//! Integration tests for the test server, using a real HTTP client.

use std::time::Instant;

use reqwest::{StatusCode, header};
use sha2::{Digest, Sha256};
use testserver::{LAST_MODIFIED, TestServer, content};

fn sha256_of_expected(seed: u64, size: u64) -> Vec<u8> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut off = 0u64;
    while off < size {
        let n = (size - off).min(buf.len() as u64) as usize;
        content::fill(seed, off, &mut buf[..n]);
        h.update(&buf[..n]);
        off += n as u64;
    }
    h.finalize().to_vec()
}

fn sha256(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

async fn server() -> TestServer {
    TestServer::spawn_local().await.expect("spawn testserver")
}

#[tokio::test]
async fn full_download_matches_sha256() {
    let s = server().await;
    let size = 3 * 1024 * 1024 + 17;
    let resp = reqwest::get(format!("{}/file?size={size}&seed=42", s.url()))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.content_length(), Some(size));
    let body = resp.bytes().await.unwrap();
    assert_eq!(body.len() as u64, size);
    assert_eq!(sha256(&body), sha256_of_expected(42, size));
}

#[tokio::test]
async fn range_returns_correct_bytes() {
    let s = server().await;
    let client = reqwest::Client::new();
    let resp = client
        .get(format!("{}/file?size=1M&seed=5", s.url()))
        .header(header::RANGE, "bytes=1000-1999")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        resp.headers()[header::CONTENT_RANGE],
        format!("bytes 1000-1999/{}", 1 << 20)
    );
    let body = resp.bytes().await.unwrap();
    assert_eq!(body.as_ref(), content::bytes(5, 1000, 1000).as_slice());
}

#[tokio::test]
async fn ranges_reassemble_to_whole_file() {
    let s = server().await;
    let client = reqwest::Client::new();
    let size: u64 = 1_000_003;
    let parts = 7u64;
    let step = size.div_ceil(parts);
    let mut whole = Vec::with_capacity(size as usize);
    for i in 0..parts {
        let start = i * step;
        let end = ((i + 1) * step).min(size) - 1;
        let body = client
            .get(format!("{}/file?size={size}&seed=9", s.url()))
            .header(header::RANGE, format!("bytes={start}-{end}"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        whole.extend_from_slice(&body);
    }
    assert_eq!(sha256(&whole), sha256_of_expected(9, size));
}

#[tokio::test]
async fn unsatisfiable_range_is_416() {
    let s = server().await;
    let resp = reqwest::Client::new()
        .get(format!("{}/file?size=100", s.url()))
        .header(header::RANGE, "bytes=100-")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(resp.headers()[header::CONTENT_RANGE], "bytes */100");
}

#[tokio::test]
async fn no_range_support_returns_200_full_body() {
    let s = server().await;
    let resp = reqwest::Client::new()
        .get(format!("{}/file?size=64K&seed=3&range=0", s.url()))
        .header(header::RANGE, "bytes=0-99")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::ACCEPT_RANGES], "none");
    assert!(resp.headers().get(header::CONTENT_RANGE).is_none());
    let body = resp.bytes().await.unwrap();
    assert_eq!(body.len(), 64 * 1024);
    assert_eq!(sha256(&body), sha256_of_expected(3, 64 * 1024));
}

#[tokio::test]
async fn head_reports_metadata_without_body() {
    let s = server().await;
    let resp = reqwest::Client::new()
        .head(format!("{}/file?size=10M&seed=2&name=movie.mp4", s.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let h = resp.headers();
    assert_eq!(h[header::CONTENT_LENGTH], (10u64 << 20).to_string());
    assert_eq!(h[header::ACCEPT_RANGES], "bytes");
    assert_eq!(h[header::ETAG], format!("\"2-{:x}\"", 10u64 << 20));
    assert_eq!(h[header::LAST_MODIFIED], LAST_MODIFIED);
    assert_eq!(
        h[header::CONTENT_DISPOSITION],
        "attachment; filename=\"movie.mp4\""
    );
    assert!(resp.bytes().await.unwrap().is_empty());
}

#[tokio::test]
async fn etag_and_lastmod_can_be_disabled() {
    let s = server().await;
    let resp = reqwest::Client::new()
        .head(format!("{}/file?size=1K&etag=0&lastmod=0", s.url()))
        .send()
        .await
        .unwrap();
    assert!(resp.headers().get(header::ETAG).is_none());
    assert!(resp.headers().get(header::LAST_MODIFIED).is_none());
}

#[tokio::test]
async fn missing_content_length_still_delivers_whole_file() {
    let s = server().await;
    let size = 200_000u64;
    let resp = reqwest::get(format!("{}/file?size={size}&seed=8&length=0", s.url()))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().get(header::CONTENT_LENGTH).is_none());
    assert_eq!(resp.content_length(), None);
    let body = resp.bytes().await.unwrap();
    assert_eq!(sha256(&body), sha256_of_expected(8, size));
}

#[tokio::test]
async fn redirect_chain_reaches_file() {
    let s = server().await;
    // Inspect a single hop without following.
    let no_follow = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let hop = no_follow
        .get(format!("{}/redirect/3/file?size=1K&seed=4", s.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(hop.status(), StatusCode::FOUND);
    assert_eq!(
        hop.headers()[header::LOCATION],
        "/redirect/2/file?size=1K&seed=4"
    );

    // Following the whole chain ends at /file with the right content.
    let resp = reqwest::get(format!("{}/redirect/3/file?size=1K&seed=4", s.url()))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.url().path(), "/file");
    let body = resp.bytes().await.unwrap();
    assert_eq!(body.as_ref(), content::bytes(4, 0, 1024).as_slice());
}

#[tokio::test]
async fn per_connection_rate_limit_is_enforced() {
    let s = server().await;
    // 256 KiB at 512 KiB/s should take about 0.5 s.
    let started = Instant::now();
    let body = reqwest::get(format!("{}/file?size=256K&rate=512K", s.url()))
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let secs = started.elapsed().as_secs_f64();
    assert_eq!(body.len(), 256 * 1024);
    assert!(secs >= 0.45, "too fast: {secs:.3}s");
    assert!(secs < 2.0, "too slow: {secs:.3}s");
}

#[tokio::test]
async fn rate_limit_is_per_connection() {
    let s = server().await;
    // Four parallel connections, each 128 KiB at 512 KiB/s (~0.25 s each).
    // If the limit were global this would take ~1 s.
    let url = format!("{}/file?size=512K&rate=512K", s.url());
    let client = reqwest::Client::new();
    let started = Instant::now();
    let mut tasks = Vec::new();
    for i in 0..4u64 {
        let (client, url) = (client.clone(), url.clone());
        tasks.push(tokio::spawn(async move {
            let start = i * 128 * 1024;
            let end = start + 128 * 1024 - 1;
            client
                .get(url)
                .header(header::RANGE, format!("bytes={start}-{end}"))
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .len()
        }));
    }
    let mut total = 0;
    for t in tasks {
        total += t.await.unwrap();
    }
    let secs = started.elapsed().as_secs_f64();
    assert_eq!(total, 512 * 1024);
    assert!(secs >= 0.2, "too fast: {secs:.3}s");
    assert!(secs < 0.8, "looks globally limited: {secs:.3}s");
}

#[tokio::test]
async fn bad_parameters_are_rejected() {
    let s = server().await;
    let resp = reqwest::get(format!("{}/file?size=lots", s.url()))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn if_range_matching_etag_serves_partial() {
    let s = server().await;
    let resp = reqwest::Client::new()
        .get(format!("{}/file?size=1K&seed=6", s.url()))
        .header(header::RANGE, "bytes=10-19")
        .header(header::IF_RANGE, format!("\"6-{:x}\"", 1024))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
}

#[tokio::test]
async fn if_range_stale_validator_serves_full_body() {
    let s = server().await;
    // Validator from seed 6, but the file is now seed 7 (content changed).
    let resp = reqwest::Client::new()
        .get(format!("{}/file?size=1K&seed=7", s.url()))
        .header(header::RANGE, "bytes=10-19")
        .header(header::IF_RANGE, format!("\"6-{:x}\"", 1024))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.bytes().await.unwrap().len(), 1024);
}

#[tokio::test]
async fn drop_aborts_body_after_n_bytes() {
    let s = server().await;
    let resp = reqwest::get(format!("{}/file?size=100K&drop=10K", s.url()))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.bytes().await.is_err(), "body should be cut off");
}

#[tokio::test]
async fn fail_returns_errors_then_succeeds_and_stats_count() {
    let s = server().await;
    let url = format!("{}/file?size=1K&key=k1&fail=2", s.url());
    assert_eq!(
        reqwest::get(&url).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        reqwest::get(&url).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(reqwest::get(&url).await.unwrap().status(), StatusCode::OK);
    let n = reqwest::get(format!("{}/stats?key=k1", s.url()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(n, "3");
}

#[tokio::test]
async fn fail_after_lets_first_requests_through() {
    let s = server().await;
    let url = format!("{}/file?size=1K&key=k2&fail=1&fail_after=1", s.url());
    assert_eq!(reqwest::get(&url).await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        reqwest::get(&url).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(reqwest::get(&url).await.unwrap().status(), StatusCode::OK);
}

#[tokio::test]
async fn head_without_length_has_no_content_length() {
    let s = server().await;
    let resp = reqwest::Client::new()
        .head(format!("{}/file?size=1K&length=0", s.url()))
        .send()
        .await
        .unwrap();
    assert!(resp.headers().get(header::CONTENT_LENGTH).is_none());
}

#[tokio::test]
async fn head_can_be_disabled() {
    let s = server().await;
    let resp = reqwest::Client::new()
        .head(format!("{}/file?size=1K&head=0", s.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn slow_first_limits_only_first_requests() {
    let s = server().await;
    let url = format!(
        "{}/file?size=64K&key=sf&slow_first=1&slow_rate=64K",
        s.url()
    );
    let t = Instant::now();
    reqwest::get(&url).await.unwrap().bytes().await.unwrap();
    let slow = t.elapsed().as_secs_f64();
    let t = Instant::now();
    reqwest::get(&url).await.unwrap().bytes().await.unwrap();
    let fast = t.elapsed().as_secs_f64();
    assert!(slow >= 0.9, "first request too fast: {slow:.2}");
    assert!(fast < 0.3, "second request too slow: {fast:.2}");
}

#[tokio::test]
async fn concurrency_gauge_tracks_parallel_bodies() {
    let s = server().await;
    let url = format!("{}/file?size=64K&rate=256K&key=cc", s.url());
    let mut tasks = Vec::new();
    for _ in 0..3 {
        let url = url.clone();
        tasks.push(tokio::spawn(async move {
            reqwest::get(url).await.unwrap().bytes().await.unwrap()
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let max = reqwest::get(format!("{}/stats/concurrent?key=cc", s.url()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(max, "3");
}

#[tokio::test]
async fn fail_can_send_retry_after() {
    let s = server().await;
    let resp = reqwest::get(format!(
        "{}/file?size=1K&key=ra&fail=1&fail_status=429&retry_after=2",
        s.url()
    ))
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(resp.headers()[header::RETRY_AFTER], "2");
}
