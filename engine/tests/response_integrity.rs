//! Real loopback responses where the data request no longer matches discovery.
mod common;

use common::{engine, request, tempdir};
use engine::{CancelToken, Error, Output, Progress, state::SavedState};
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

async fn serve(handler: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = socket.accept().await {
            let mut reader = BufReader::new(&mut stream);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                if reader.read_line(&mut request).await.unwrap_or(0) == 0 {
                    break;
                }
            }
            let response = handler(&request);
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    base
}

fn reply(status: &str, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n{body}")
}

const HEAD: &str = "Accept-Ranges: bytes\r\nContent-Length: 8\r\nETag: \"shared\"\r\n";
const RANGE: &str = "Content-Range: bytes 0-7/8\r\nETag: \"shared\"\r\n";

#[tokio::test]
async fn data_get_must_match_the_probed_representation() {
    for bad in [
        "redirect",
        "missing",
        "long",
        "chunked",
        "partial",
        "duplicate",
        "no-content",
    ] {
        let base = serve(move |r| {
            if r.starts_with("HEAD ") {
                let headers = if matches!(bad, "partial" | "no-content") {
                    "Accept-Ranges: none\r\n"
                } else {
                    HEAD
                };
                return reply("200 OK", headers, "");
            }
            let partial = |headers: &str, body: &str| reply("206 Partial Content", headers, body);
            match bad {
                "redirect" if r.contains(" /data ") => {
                    reply("302 Found", "Location: /other\r\n", "")
                }
                "redirect" => partial(RANGE, "BBBBBBBB"),
                "missing" => partial("Content-Range: bytes 0-7/8\r\n", "BBBBBBBB"),
                "long" => partial(&format!("{RANGE}Content-Length: 9\r\n"), "123456789"),
                "chunked" => partial(
                    &format!("{RANGE}Transfer-Encoding: chunked\r\n"),
                    "8\r\n12345678\r\n1\r\n9\r\n0\r\n\r\n",
                ),
                "partial" => partial("Content-Range: bytes 0-2/8\r\n", "abc"),
                "duplicate" => partial(
                    &format!("{RANGE}Content-Range: bytes 1-8/9\r\n"),
                    "12345678",
                ),
                _ => reply("204 No Content", "", ""),
            }
        })
        .await;
        let dir = tempdir(bad);
        let output = dir.join("original.bin");
        std::fs::write(&output, b"original").unwrap();
        let mut req = request(format!("{base}/data"), &dir);
        req.retry.max_retries = 0;
        req.output = Output::File(output.clone());
        let result = engine()
            .download(req, Progress::new(), CancelToken::new())
            .await;
        assert!(result.is_err(), "{bad}: {result:?}");
        assert_eq!(std::fs::read(output).unwrap(), b"original");
        if let Some(state) = SavedState::load(&dir.join("original.bin.ydm")).unwrap() {
            assert!(
                state.downloaded() < 8,
                "{bad} saved invalid bytes as complete"
            );
        }
    }
}

#[tokio::test]
async fn resume_cannot_follow_a_new_get_redirect_or_guess_a_version() {
    for versioned in [true, false] {
        let base = serve(move |r| {
            let tag = if versioned {
                "ETag: \"shared\"\r\n"
            } else {
                ""
            };
            if r.starts_with("HEAD ") {
                return reply(
                    "200 OK",
                    &format!("Accept-Ranges: bytes\r\nContent-Length: 8\r\n{tag}"),
                    "",
                );
            }
            if r.to_ascii_lowercase().contains("range: bytes=0-7") {
                return reply(
                    "206 Partial Content",
                    &format!("Content-Length: 8\r\n{tag}Content-Range: bytes 0-7/8\r\n"),
                    "AAAA",
                );
            }
            if versioned && r.contains(" /data ") {
                return reply("302 Found", "Location: /other\r\n", "");
            }
            reply(
                "206 Partial Content",
                &format!("Content-Length: 4\r\n{tag}Content-Range: bytes 4-7/8\r\n"),
                "BBBB",
            )
        })
        .await;
        let dir = tempdir("late-redirect");
        let mut req = request(format!("{base}/data"), &dir);
        req.output = Output::File(dir.join("data"));
        req.retry.max_retries = 0;
        req.connections = 1;
        let run = engine();
        assert!(
            run.download(req.clone(), Progress::new(), CancelToken::new())
                .await
                .is_err()
        );
        let checkpoint = dir.join("data.ydm");
        let before = SavedState::load(&checkpoint).unwrap().unwrap();
        assert_eq!(before.downloaded(), 4);
        let result = run.download(req, Progress::new(), CancelToken::new()).await;
        assert!(
            matches!(result, Err(Error::RemoteChanged | Error::State(_))),
            "{result:?}"
        );
        assert_eq!(before, SavedState::load(&checkpoint).unwrap().unwrap());
        assert_eq!(
            std::fs::read(dir.join("data.part")).unwrap(),
            b"AAAA\0\0\0\0"
        );
        assert!(!dir.join("data").exists());
    }
}

#[tokio::test]
async fn custom_headers_stay_on_their_origin_including_probe_and_grab() {
    let received = Arc::new(Mutex::new(Vec::new()));
    let logs = received.clone();
    let destination = serve(move |r| {
        logs.lock().unwrap().push(r.to_ascii_lowercase());
        if r.contains("/page") {
            return reply(
                "200 OK",
                "Content-Type: text/html\r\n",
                "<a href='data.zip'>file</a>",
            );
        }
        if r.starts_with("HEAD ") {
            return reply("200 OK", HEAD, "");
        }
        reply("206 Partial Content", RANGE, "12345678")
    })
    .await;
    let start = serve(move |r| {
        assert!(r.to_ascii_lowercase().contains("x-test-secret: synthetic"));
        if r.contains(" /index ") {
            return reply(
                "200 OK",
                "Content-Type: text/html\r\n",
                &format!("<a href='{destination}/page'>next</a>"),
            );
        }
        reply(
            "302 Found",
            &format!("Location: {destination}/data\r\n"),
            "",
        )
    })
    .await;
    let mut req = request(format!("{start}/start"), &tempdir("scoped"));
    req.headers = vec![
        ("X-Test-Secret".into(), "synthetic".into()),
        ("Cookie".into(), "k=v".into()),
    ];
    let rules = engine::grabber::GrabRules {
        headers: req.headers.clone(),
        depth: 1,
        extensions: vec!["zip".into()],
        ..Default::default()
    };
    let e = engine();
    let done = e
        .download(req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(std::fs::read(done.path).unwrap(), b"12345678");
    let found = engine::grabber::grab(&e, &format!("{start}/index"), &rules)
        .await
        .unwrap();
    assert_eq!(found.files.len(), 1);
    let received = received.lock().unwrap();
    assert!(received.len() >= 3);
    assert!(
        received
            .iter()
            .all(|r| !r.contains("x-test-secret") && !r.contains("cookie:"))
    );
}

#[tokio::test]
async fn grabber_stops_at_the_streaming_limit_without_waiting_for_eof() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let producer = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(&mut s);
        let mut req = String::new();
        while !req.ends_with("\r\n\r\n") {
            if reader.read_line(&mut req).await.unwrap() == 0 {
                return;
            }
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let buf = vec![b'x'; 64 << 10];
        for _ in 0..129 {
            if s.write_all(&buf).await.is_err() {
                return;
            }
        }
        std::future::pending::<()>().await;
    });
    let e = engine();
    let rules = engine::grabber::GrabRules::default();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        engine::grabber::grab(&e, &url, &rules),
    )
    .await;
    producer.abort();
    assert_eq!(result.unwrap().unwrap().pages_visited, 0);
}

#[tokio::test]
async fn weak_tags_and_malformed_dates_cannot_authorize_stitching() {
    let base = serve(|_| reply("200 OK", "Content-Length: 42\r\nAccept-Ranges: bytes\r\nETag: W/\"1\"\r\nLast-Modified: unknown\r\n", "")).await;
    let info = engine().probe(&base, &[]).await.unwrap();
    assert!(info.accepts_ranges);
    assert_eq!(info.validator(), None);
    assert!(!info.resumable());
}
