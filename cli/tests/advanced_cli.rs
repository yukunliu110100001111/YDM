//! Phase 6 CLI features: batch templates, site grabber, auth, proxy,
//! checksums and FTP.

use std::{path::Path, process::Command};

use sha2::{Digest, Sha256};
use testserver::{TestServer, content, ftp::FtpServer};

fn hex_sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn ydm(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ydm"))
        .args(args)
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("ALL_PROXY")
        .output()
        .unwrap()
}

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("ydm-cli6-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn expand_prints_urls() {
    let out = ydm(&["expand", "https://x/img[08-10].jpg"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "https://x/img08.jpg\nhttps://x/img09.jpg\nhttps://x/img10.jpg\n"
    );
    // More than 10 000 URLs is refused.
    assert!(!ydm(&["expand", "https://x/[1-20000]"]).status.success());
}

#[tokio::test(flavor = "multi_thread")]
async fn download_with_auth_checksum_and_proxy() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tmp("auth");
    let size = 64 * 1024;
    let sha = hex_sha(&content::bytes(5, 0, size));
    // Through the test server acting as an HTTP proxy, to a host that does
    // not exist, with Digest auth and a checksum.
    let url = format!("http://cli.test/file?size={size}&seed=5&auth=digest&name=a.bin");
    let out = ydm(&[
        "download",
        &url,
        "-q",
        "-d",
        s(&dir),
        "--user",
        "ydm",
        "--password",
        "secret",
        "--proxy",
        &server.url(),
        "--checksum",
        &format!("sha256:{sha}"),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(hex_sha(&std::fs::read(dir.join("a.bin")).unwrap()), sha);

    // Wrong checksum fails.
    let out = ydm(&[
        "download",
        &format!("{}/file?size=1K&name=b.bin", server.url()),
        "-q",
        "-d",
        s(&dir),
        "--checksum",
        &"0".repeat(32),
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("checksum mismatch"));

    // Probe with credentials.
    let out = ydm(&[
        "probe",
        &format!("{}/file?size=777&auth=basic", server.url()),
        "--user",
        "ydm",
        "--password",
        "secret",
        "--proxy",
        "none",
    ]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("777 bytes"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn grab_lists_files() {
    let server = TestServer::spawn_local().await.unwrap();
    let out = ydm(&[
        "grab",
        &format!("{}/site/index.html", server.url()),
        "-e",
        "zip,pdf",
        "--depth",
        "1",
        "--same-host-files",
        "--proxy",
        "none",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let names: Vec<&str> = text
        .lines()
        .map(|l| l.split('?').next().unwrap().rsplit('/').next().unwrap())
        .collect();
    assert_eq!(names, ["a.zip", "b.pdf", "c.zip"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn task_add_expands_batch_and_ftp_downloads() {
    let server = TestServer::spawn_local().await.unwrap();
    let ftp = FtpServer::spawn(Default::default()).await.unwrap();
    let dir = tmp("batch");
    let db = dir.join("t.db");
    let url = format!("{}/file?size=10K&seed=[1-3]&name=f[1-3].bin", server.url());
    let out = ydm(&["task", "--db", s(&db), "add", &url, "-d", s(&dir)]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).lines().count(), 9);
    let ftp_url = format!("{}/data/50K/9/ftp.bin", ftp.url());
    assert!(
        ydm(&["task", "--db", s(&db), "add", &ftp_url, "-d", s(&dir)])
            .status
            .success()
    );
    let out = ydm(&["task", "--db", s(&db), "run"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let list = String::from_utf8_lossy(&ydm(&["task", "--db", s(&db), "list"]).stdout).to_string();
    assert_eq!(list.matches("completed").count(), 10, "{list}");
    assert_eq!(
        std::fs::read(dir.join("ftp.bin")).unwrap(),
        content::bytes(9, 0, 50 * 1024)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn task_names_never_replace_files_unless_asked_and_restart() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tmp("names");
    let db = dir.join("t.db");
    std::fs::write(dir.join("report.pdf"), b"mine").unwrap();
    let add = |seed: u32, extra: &[&str]| {
        let url = format!("{}/file?size=20K&seed={seed}", server.url());
        let mut args = vec!["task", "--db", s(&db), "add", &url, "-d", s(&dir)];
        args.extend_from_slice(extra);
        let out = ydm(&args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    add(31, &["-o", "report.pdf"]);
    add(32, &["-o", "report.pdf"]);
    assert!(ydm(&["task", "--db", s(&db), "run"]).status.success());
    assert_eq!(std::fs::read(dir.join("report.pdf")).unwrap(), b"mine");
    let got = |name: &str| std::fs::read(dir.join(name)).unwrap();
    let mut numbered = [got("report (1).pdf"), got("report (2).pdf")];
    numbered.sort();
    let mut want = [
        content::bytes(31, 0, 20 << 10),
        content::bytes(32, 0, 20 << 10),
    ];
    want.sort();
    assert_eq!(numbered, want);

    add(33, &["-o", "report.pdf", "--overwrite"]);
    assert!(ydm(&["task", "--db", s(&db), "run"]).status.success());
    assert_eq!(got("report.pdf"), content::bytes(33, 0, 20 << 10));

    // Download task 1 again: its finished copy stays, the new one is numbered.
    let first = ydm(&["task", "--db", s(&db), "list"]);
    let first_name = String::from_utf8_lossy(&first.stdout)
        .lines()
        .find(|l| l.trim_start().starts_with("1 "))
        .and_then(|l| l.split("  ").last().map(str::to_string))
        .unwrap();
    assert!(
        ydm(&["task", "--db", s(&db), "restart", "1"])
            .status
            .success()
    );
    assert!(ydm(&["task", "--db", s(&db), "run"]).status.success());
    assert_eq!(got(&first_name), content::bytes(31, 0, 20 << 10));
    assert_eq!(got("report (3).pdf"), content::bytes(31, 0, 20 << 10));
    assert_eq!(got("report.pdf"), content::bytes(33, 0, 20 << 10));
    let list = String::from_utf8_lossy(&ydm(&["task", "--db", s(&db), "list"]).stdout).to_string();
    assert_eq!(list.matches("completed").count(), 3, "{list}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn reliability_list_is_read_only_and_only_one_runner_may_recover() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tmp("single-owner");
    let db = dir.join("test.db");
    let url = format!("{}/file?size=512K&seed=105&rate=256K", server.url());
    let args = ["task", "--db", s(&db)];
    let run = |cmd: &str| ydm(&[args[0], args[1], args[2], cmd]);
    assert!(
        ydm(&[
            "task",
            "--db",
            s(&db),
            "add",
            &url,
            "-d",
            s(&dir),
            "-n",
            "1",
            "-o",
            "live.bin"
        ])
        .status
        .success()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_ydm"))
        .args(args)
        .arg("run")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !dir.join("live.bin.part").exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let list = run("list");
    let second = run("run");
    let status = child.wait().unwrap();
    assert!(String::from_utf8_lossy(&list.stdout).contains("downloading"));
    assert!(!second.status.success());
    assert!(status.success());
    assert_eq!(
        hex_sha(&std::fs::read(dir.join("live.bin")).unwrap()),
        hex_sha(&content::bytes(105, 0, 512 << 10))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn reliability_failed_run_has_nonzero_exit_and_preserves_old_file() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tmp("bad-checksum");
    let db = dir.join("test.db");
    let url = format!("{}/file?size=32K&seed=109", server.url());
    let path = dir.join("known-good");
    std::fs::write(&path, b"preserve").unwrap();
    assert!(
        ydm(&[
            "task",
            "--db",
            s(&db),
            "add",
            &url,
            "-d",
            s(&dir),
            "-o",
            "known-good",
            "--overwrite",
            "--checksum",
            &"0".repeat(64)
        ])
        .status
        .success()
    );
    let run = ydm(&["task", "--db", s(&db), "run"]);
    assert!(!run.status.success());
    assert_eq!(std::fs::read(path).unwrap(), b"preserve");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reliability_task_add_does_not_silently_discard_proxy() {
    let dir = tmp("invalid-proxy");
    let db = dir.join("test.db");
    let out = ydm(&[
        "task",
        "--db",
        s(&db),
        "add",
        "http://127.0.0.1:9/file",
        "-d",
        s(&dir),
        "--proxy",
        "invalidscheme://127.0.0.1",
    ]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&ydm(&["task", "--db", s(&db), "list"]).stdout)
            .contains("no tasks")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn reliability_proxy_applies_to_task_run() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = tmp("task-proxy");
    let db = dir.join("test.db");
    let url = "http://cli.test/file?size=64K&seed=18&name=proxied.bin";
    assert!(
        ydm(&["task", "--db", s(&db), "add", url, "-d", s(&dir)])
            .status
            .success()
    );
    let run = ydm(&["task", "--db", s(&db), "run", "--proxy", &server.url()]);
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        hex_sha(&std::fs::read(dir.join("proxied.bin")).unwrap()),
        hex_sha(&content::bytes(18, 0, 64 << 10))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn probe_reports_range_support_separately_and_omits_signed_queries() {
    let server = TestServer::spawn_local().await.unwrap();
    let url = format!(
        "{}/file?size=777&etag=0&lastmod=0&sig=private-test",
        server.url()
    );
    let out = ydm(&["probe", &url, "--proxy", "none"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("ranges:        yes"));
    assert!(text.contains("resumable:     no"));
    assert!(!text.contains("private-test"));
    let out = ydm(&["probe", &url, "-H", "synthetic-secret"]);
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("synthetic-secret"));
}
