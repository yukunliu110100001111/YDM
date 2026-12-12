#![allow(dead_code)]

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use engine::{DownloadRequest, Engine, EngineConfig, Output, RetryPolicy};
use sha2::{Digest, Sha256};
use testserver::content;

pub fn engine() -> Engine {
    Engine::new(EngineConfig::default()).unwrap()
}

/// Fresh empty temp directory per test.
pub fn tempdir(tag: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!(
        "ydm-test-{}-{}-{}",
        std::process::id(),
        tag,
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn expected_sha(seed: u64, size: u64) -> Vec<u8> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut off = 0;
    while off < size {
        let n = (size - off).min(buf.len() as u64) as usize;
        content::fill(seed, off, &mut buf[..n]);
        h.update(&buf[..n]);
        off += n as u64;
    }
    h.finalize().to_vec()
}

/// SHA-256 of a file, streamed (never loads the file into memory).
pub fn file_sha(p: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut f = std::fs::File::open(p).unwrap();
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    h.finalize().to_vec()
}

pub fn fast_retry() -> RetryPolicy {
    RetryPolicy {
        max_retries: 50,
        initial_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(50),
    }
}

pub fn request(url: String, dir: &Path) -> DownloadRequest {
    let mut r = DownloadRequest::new(url, Output::Dir(dir.to_path_buf()));
    r.retry = fast_retry();
    r.min_segment = 64 * 1024;
    r
}
