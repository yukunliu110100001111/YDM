//! Exercise the real segmented downloader without requiring a second NIC.
mod common;
use common::*;
use engine::{
    CancelToken, Engine, EngineConfig, Error, Progress, ProxyMode, ProxySettings,
    network::NetworkLink,
};
use testserver::TestServer;

fn direct() -> Engine {
    Engine::new(EngineConfig {
        proxy: ProxySettings {
            mode: ProxyMode::None,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap()
}

fn link(name: &str, ip: [u8; 4]) -> NetworkLink {
    NetworkLink {
        name: name.into(),
        address: ip.into(),
    }
}

#[tokio::test]
async fn failed_link_reassigns_ranges_without_losing_bytes() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("path-switch");
    let mut req = request(format!("{}/file?size=6M&seed=18", server.url()), &dir);
    req.links = vec![
        link("no-such-ydm-device", [192, 0, 2, 17]),
        link("loopback", [127, 0, 0, 1]),
    ];
    let progress = Progress::new();
    let done = direct()
        .download(req, progress.clone(), CancelToken::new())
        .await
        .unwrap();
    let stats = progress.snapshot().links;
    assert_eq!(stats.len(), 2);
    assert!(stats[0].failures > 0);
    assert_eq!(stats[0].bytes, 0);
    assert_eq!(stats[1].bytes, 6 << 20);
    assert!(stats.iter().all(|l| l.active == 0));
    assert_eq!(file_sha(&done.path), expected_sha(18, 6 << 20));
}

#[tokio::test]
async fn no_strong_validator_keeps_a_single_route() {
    let server = TestServer::spawn_local().await.unwrap();
    for suffix in ["etag=0", "range=0"] {
        let dir = tempdir("one-path");
        let mut req = request(
            format!("{}/file?size=2M&seed=19&{suffix}", server.url()),
            &dir,
        );
        req.links = vec![
            link("loopback", [127, 0, 0, 1]),
            link("unavailable", [192, 0, 2, 15]),
        ];
        let progress = Progress::new();
        let done = direct()
            .download(req, progress.clone(), CancelToken::new())
            .await
            .unwrap();
        assert!(progress.snapshot().links.len() <= 1);
        assert_eq!(file_sha(&done.path), expected_sha(19, 2 << 20));
    }
}

#[tokio::test]
async fn explicit_links_cannot_bypass_proxy_or_count_one_address_twice() {
    for e in [engine(), direct()] {
        let dir = tempdir("reject-path");
        let mut req = request("http://127.0.0.1:1/file".into(), &dir);
        req.links = vec![link("loopback", [127, 0, 0, 1])];
        if e.proxy().mode == ProxyMode::None {
            req.links.push(link("duplicate", [127, 0, 0, 1]));
        }
        let err = e
            .download(req, Progress::new(), CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::State(_)));
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
    }
}

/// A lab-only integration test. The virtual interfaces deliberately aren't
/// eligible for automatic discovery on an ordinary desktop.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "run inside the isolated namespaces created by scripts/linux-multipath-lab.sh"]
async fn same_gateway_lab() {
    use std::{fs, time::Instant};
    let label = std::env::var("YDM_LAB_PATH").unwrap();
    let dir = tempdir("lab");
    let condition = std::env::var("YDM_LAB_CASE").unwrap();
    let size = if condition == "recovered" {
        64 << 20
    } else {
        16 << 20
    };
    let url = format!("http://192.0.2.1:8080/file?size={size}&seed=53");
    let mut req = request(url, &dir);
    req.connections = 4;
    req.links = [link("ydma", [10, 77, 0, 2]), link("ydmb", [10, 77, 0, 3])]
        .into_iter()
        .filter(|l| label == "both" || label == l.name)
        .collect();
    assert!(!req.links.is_empty());
    let rx = || {
        ["ydma", "ydmb"].map(|name| {
            fs::read_to_string(format!("/sys/class/net/{name}/statistics/rx_bytes"))
                .unwrap()
                .trim()
                .parse::<u64>()
                .unwrap()
        })
    };
    let progress = Progress::new();
    let engine = Engine::new(EngineConfig {
        read_timeout: std::time::Duration::from_secs(3),
        connect_timeout: std::time::Duration::from_secs(2),
        proxy: ProxySettings {
            mode: ProxyMode::None,
            ..Default::default()
        },
        ..EngineConfig::default()
    })
    .unwrap();
    let before = rx();
    let start = Instant::now();
    let mut samples = Vec::new();
    let mut ticks = tokio::time::interval(std::time::Duration::from_millis(250));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let transfer = engine.download(req, progress.clone(), CancelToken::new());
    tokio::pin!(transfer);
    let done = loop {
        tokio::select! {
            result = &mut transfer => break result.unwrap(),
            _ = ticks.tick() => {
                let snapshot = progress.snapshot();
                let bytes = ["ydma","ydmb"].map(|n| snapshot.links.iter().find(|l| l.name==n).map_or(0, |l| l.bytes));
                samples.push((start.elapsed().as_millis(), bytes[0], bytes[1]));
            }
        }
    };
    let seconds = start.elapsed().as_secs_f64();
    let after = rx();
    let delta = [after[0] - before[0], after[1] - before[1]];
    let stats = progress.snapshot().links;
    let written = stats.iter().map(|l| l.bytes).sum::<u64>();
    assert_eq!(written, size);
    let digest = file_sha(&done.path);
    assert_eq!(digest, expected_sha(53, size));
    for (i, name) in ["ydma", "ydmb"].into_iter().enumerate() {
        let bytes = stats.iter().find(|l| l.name == name).map_or(0, |l| l.bytes);
        assert!(delta[i] >= bytes);
        if label == "both" || name == label {
            assert!(bytes > 0);
        } else {
            assert!(delta[i] < 65536);
        }
    }
    if condition == "interrupted" || condition == "recovered" {
        assert!(stats[0].failures > 0);
        assert!(stats[1].bytes > 8 << 20);
    }
    if condition == "recovered" {
        // At most ~2 MiB could arrive before the first link dropped.
        assert!(stats[0].bytes > 3 << 20 && !stats[0].cooling, "{stats:?}");
    }
    let sha256 = digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    println!(
        "YDM_LAB {}",
        serde_json::json!({"condition":condition,"samples_ms_bytes":samples,"path": label,"seconds":seconds,"mbps":size as f64*8e-6/seconds,"rx":delta,"links":stats,"sha256":sha256})
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn bound_connections_never_follow_an_unvalidated_redirect() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("path-redirect");
    let mut req = request(format!("{}/redirect/0/file?size=2M", server.url()), &dir);
    req.links = vec![link("loopback", [127, 0, 0, 1])];
    let result = direct()
        .download(req, Progress::new(), CancelToken::new())
        .await;
    assert!(matches!(result, Err(Error::Http { status: 302, .. })));
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
}

#[tokio::test]
async fn fallback_keeps_the_working_interface_after_a_slow_probe() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::{Duration, sleep},
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dest = listener.local_addr().unwrap();
    let fixture = tokio::spawn(async move {
        for method in ["HEAD", "GET"] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let n = stream.read(&mut request).await.unwrap();
            assert!(request[..n].starts_with(method.as_bytes()));
            if method == "HEAD" {
                // Outlive the failed first link's cooldown.
                sleep(Duration::from_millis(2100)).await;
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nAccept-Ranges: none\r\nContent-Length: 4\r\n\r\n").await.unwrap();
            if method == "GET" {
                stream.write_all(b"data").await.unwrap();
            }
        }
    });
    let dir = tempdir("path-fallback");
    let mut req = request(format!("http://{dest}/test"), &dir);
    req.retry.max_retries = 1;
    req.links = vec![
        link("no-such-ydm-device", [192, 0, 2, 17]),
        link("loopback", [127, 0, 0, 1]),
    ];
    let done = direct()
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(std::fs::read(done.path).unwrap(), b"data");
    fixture.await.unwrap();
}
