//! SPEC §8 fault test: kill the downloader mid-way (SIGKILL, no chance to
//! clean up), run it again, and the file must resume and be correct.

use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use testserver::{TestServer, content};

fn sha_file(p: &Path) -> Vec<u8> {
    Sha256::digest(std::fs::read(p).unwrap()).to_vec()
}

fn sha_expected(seed: u64, size: u64) -> Vec<u8> {
    Sha256::digest(content::bytes(seed, 0, size as usize)).to_vec()
}

fn downloaded_in_state(state: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(state).ok()?;
    let v: serde_like::State = serde_like::parse(&text)?;
    Some(v.downloaded)
}

/// Tiny ad-hoc parser so the test does not need serde_json: sums
/// `pos - start` over all segments.
mod serde_like {
    pub struct State {
        pub downloaded: u64,
    }

    fn num_after(s: &str, key: &str) -> Option<u64> {
        let i = s.find(key)? + key.len();
        let digits: String = s[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    }

    pub fn parse(text: &str) -> Option<State> {
        let segs = text.split("\"segments\":[").nth(1)?;
        let mut downloaded = 0;
        for seg in segs.split('{').skip(1) {
            let start = num_after(seg, "\"start\":")?;
            let pos = num_after(seg, "\"pos\":")?;
            downloaded += pos - start;
        }
        Some(State { downloaded })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sigkill_then_rerun_resumes_correctly() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = std::env::temp_dir().join(format!("ydm-kill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let size: u64 = 4 * 1024 * 1024;
    // 4 connections × 512 KiB/s ≈ 2 s for the whole file.
    let url = format!(
        "{}/file?size={size}&seed=77&rate=512K&name=k.bin",
        server.url()
    );
    let bin = env!("CARGO_BIN_EXE_ydm");
    let state = dir.join("k.bin.ydm");

    let mut child = Command::new(bin)
        .args(["download", &url, "-n", "4", "-q", "-d"])
        .arg(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // Wait until some progress has been persisted (state is saved every 1 s).
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut before = 0;
    while Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(n) = downloaded_in_state(&state) {
            if n > 0 {
                before = n;
                break;
            }
        }
    }
    child.kill().unwrap(); // SIGKILL
    child.wait().unwrap();
    assert!(before > 0, "no progress was saved before the kill");
    assert!(before < size, "download finished before the kill");
    assert!(dir.join("k.bin.part").exists());
    assert!(!dir.join("k.bin").exists());

    // Second run: same command, no rate limit change needed.
    let out = Command::new(bin)
        .args(["download", &url, "-n", "4", "-d"])
        .arg(&dir)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "rerun failed: {stderr}");
    assert!(stderr.contains("resumed from"), "did not resume: {stderr}");
    assert_eq!(sha_file(&dir.join("k.bin")), sha_expected(77, size));
    assert!(!state.exists());
    assert!(!dir.join("k.bin.part").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_probe_and_errors() {
    let bin = env!("CARGO_BIN_EXE_ydm");
    // Unsupported scheme → exit code 1 with a message (ftp:// became
    // supported in Phase 6).
    let out = Command::new(bin)
        .args(["probe", "gopher://x/y"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid URL"));
}

#[tokio::test(flavor = "multi_thread")]
async fn task_commands_add_run_list() {
    let server = TestServer::spawn_local().await.unwrap();
    let dir = std::env::temp_dir().join(format!("ydm-cli-tasks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("t.db");
    let bin = env!("CARGO_BIN_EXE_ydm");
    let run = move |args: &[&str]| {
        let out = Command::new(bin)
            .arg("task")
            .arg("--db")
            .arg(&db)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let url = format!("{}/file?size=300K&seed=88&name=t.bin", server.url());
    let d = dir.to_string_lossy().into_owned();
    let out = tokio::task::spawn_blocking({
        let url = url.clone();
        let d = d.clone();
        move || {
            assert!(run(&["add", &url, "-d", &d]).contains("added task 1"));
            assert!(run(&["list"]).contains("queued"));
            run(&["run"]);
            run(&["list"])
        }
    })
    .await
    .unwrap();
    assert!(out.contains("completed"), "{out}");
    assert_eq!(sha_file(&dir.join("t.bin")), sha_expected(88, 300 * 1024));
    let _ = std::fs::remove_dir_all(&dir);
}
