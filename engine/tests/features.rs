//! Phase 6 engine features: HTTP Basic/Digest auth, proxies (HTTP and
//! SOCKS5), checksum verification and FTP downloads.

mod common;

use std::time::Duration;

use common::*;
use engine::{
    CancelToken, Checksum, Credentials, Engine, EngineConfig, Error, Progress, ProxyMode,
    ProxySettings,
};
use testserver::{
    TestServer,
    ftp::{FtpOptions, FtpServer},
    socks::Socks5Server,
};

async fn server() -> TestServer {
    TestServer::spawn_local().await.unwrap()
}

async fn get_num(s: &TestServer, path: &str) -> u32 {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{}{path}", s.url()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .parse()
        .unwrap()
}

fn engine_with_proxy(proxy: ProxySettings) -> Engine {
    Engine::new(EngineConfig {
        proxy,
        ..EngineConfig::default()
    })
    .unwrap()
}

// ---------------------------------------------------------------- auth

#[tokio::test]
async fn basic_auth_download() {
    let s = server().await;
    let dir = tempdir("basic");
    let size = 300 * 1024;
    let mut req = request(
        format!("{}/file?size={size}&seed=61&auth=basic&name=b.bin", s.url()),
        &dir,
    );
    req.auth = Some(Credentials::new("ydm", "secret"));
    req.connections = 4;
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(61, size));
}

#[tokio::test]
async fn digest_auth_multi_connection_md5_and_sha256() {
    let s = server().await;
    for (i, scheme) in ["digest", "digest-sha256"].iter().enumerate() {
        let dir = tempdir("digest");
        let size = 512 * 1024;
        let seed = 62 + i as u64;
        let key = format!("dg{i}");
        let mut req = request(
            format!(
                "{}/file?size={size}&seed={seed}&auth={scheme}&name=d.bin&key={key}",
                s.url()
            ),
            &dir,
        );
        req.auth = Some(Credentials::new("ydm", "secret"));
        req.connections = 4;
        let done = engine()
            .download(req, Progress::new(), CancelToken::new())
            .await
            .unwrap();
        assert_eq!(file_sha(&done.path), expected_sha(seed, size), "{scheme}");
        assert_eq!(done.connections, 4, "{scheme}");
        // Exactly one unauthenticated request: the challenge preflight.
        assert_eq!(get_num(&s, &format!("/stats?key={key}:401")).await, 1);
    }
}

#[tokio::test]
async fn credentials_in_url_are_used() {
    let s = server().await;
    let dir = tempdir("urlauth");
    let size = 100 * 1024;
    let url = s.url().replace("http://", "http://ydm:s%40cret@");
    let req = request(
        format!("{url}/file?size={size}&seed=64&auth=digest&pass=s@cret&name=u.bin"),
        &dir,
    );
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(64, size));
}

#[tokio::test]
async fn wrong_password_fails_without_retrying() {
    let s = server().await;
    let dir = tempdir("badauth");
    let mut req = request(
        format!("{}/file?size=10K&auth=digest&key=bad", s.url()),
        &dir,
    );
    req.auth = Some(Credentials::new("ydm", "nope"));
    let err = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap_err();
    assert_eq!(err.http_status(), Some(401), "{err:?}");
    assert!(!err.is_retryable());
    // Preflight + HEAD + GET probe; no retries.
    assert!(get_num(&s, "/stats?key=bad:401").await <= 3);
}

#[tokio::test]
async fn probe_with_credentials() {
    let s = server().await;
    let url = format!("{}/file?size=12345&auth=basic&name=p.bin", s.url());
    let e = engine();
    assert_eq!(
        e.probe(&url, &[]).await.unwrap_err().http_status(),
        Some(401)
    );
    let info = e
        .probe_auth(&url, &[], Some(Credentials::new("ydm", "secret")))
        .await
        .unwrap();
    assert_eq!(info.size, Some(12345));
    assert_eq!(info.filename, "p.bin");
}

// ---------------------------------------------------------------- proxy

#[tokio::test]
async fn http_proxy_is_used() {
    let s = server().await;
    let dir = tempdir("httpproxy");
    let size = 256 * 1024;
    let e = engine_with_proxy(ProxySettings::manual(s.url()));
    // The host does not exist: only the proxy can serve this.
    let mut req = request(
        format!("http://ydm-proxy.test:1/file?size={size}&seed=65&name=px.bin"),
        &dir,
    );
    req.connections = 4;
    let done = e
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(65, size));
    assert!(get_num(&s, "/stats/proxied").await >= 2);
}

#[tokio::test]
async fn socks5_proxy_with_login_and_remote_dns() {
    let s = server().await;
    let socks = Socks5Server::spawn(Some(("u".into(), "p".into())))
        .await
        .unwrap();
    let dir = tempdir("socks");
    let size = 256 * 1024;
    let e = engine_with_proxy(ProxySettings {
        mode: ProxyMode::Manual,
        url: format!("socks5h://{}", socks.addr),
        username: "u".into(),
        password: "p".into(),
    });
    let mut req = request(
        format!(
            "http://ydm.test:{}/file?size={size}&seed=66&name=sx.bin",
            s.addr.port()
        ),
        &dir,
    );
    req.connections = 3;
    let done = e
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(66, size));
    assert!(socks.connects() >= 2, "{}", socks.connects());

    // Wrong proxy password: the download fails.
    let bad = engine_with_proxy(ProxySettings {
        mode: ProxyMode::Manual,
        url: format!("socks5h://{}", socks.addr),
        username: "u".into(),
        password: "x".into(),
    });
    let mut req = request(
        format!("http://ydm.test:{}/file?size=1K", s.addr.port()),
        &tempdir("socksbad"),
    );
    req.retry.max_retries = 1;
    assert!(
        bad.download(req, Progress::new(), CancelToken::new())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn proxy_can_be_changed_at_runtime() {
    let s = server().await;
    let e = engine_with_proxy(ProxySettings {
        mode: ProxyMode::None,
        ..ProxySettings::default()
    });
    let url = format!("{}/file?size=10K&name=r.bin", s.url());
    e.probe(&url, &[]).await.unwrap();
    assert_eq!(get_num(&s, "/stats/proxied").await, 0);
    e.set_proxy(ProxySettings::manual(s.url())).unwrap();
    assert_eq!(e.proxy().mode, ProxyMode::Manual);
    e.probe("http://elsewhere.test/file?size=10K", &[])
        .await
        .unwrap();
    assert!(get_num(&s, "/stats/proxied").await >= 1);
    assert!(e.set_proxy(ProxySettings::manual("ftp://nope:1")).is_err());
}

// ---------------------------------------------------------------- checksum

#[tokio::test]
async fn checksum_verified_after_download() {
    let s = server().await;
    let size = 200 * 1024;
    let sha = expected_sha(67, size)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();

    let dir = tempdir("cksum");
    let mut req = request(
        format!("{}/file?size={size}&seed=67&name=c.bin", s.url()),
        &dir,
    );
    req.checksum = Some(format!("sha256:{sha}").parse().unwrap());
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    let md5 = engine::checksum::file_hash(&done.path, engine::HashAlgo::Md5).unwrap();

    // MD5 (bare hex) also works.
    let dir = tempdir("cksum-md5");
    let mut req = request(
        format!("{}/file?size={size}&seed=67&name=c.bin", s.url()),
        &dir,
    );
    req.checksum = Some(md5.parse().unwrap());
    engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();

    // Wrong checksum: error, and the file is kept for the user to inspect.
    let dir = tempdir("cksum-bad");
    let mut req = request(
        format!("{}/file?size={size}&seed=67&name=c.bin", s.url()),
        &dir,
    );
    let wrong: Checksum = "0".repeat(64).parse().unwrap();
    req.checksum = Some(wrong);
    let err = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap_err();
    match &err {
        Error::Checksum { actual, .. } => assert_eq!(*actual, sha),
        e => panic!("unexpected {e:?}"),
    }
    assert!(!err.is_retryable());
    assert!(dir.join("c.bin").exists());
}

// ---------------------------------------------------------------- FTP

#[tokio::test]
async fn ftp_multi_connection_download() {
    let ftp = FtpServer::spawn(FtpOptions {
        rate: 1 << 20,
        ..FtpOptions::default()
    })
    .await
    .unwrap();
    let dir = tempdir("ftp");
    let size = 2 << 20;
    let mut req = request(format!("{}/data/{size}/71/big.bin", ftp.url()), &dir);
    req.connections = 4;
    req.min_segment = 256 * 1024;
    let progress = Progress::new();
    let started = std::time::Instant::now();
    let done = engine()
        .download(req, progress.clone(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(done.path, dir.join("big.bin"));
    assert_eq!(file_sha(&done.path), expected_sha(71, size));
    assert!(ftp.max_concurrent() >= 3, "{}", ftp.max_concurrent());
    // 1 MiB/s per connection: one connection would take ~2 s.
    assert!(started.elapsed() < Duration::from_millis(1800));
    assert!(!ftp.rest_offsets().is_empty());
    assert_eq!(progress.snapshot().downloaded, size);
}

#[tokio::test]
async fn ftp_pause_and_resume() {
    let ftp = FtpServer::spawn(FtpOptions {
        rate: 512 * 1024,
        ..FtpOptions::default()
    })
    .await
    .unwrap();
    let dir = tempdir("ftp-resume");
    let size = 1 << 20;
    let url = format!("{}/data/{size}/72/r.bin", ftp.url());
    let mut req = request(url.clone(), &dir);
    req.connections = 2;
    let cancel = CancelToken::new();
    let progress = Progress::new();
    let (c, p) = (cancel.clone(), progress.clone());
    tokio::spawn(async move {
        while p.snapshot().downloaded < 300 * 1024 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        c.cancel();
    });
    let err = engine()
        .download(req.clone(), progress, cancel)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Cancelled), "{err:?}");
    let before = ftp.retr_count();

    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert!(done.resumed_from >= 300 * 1024, "{}", done.resumed_from);
    assert_eq!(file_sha(&done.path), expected_sha(72, size));
    assert!(ftp.retr_count() > before);
}

#[tokio::test]
async fn ftp_login_and_errors() {
    let ftp = FtpServer::spawn(FtpOptions {
        login: Some(("alice".into(), "pw".into())),
        ..FtpOptions::default()
    })
    .await
    .unwrap();
    let size = 100 * 1024;
    let url = format!("{}/data/{size}/73/l.bin", ftp.url());

    let mut req = request(url.clone(), &tempdir("ftp-login"));
    req.auth = Some(Credentials::new("alice", "pw"));
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(73, size));

    // Credentials in the URL.
    let in_url = url.replace("ftp://", "ftp://alice:pw@");
    let info = engine().probe(&in_url, &[]).await.unwrap();
    assert_eq!(info.size, Some(size));
    assert_eq!(info.filename, "l.bin");
    assert!(!info.final_url.as_str().contains("pw"));

    // Wrong password (anonymous): permanent error, no retries.
    let err = engine()
        .download(
            request(url.clone(), &tempdir("ftp-anon")),
            Progress::new(),
            CancelToken::new(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::Ftp {
                retryable: false,
                ..
            }
        ),
        "{err:?}"
    );

    // Missing file.
    let mut req = request(
        format!("{}/nothing/here.bin", ftp.url()),
        &tempdir("ftp-404"),
    );
    req.auth = Some(Credentials::new("alice", "pw"));
    let err = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::Ftp {
                retryable: false,
                ..
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn ftp_size_without_rest_streams_with_size_verification() {
    let ftp = FtpServer::spawn(FtpOptions {
        no_rest: true,
        ..FtpOptions::default()
    })
    .await
    .unwrap();
    let size = 300 * 1024;
    let req = request(
        format!("{}/data/{size}/74/s.bin", ftp.url()),
        &tempdir("ftp-no-rest"),
    );
    let info = engine().probe(&req.url, &[]).await.unwrap();
    assert_eq!(info.size, Some(size));
    assert!(!info.resumable());
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(74, size));
    assert_eq!(ftp.retr_count(), 1);
    assert!(!done.resumable);
}

#[tokio::test]
async fn ftp_without_size_streams_on_one_connection() {
    let ftp = FtpServer::spawn(FtpOptions {
        no_size: true,
        ..FtpOptions::default()
    })
    .await
    .unwrap();
    let size = 300 * 1024;
    let mut req = request(
        format!("{}/data/{size}/74/s.bin", ftp.url()),
        &tempdir("ftp-nosize"),
    );
    req.connections = 4;
    let done = engine()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(file_sha(&done.path), expected_sha(74, size));
    assert!(!done.resumable);
    assert_eq!(ftp.retr_count(), 1);
}

// ---------------------------------------------------------------- site grabber

#[tokio::test]
async fn site_grabber_collects_files_by_depth() {
    use engine::grabber::{GrabRules, grab};
    let s = server().await;
    let e = engine();
    let start = format!("{}/site/index.html", s.url());
    let names = |r: &engine::grabber::GrabResult| -> Vec<String> {
        r.files
            .iter()
            .map(|f| {
                f.url
                    .split('?')
                    .next()
                    .unwrap()
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect()
    };
    let mut rules = GrabRules {
        extensions: vec!["zip".into()],
        ..GrabRules::default()
    };
    let r = grab(&e, &start, &rules).await.unwrap();
    assert_eq!(names(&r), ["a.zip", "x.zip"]);
    assert_eq!(r.pages_visited, 1);
    assert_eq!(r.files[0].text.as_deref(), Some("Archive A"));
    assert_eq!(r.files[0].page, start);

    rules.depth = 2;
    rules.same_host_files = true;
    rules.extensions.push("PDF".into());
    let r = grab(&e, &start, &rules).await.unwrap();
    assert_eq!(names(&r), ["a.zip", "b.pdf", "c.zip", "d.zip"]);
    assert_eq!(r.pages_visited, 3);

    // A grabbed link downloads like any other.
    let a = &r.files[0].url;
    let dir = tempdir("grab");
    let done = e
        .download(
            request(a.clone(), &dir),
            Progress::new(),
            CancelToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(done.path, dir.join("a.zip"));
    assert_eq!(file_sha(&done.path), expected_sha(1, 10 * 1024));

    // A missing start page is an error.
    let err = grab(&e, &format!("{}/site/none.html", s.url()), &rules)
        .await
        .unwrap_err();
    assert_eq!(err.http_status(), Some(404));
}
