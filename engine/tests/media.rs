//! HLS downloads against the testserver's synthetic streams.
//!
//! A stand-in "ffmpeg" (a shell script that concatenates its inputs) makes
//! the merged output a pure function of the downloaded tracks, so results
//! are compared by SHA-256. `real_ffmpeg_*` uses the real ffmpeg on real
//! media (skipped when ffmpeg is missing, unless `YDM_REQUIRE_FFMPEG=1`).

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use common::file_sha;
use common::{engine, fast_retry, tempdir};
use engine::media::{self, MediaKind, MediaRequest};
use engine::{CancelToken, Error, Progress};
#[cfg(unix)]
use sha2::{Digest, Sha256};
use testserver::TestServer;
#[cfg(unix)]
use testserver::media as tsm;

#[cfg(unix)]
const SEG: u64 = 32 * 1024;

#[cfg(unix)]
fn fake_ffmpeg(dir: &Path) -> PathBuf {
    let p = dir.join("fake-ffmpeg");
    std::fs::write(
        &p,
        "#!/bin/sh\n# test stand-in: concatenate all -i inputs into the last argument\n\
         if [ \"$1\" = -version ]; then echo 'ffmpeg version fake'; exit 0; fi\n\
         for out; do :; done\n\
         : > \"$out\"\n\
         while [ $# -gt 0 ]; do if [ \"$1\" = -i ]; then cat \"$2\" >> \"$out\"; shift 2; else shift; fi; done\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(unix)]
fn sha(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().to_vec()
}

fn request(url: String, dir: &Path) -> MediaRequest {
    let mut r = MediaRequest::new(url, MediaKind::Hls, dir.join("video.mp4"));
    #[cfg(unix)]
    let tool = fake_ffmpeg(dir);
    // The portable tests stop before invocation. Tests that need the shell
    // stand-in to merge files run on Unix, real ffmpeg runs on both.
    #[cfg(windows)]
    let tool = std::env::current_exe().unwrap();
    r.ffmpeg = Some(tool);
    r.retry = fast_retry();
    r.connections = 4;
    r
}

async fn run(req: &MediaRequest) -> (Result<PathBuf, Error>, engine::ProgressSnapshot) {
    let progress = Progress::new();
    let r = media::download_media(&engine(), req, progress.clone(), CancelToken::new()).await;
    (r, progress.snapshot())
}

// Leave fully fetched parts behind, as happens when merging fails or there is
// no room for the final file. The next request must prove they still match.
#[cfg(unix)]
async fn fail_merge(req: &MediaRequest) {
    let mut fail = req.clone();
    fail.ffmpeg = Some(PathBuf::from("/usr/bin/false"));
    let (result, progress) = run(&fail).await;
    assert!(matches!(result, Err(Error::Tool(_))), "{result:?}");
    assert!(progress.parts_done > 0);
    assert_eq!(progress.parts_done, progress.parts_total);
}

#[cfg(unix)]
#[tokio::test]
async fn media_other_source_never_reuses_previous_parts() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("media-new-source");
    let url = |seed| {
        format!(
            "{}/hls/master.m3u8?seed={seed}&segments=3&seg_size=32K&map=1",
            srv.url()
        )
    };
    let mut req = request(url(1), &dir);
    fail_merge(&req).await;
    req.url = url(2);
    let (out, _) = run(&req).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[tsm::expected_track(2, "v1", 3, SEG, true)])
    );
}

#[cfg(unix)]
#[tokio::test]
async fn media_same_url_new_playlist_rechecks_cache() {
    let src = tempdir("media-playlists");
    let index = src.join("alias.m3u8");
    let srv = TestServer::spawn_local_with_static(src).await.unwrap();
    let dir = tempdir("media-stale");
    let req = request(format!("{}/static/alias.m3u8", srv.url()), &dir);
    let playlist = |variant| {
        format!(
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=200000\n/hls/{variant}/index.m3u8?seed=9&segments=3&seg_size=32K\n"
        )
    };
    std::fs::write(&index, playlist("v0")).unwrap();
    fail_merge(&req).await;
    std::fs::write(&index, playlist("v1")).unwrap();
    let (out, _) = run(&req).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[tsm::expected_track(9, "v1", 3, SEG, false)])
    );
}

#[cfg(unix)]
#[tokio::test]
async fn media_same_manifest_new_dash_quality_invalidates_all_parts() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("media-dash-quality");
    let mut req = request(
        format!(
            "{}/dash/manifest.mpd?seed=4&segments=3&seg_size=32K",
            srv.url()
        ),
        &dir,
    );
    req.kind = MediaKind::Dash;
    req.video = Some("v0".to_string());
    fail_merge(&req).await;
    req.video = Some("v1".to_string());
    let (out, _) = run(&req).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[tsm::expected_track(4, "v1", 3, SEG, true)])
    );
}

#[cfg(unix)]
#[tokio::test]
async fn media_same_length_damaged_part_is_refetched() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("media-damaged");
    let req = request(
        format!(
            "{}/hls/v0/index.m3u8?seed=7&segments=3&seg_size=32K",
            srv.url()
        ),
        &dir,
    );
    fail_merge(&req).await;
    let damaged = std::fs::read_dir(media::work_dir(&req.output))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "part"))
        .unwrap();
    std::fs::write(damaged, vec![0; SEG as usize]).unwrap();
    let (out, _) = run(&req).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[tsm::expected_track(7, "v0", 3, SEG, false)])
    );
}

#[cfg(unix)]
#[tokio::test]
async fn media_merge_preserves_unrelated_sibling_and_existing_output() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("media-no-clobber");
    let req = request(format!("{}/hls/v0/index.m3u8?segments=2", srv.url()), &dir);
    let sibling = dir.join("video.merging.mp4");
    std::fs::write(&sibling, b"unrelated").unwrap();
    let out = run(&req).await.0.unwrap();
    assert_eq!(std::fs::read(sibling).unwrap(), b"unrelated");
    std::fs::write(&out, b"original").unwrap();
    assert!(run(&req).await.0.is_err());
    // Also cover a collision after the initial existence check.
    let input = dir.join("video.ts");
    std::fs::write(&input, b"new").unwrap();
    let conflict = media::ffmpeg::merge(req.ffmpeg.as_deref().unwrap(), &[input], &out).await;
    assert!(matches!(conflict,Err(Error::Io(e)) if e.kind()==std::io::ErrorKind::AlreadyExists));
    assert_eq!(std::fs::read(&out).unwrap(), b"original");
}

#[tokio::test]
async fn media_preserves_unowned_work_directory() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("media-foreign");
    let req = request(format!("{}/hls/v0/index.m3u8?segments=2", srv.url()), &dir);
    let work = media::work_dir(&req.output);
    std::fs::create_dir(&work).unwrap();
    let unrelated = work.join("video-000000.part");
    std::fs::write(&unrelated, b"unrelated").unwrap();
    let _ = run(&req).await;
    assert_eq!(std::fs::read(unrelated).unwrap(), b"unrelated");
}

#[tokio::test]
async fn media_redirect_resolves_relative_urls_against_final_location() {
    let srv = TestServer::spawn_local().await.unwrap();
    let url = format!("{}/redirect/0/hls/master.m3u8", srv.url());
    let info = media::inspect(&engine(), &url, MediaKind::Hls, &[])
        .await
        .unwrap();
    assert_eq!(info.video[0].id, format!("{}/hls/v1/index.m3u8", srv.url()));
}

#[cfg(unix)]
#[tokio::test]
async fn media_cleanup_only_discards_its_own_idle_workspace() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("media-owner");
    let mut req = request(format!("{}/hls/v0/index.m3u8?segments=2", srv.url()), &dir);
    let id = engine::TaskId(123);
    req.task_id = Some(id);
    fail_merge(&req).await;
    let work = media::work_dir(&req.output);
    media::cleanup_work_dir(&req.output, engine::TaskId(456)).unwrap();
    assert!(work.is_dir());
    req.task_id = None;
    assert!(matches!(run(&req).await.0, Err(Error::State(_))));
    assert!(!req.output.exists());
    media::cleanup_work_dir(&req.output, id).unwrap();
    assert!(!work.exists());
}

#[tokio::test]
async fn media_very_low_rate_does_not_block_cancel_or_unlock_early() {
    use tokio::time::{sleep, timeout};
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("media-low-rate");
    let mut req = request(format!("{}/hls/v0/index.m3u8?segments=2", srv.url()), &dir);
    let id = engine::TaskId(42);
    req.task_id = Some(id);
    req.rate_limit = Some(engine::RateLimiter::new(1));
    let cancel = CancelToken::new();
    let progress = Progress::new();
    let download = {
        let req = req.clone();
        let progress = progress.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { media::download_media(&engine(), &req, progress, cancel).await })
    };
    timeout(Duration::from_secs(8), async {
        while progress.snapshot().active_connections == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        media::cleanup_work_dir(&req.output, id),
        Err(Error::TargetBusy(_))
    ));
    cancel.cancel();
    let result = timeout(Duration::from_secs(2), download)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(Error::Cancelled)));
    media::cleanup_work_dir(&req.output, id).unwrap();
    assert!(!media::work_dir(&req.output).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn hls_best_quality_with_separate_audio() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("hls-best");
    let url = format!(
        "{}/hls/master.m3u8?seed=3&segments=6&seg_size=32K&audio=1",
        srv.url()
    );
    let req = request(url.clone(), &dir);

    let info = media::inspect(&engine(), &url, MediaKind::Hls, &[])
        .await
        .unwrap();
    assert_eq!(info.video.len(), 2);
    assert_eq!(info.video[0].height, Some(720), "best first");
    assert_eq!(info.audio.len(), 1);
    assert_eq!(info.audio[0].language.as_deref(), Some("en"));

    let (out, snap) = run(&req).await;
    let out = out.unwrap();
    let want = sha(&[
        tsm::expected_track(3, "v1", 6, SEG, false),
        tsm::expected_track(3, "a0", 6, SEG, false),
    ]);
    assert_eq!(file_sha(&out), want);
    assert_eq!((snap.parts_done, snap.parts_total), (12, 12));
    assert!(!media::work_dir(&out).exists(), "work dir cleaned up");
}

#[cfg(unix)]
#[tokio::test]
async fn hls_selected_quality_and_init_section() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("hls-pick");
    let url = format!(
        "{}/hls/master.m3u8?seed=4&segments=3&seg_size=32K&map=1",
        srv.url()
    );
    let info = media::inspect(&engine(), &url, MediaKind::Hls, &[])
        .await
        .unwrap();
    let low = info.video.iter().find(|v| v.height == Some(360)).unwrap();
    let mut req = request(url, &dir);
    req.video = Some(low.id.clone());
    let (out, _) = run(&req).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[tsm::expected_track(4, "v0", 3, SEG, true)])
    );
}

#[cfg(unix)]
#[tokio::test]
async fn hls_media_playlist_with_byte_ranges() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("hls-br");
    let url = format!(
        "{}/hls/v0/index.m3u8?seed=5&segments=7&seg_size=32K&br=1",
        srv.url()
    );
    let (out, snap) = run(&request(url, &dir)).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[tsm::expected_track(5, "v0", 7, SEG, false)])
    );
    assert_eq!(snap.parts_total, 7);
}

#[cfg(unix)]
#[tokio::test]
async fn hls_failed_segment_is_retried() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("hls-retry");
    let url = format!(
        "{}/hls/v1/index.m3u8?seed=6&segments=5&seg_size=32K&fail_seg=2&fail=2",
        srv.url()
    );
    let (out, _) = run(&request(url, &dir)).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[tsm::expected_track(6, "v1", 5, SEG, false)])
    );
}

#[cfg(unix)]
#[tokio::test]
async fn hls_aes128_segments_are_decrypted() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("hls-aes");
    // 32K + 0 is block aligned; use an odd size too so padding matters.
    for (seed, seg_size) in [(7u64, 32 * 1024u64), (8, 1000)] {
        let url = format!(
            "{}/hls/v0/index.m3u8?seed={seed}&segments=4&seg_size={seg_size}&aes=1",
            srv.url()
        );
        let mut req = request(url, &dir);
        req.output = dir.join(format!("aes-{seed}.mp4"));
        let (out, _) = run(&req).await;
        assert_eq!(
            file_sha(&out.unwrap()),
            sha(&[tsm::expected_track(seed, "v0", 4, seg_size, false)]),
            "seg_size {seg_size}"
        );
    }
}

#[tokio::test]
async fn hls_drm_and_live_are_refused() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("hls-drm");
    let url = format!("{}/hls/master.m3u8?seed=9&drm=1", srv.url());
    let (r, snap) = run(&request(url.clone(), &dir)).await;
    assert!(matches!(r, Err(Error::Drm(_))), "{r:?}");
    assert_eq!(snap.downloaded, 0);
    let inspect = media::inspect(
        &engine(),
        &format!("{}/hls/v0/index.m3u8?drm=1", srv.url()),
        MediaKind::Hls,
        &[],
    )
    .await;
    assert!(matches!(inspect, Err(Error::Drm(_))));
    assert!(!Error::Drm(String::new()).is_retryable());

    let url = format!("{}/hls/v0/index.m3u8?live=1", srv.url());
    let (r, _) = run(&request(url, &dir)).await;
    assert!(
        matches!(r, Err(Error::Media(ref m)) if m.contains("live")),
        "{r:?}"
    );
}

#[tokio::test]
async fn missing_ffmpeg_fails_before_downloading() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("hls-noff");
    let url = format!("{}/hls/v0/index.m3u8?seed=10", srv.url());
    let mut req = request(url, &dir);
    req.ffmpeg = Some(dir.join("no-such-ffmpeg"));
    if std::env::var_os("YDM_FFMPEG").is_some() {
        return; // the env override wins over the request
    }
    let (r, snap) = run(&req).await;
    let hint = if cfg!(target_os = "macos") {
        "brew install ffmpeg"
    } else {
        "Add ffmpeg to PATH"
    };
    assert!(
        matches!(r, Err(Error::Tool(ref m)) if m.contains(hint)),
        "{r:?}"
    );
    assert_eq!(snap.downloaded, 0);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hls_pause_and_resume_keeps_finished_segments() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("hls-resume");
    let url = format!(
        "{}/hls/v1/index.m3u8?seed=11&segments=8&seg_size=32K&rate=64K",
        srv.url()
    );
    let mut req = request(url, &dir);
    req.connections = 2;
    let progress = Progress::new();
    let cancel = CancelToken::new();
    let e = engine();
    let task = {
        let (req, progress, cancel, e) = (req.clone(), progress.clone(), cancel.clone(), e.clone());
        tokio::spawn(async move { media::download_media(&e, &req, progress, cancel).await })
    };
    // Each segment takes ~0.5 s at 64K/s; let a few finish.
    let start = std::time::Instant::now();
    while progress.snapshot().parts_done < 3 {
        assert!(start.elapsed() < Duration::from_secs(20), "no progress");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    cancel.cancel();
    assert!(matches!(task.await.unwrap(), Err(Error::Cancelled)));
    let done_before = std::fs::read_dir(media::work_dir(&req.output))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "part")
        })
        .count();
    assert!(done_before >= 3, "finished parts kept: {done_before}");
    assert!(
        !std::fs::read_dir(media::work_dir(&req.output))
            .unwrap()
            .any(|e| e.unwrap().path().extension().is_some_and(|x| x == "tmp")),
        "partial segments removed"
    );

    let hits_before: u64 = reqwest::get(format!("{}/stats?key=hls-seg", srv.url()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    req.rate_limit = None;
    let progress2 = Progress::new();
    let out = media::download_media(&e, &req, progress2.clone(), CancelToken::new())
        .await
        .unwrap();
    assert_eq!(
        file_sha(&out),
        sha(&[tsm::expected_track(11, "v1", 8, SEG, false)])
    );
    let hits_after: u64 = reqwest::get(format!("{}/stats?key=hls-seg", srv.url()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        hits_after - hits_before,
        8 - done_before as u64,
        "only missing segments fetched again"
    );
}

/// Real ffmpeg on real media: generate a short HLS stream with ffmpeg,
/// serve it, download it, check the result is a valid MP4 of the right length.
#[tokio::test]
async fn real_ffmpeg_merges_hls_into_mp4() {
    let Some(ffmpeg) = media::ffmpeg::find_ffmpeg(None) else {
        assert!(
            std::env::var("YDM_REQUIRE_FFMPEG").is_err(),
            "ffmpeg required but not found"
        );
        eprintln!("skipping: ffmpeg not installed");
        return;
    };
    let src = tempdir("hls-real-src");
    let status = std::process::Command::new(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=4:size=320x240:rate=25")
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "25",
            "-c:a",
            "aac",
        ])
        .args(["-f", "hls", "-hls_time", "1", "-hls_playlist_type", "vod"])
        .arg(src.join("index.m3u8"))
        .status()
        .unwrap();
    assert!(status.success());
    let srv = TestServer::spawn_local_with_static(src.clone())
        .await
        .unwrap();
    let dir = tempdir("hls-real");
    let mut req = MediaRequest::new(
        format!("{}/static/index.m3u8", srv.url()),
        MediaKind::Hls,
        dir.join("real.mp4"),
    );
    req.ffmpeg = Some(ffmpeg);
    let out = media::download_media(&engine(), &req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    let probe = std::process::Command::new(
        media::ffmpeg::find_tool("ffprobe", None).expect("ffprobe next to ffmpeg"),
    )
    .args([
        "-v",
        "error",
        "-show_entries",
        "format=duration:stream=codec_type",
        "-of",
        "csv=p=0",
    ])
    .arg(&out)
    .output()
    .unwrap();
    let text = String::from_utf8_lossy(&probe.stdout);
    assert!(text.contains("video") && text.contains("audio"), "{text}");
    let duration: f64 = text
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .next()
        .unwrap();
    assert!((duration - 4.0).abs() < 0.5, "duration {duration}");
}

#[cfg(unix)]
#[tokio::test]
async fn manager_runs_video_tasks_and_expired_links_need_refresh() {
    use engine::manager::Db;
    use engine::{Manager, ManagerConfig, MediaSpec, NewTask, TaskStatus};
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("hls-mgr");
    let cfg = ManagerConfig {
        retry: fast_retry(),
        ..ManagerConfig::default()
    };
    let m = Manager::with_db(Db::open_in_memory().unwrap(), engine(), cfg).unwrap();
    m.set_ffmpeg(Some(fake_ffmpeg(&dir)));

    let mut nt = NewTask::new(
        format!(
            "{}/hls/master.m3u8?seed=12&segments=4&seg_size=32K&audio=1",
            srv.url()
        ),
        &dir,
    );
    nt.media = Some(MediaSpec {
        kind: MediaKind::Hls,
        video: None,
        audio: None,
    });
    nt.file_name = Some("My Clip.m3u8".into());
    let id = m.add(nt).unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
    assert_eq!(t.category, "video");
    assert_eq!(t.target, Some(dir.join("My Clip.mp4")));
    assert_eq!(
        file_sha(&dir.join("My Clip.mp4")),
        sha(&[
            tsm::expected_track(12, "v1", 4, SEG, false),
            tsm::expected_track(12, "a0", 4, SEG, false),
        ])
    );
    assert!(t.media.is_some());

    // The server starts answering 403 after 2 more segments: link expired.
    let mut nt = NewTask::new(
        format!(
            "{}/hls/v0/index.m3u8?seed=13&segments=6&seg_size=32K&expire=10",
            srv.url()
        ),
        &dir,
    );
    nt.connections = 1;
    nt.media = Some(MediaSpec {
        kind: MediaKind::Hls,
        video: None,
        audio: None,
    });
    let id = m.add(nt).unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::NeedsRefresh, "{:?}", t.error);
    let target = t.target.clone().unwrap();
    assert!(media::work_dir(&target).exists());
    // A fresh link continues with the segments already on disk.
    m.refresh_url(
        id,
        &format!(
            "{}/hls/v0/index.m3u8?seed=13&segments=6&seg_size=32K",
            srv.url()
        ),
    )
    .await
    .unwrap();
    m.wait_idle().await.unwrap();
    let t = m.task(id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Completed, "{:?}", t.error);
    assert_eq!(
        file_sha(&target),
        sha(&[tsm::expected_track(13, "v0", 6, SEG, false)])
    );
    m.remove(id, true).await.unwrap();
    assert!(!target.exists(), "completed file deleted with the task");
}

/// Stand-in yt-dlp: records its arguments and prints a canned `-J` result.
#[cfg(unix)]
fn fake_ytdlp(dir: &Path, json: &str) -> PathBuf {
    let info = dir.join("info.json");
    std::fs::write(&info, json).unwrap();
    let p = dir.join("fake-yt-dlp");
    std::fs::write(
        &p,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do echo \"$a\"; done > '{}'\ncat '{}'\n",
            dir.join("args.txt").display(),
            info.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(unix)]
#[tokio::test]
async fn ytdlp_page_downloads_best_video_and_audio() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("ytdlp");
    let u = srv.url();
    let json = format!(
        r#"{{"title":"Page Video","formats":[
        {{"format_id":"low","url":"{u}/file?size=200K&seed=31","protocol":"https","ext":"mp4","vcodec":"avc1","acodec":"mp4a","height":360,"tbr":500}},
        {{"format_id":"hi","url":"{u}/file?size=1M&seed=32","protocol":"https","ext":"mp4","vcodec":"avc1","acodec":"none","height":1080,"tbr":4000,"http_headers":{{"Referer":"https://page/"}}}},
        {{"format_id":"aud","url":"{u}/file?size=300K&seed=33","protocol":"https","ext":"m4a","vcodec":"none","acodec":"mp4a","tbr":128}},
        {{"format_id":"hls","url":"{u}/hls/v0/index.m3u8?seed=34&segments=3&seg_size=32K","protocol":"m3u8_native","vcodec":"avc1","acodec":"mp4a","height":480,"tbr":900}}
    ]}}"#
    );
    let yt = fake_ytdlp(&dir, &json);
    let page = "https://video.example/watch?v=1";

    let info = media::inspect_with(
        &engine(),
        page,
        MediaKind::Ytdlp,
        &[("Cookie".into(), "s=1".into())],
        Some(&yt),
    )
    .await
    .unwrap();
    assert_eq!(info.title.as_deref(), Some("Page Video"));
    assert_eq!(info.video[0].id, "hi");
    assert_eq!(info.audio[0].id, "aud");
    let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
    assert!(
        args.contains("Cookie:s=1") && args.trim_end().ends_with(page),
        "{args}"
    );

    let mut req = request(page.to_string(), &dir);
    req.kind = MediaKind::Ytdlp;
    req.ytdlp = Some(yt.clone());
    let (out, _) = run(&req).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[
            testserver::content::bytes(32, 0, 1 << 20),
            testserver::content::bytes(33, 0, 300 << 10),
        ])
    );

    // An HLS format goes through the segment downloader.
    let mut req = request(page.to_string(), &dir);
    req.kind = MediaKind::Ytdlp;
    req.ytdlp = Some(yt);
    req.video = Some("hls".into());
    req.output = dir.join("hls.mp4");
    let (out, _) = run(&req).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[tsm::expected_track(34, "v0", 3, SEG, false)])
    );
}

#[cfg(unix)]
#[tokio::test]
async fn ytdlp_drm_and_missing_tool() {
    let dir = tempdir("ytdlp-drm");
    let yt = fake_ytdlp(
        &dir,
        r#"{"formats":[{"format_id":"a","url":"https://h/a","has_drm":true}]}"#,
    );
    let r = media::inspect_with(&engine(), "https://h/p", MediaKind::Ytdlp, &[], Some(&yt)).await;
    assert!(matches!(r, Err(Error::Drm(_))), "{r:?}");
    if std::env::var_os("YDM_YTDLP").is_none() {
        let r = media::inspect_with(
            &engine(),
            "https://h/p",
            MediaKind::Ytdlp,
            &[],
            Some(&dir.join("none")),
        )
        .await;
        assert!(matches!(r, Err(Error::Tool(_))), "{r:?}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn dash_all_segment_addressing_modes() {
    let srv = TestServer::spawn_local().await.unwrap();
    let dir = tempdir("dash");
    for (seed, mode, map) in [
        (40u64, "template", true),
        (41, "timeline", true),
        (42, "list", true),
        (43, "base", false),
    ] {
        let url = format!(
            "{}/dash/manifest.mpd?seed={seed}&segments=4&seg_size=32K&audio=1&mode={mode}",
            srv.url()
        );
        let info = media::inspect(&engine(), &url, MediaKind::Dash, &[])
            .await
            .unwrap();
        assert_eq!(info.video.len(), 2, "{mode}");
        assert_eq!(info.video[0].height, Some(720), "{mode}: best first");
        assert_eq!(info.audio.len(), 1, "{mode}");
        assert_eq!(info.duration, Some(8.0));

        let mut req = request(url, &dir);
        req.kind = MediaKind::Dash;
        req.output = dir.join(format!("{mode}.mp4"));
        let (out, _) = run(&req).await;
        assert_eq!(
            file_sha(&out.unwrap()),
            sha(&[
                tsm::expected_track(seed, "v1", 4, SEG, map),
                tsm::expected_track(seed, "a0", 4, SEG, map),
            ]),
            "{mode}"
        );
    }

    // Pick the low quality explicitly.
    let url = format!(
        "{}/dash/manifest.mpd?seed=44&segments=3&seg_size=32K",
        srv.url()
    );
    let mut req = request(url, &dir);
    req.kind = MediaKind::Dash;
    req.video = Some("v0".into());
    req.output = dir.join("low.mp4");
    let (out, _) = run(&req).await;
    assert_eq!(
        file_sha(&out.unwrap()),
        sha(&[tsm::expected_track(44, "v0", 3, SEG, true)])
    );

    // DRM-only video: refused.
    let url = format!("{}/dash/manifest.mpd?drm=1", srv.url());
    let r = media::inspect(&engine(), &url, MediaKind::Dash, &[]).await;
    assert!(matches!(r, Err(Error::Drm(_))), "{r:?}");
}

/// Real ffmpeg-made DASH (separate video and audio adaptation sets).
#[tokio::test]
async fn real_ffmpeg_merges_dash_into_mp4() {
    let Some(ffmpeg) = media::ffmpeg::find_ffmpeg(None) else {
        assert!(
            std::env::var("YDM_REQUIRE_FFMPEG").is_err(),
            "ffmpeg required but not found"
        );
        eprintln!("skipping: ffmpeg not installed");
        return;
    };
    let src = tempdir("dash-real-src");
    let status = std::process::Command::new(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=4:size=320x240:rate=25")
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "25",
            "-c:a",
            "aac",
        ])
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-f",
            "dash",
            "-seg_duration",
            "1",
        ])
        .arg(src.join("manifest.mpd"))
        .status()
        .unwrap();
    assert!(status.success());
    let srv = TestServer::spawn_local_with_static(src).await.unwrap();
    let dir = tempdir("dash-real");
    let url = format!("{}/static/manifest.mpd", srv.url());
    let info = media::inspect(&engine(), &url, MediaKind::Dash, &[])
        .await
        .unwrap();
    assert_eq!((info.video.len(), info.audio.len()), (1, 1));
    let mut req = MediaRequest::new(url, MediaKind::Dash, dir.join("real.mp4"));
    req.ffmpeg = Some(ffmpeg);
    let out = media::download_media(&engine(), &req, Progress::new(), CancelToken::new())
        .await
        .unwrap();
    let probe = std::process::Command::new(media::ffmpeg::find_tool("ffprobe", None).unwrap())
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_type",
            "-of",
            "csv=p=0",
        ])
        .arg(&out)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&probe.stdout);
    assert!(text.contains("video") && text.contains("audio"), "{text}");
    let duration: f64 = text
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .next()
        .unwrap();
    assert!((duration - 4.0).abs() < 0.5, "duration {duration}");
}

// Keep the playlist stable while the backing object changes mid-transfer or
// between retries. This also exercises range validation across EXT-X-MAP.
#[cfg(unix)]
mod changing_media {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    async fn fixture() -> (String, Arc<AtomicBool>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let changed = Arc::new(AtomicBool::new(false));
        let blue = changed.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    continue;
                }
                let path = line.split_whitespace().nth(1).unwrap().to_owned();
                let mut second = false;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    second |= line.to_lowercase().contains("range: bytes=4-7");
                }
                let (status, body) = if let Some(mode) = path.strip_suffix(".m3u8") {
                    let parts = match mode {
                        "/empty" | "/nocontent" | "/partial" => format!("#EXTINF:1,\n{mode}"),
                        "/single" => "#EXTINF:1,\n#EXT-X-BYTERANGE:4@0\n/aliases".into(),
                        "/aliases" | "/aliases-mixed" | "/aliases-ok" => format!(
                            "#EXTINF:1,\n#EXT-X-BYTERANGE:4@0\n{mode}/first\n#EXTINF:1,\n#EXT-X-BYTERANGE:4@4\n{mode}/last"
                        ),
                        "/key" => "#EXT-X-KEY:METHOD=AES-128,URI=\"/oversized\"\n#EXTINF:1,\n/data".into(),
                        "/init" => "#EXT-X-MAP:URI=\"/mixed\",BYTERANGE=\"4@0\"\n#EXTINF:1,\n#EXT-X-BYTERANGE:4@4\n/mixed".into(),
                        _ => format!("#EXTINF:1,\n#EXT-X-BYTERANGE:4@0\n{mode}\n#EXTINF:1,\n#EXT-X-BYTERANGE:4@4\n{mode}"),
                    };
                    (
                        "200 OK".into(),
                        format!("#EXTM3U\n{parts}\n#EXT-X-ENDLIST\n"),
                    )
                } else if let Some((mode, name)) = path.rsplit_once('/')
                    && mode.starts_with("/aliases")
                {
                    (
                        format!("302 Found\r\nLocation: {mode}#{name}"),
                        String::new(),
                    )
                } else if path == "/redirect" && second {
                    ("302 Found\r\nLocation: /other".into(), String::new())
                } else if path == "/empty" {
                    ("200 OK".into(), String::new())
                } else if path == "/nocontent" {
                    ("204 No Content".into(), String::new())
                } else if path == "/partial" {
                    (
                        "206 Partial Content\r\nContent-Range: bytes 0-3/8".into(),
                        "abcd".into(),
                    )
                } else if path == "/oversized" {
                    ("200 OK".into(), "x".repeat(17))
                } else {
                    let is_blue = blue.load(Ordering::Acquire)
                        || matches!(path.as_str(), "/mixed" | "/aliases" | "/aliases-mixed")
                            && second;
                    let tag = if path == "/weak" {
                        "W/\"v1\""
                    } else if is_blue {
                        "\"blue\""
                    } else {
                        "\"red\""
                    };
                    let bytes = if second { "4-7" } else { "0-3" };
                    let total = if path == "/size" && second { 9 } else { 8 };
                    let body = if is_blue { "BBBB" } else { "RRRR" };
                    let validator = if path == "/aliases" || path == "/aliases-mixed" && !second {
                        String::new()
                    } else {
                        format!("\r\nETag: {tag}")
                    };
                    (
                        format!(
                            "206 Partial Content{validator}\r\nContent-Range: bytes {bytes}/{total}"
                        ),
                        body.into(),
                    )
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        (base, changed)
    }

    #[tokio::test]
    async fn media_refuses_inconsistent_ranges_and_missing_segments() {
        let (base, _) = fixture().await;
        for case in [
            "mixed",
            "init",
            "size",
            "redirect",
            "weak",
            "empty",
            "nocontent",
            "partial",
            "key",
        ] {
            let dir = tempdir(case);
            let mut req = request(format!("{base}/{case}.m3u8"), &dir);
            req.retry.max_retries = 0;
            let result = run(&req).await.0;
            match case {
                "mixed" | "init" | "size" | "redirect" => assert!(
                    matches!(result, Err(Error::RemoteChanged)),
                    "{case}: {result:?}"
                ),
                "weak" | "key" => {
                    assert!(matches!(result, Err(Error::Media(_))), "{case}: {result:?}")
                }
                "empty" => assert!(
                    matches!(result, Err(Error::InvalidResponse(_))),
                    "{case}: {result:?}"
                ),
                _ => assert!(
                    matches!(result, Err(Error::Http { .. })),
                    "{case}: {result:?}"
                ),
            }
            assert!(!req.output.exists(), "{case}");
        }
    }

    #[tokio::test]
    async fn media_ranges_check_the_shared_redirect_destination() {
        let (base, _) = fixture().await;
        for case in ["aliases", "aliases-mixed", "aliases-ok", "single"] {
            let dir = tempdir(case);
            let req = request(format!("{base}/{case}.m3u8"), &dir);
            let result = run(&req).await.0;
            match case {
                "aliases" | "aliases-mixed" => {
                    assert!(matches!(result, Err(Error::Media(_))), "{case}: {result:?}");
                    assert!(!req.output.exists());
                }
                "aliases-ok" => assert_eq!(std::fs::read(result.unwrap()).unwrap(), b"RRRRRRRR"),
                _ => assert_eq!(std::fs::read(result.unwrap()).unwrap(), b"RRRR"),
            }
        }
    }

    #[tokio::test]
    async fn media_resume_revalidates_object_even_if_playlist_is_identical() {
        let (base, changed) = fixture().await;
        let dir = tempdir("media-range-resume");
        let mut req = request(format!("{base}/resume.m3u8"), &dir);
        req.connections = 1;
        fail_merge(&req).await;
        changed.store(true, Ordering::Release);
        let out = run(&req).await.0.unwrap();
        assert_eq!(std::fs::read(out).unwrap(), b"BBBBBBBB");
    }

    #[tokio::test]
    async fn media_merge_can_be_cancelled_before_publication() {
        use tokio::time::{sleep, timeout};
        let server = TestServer::spawn_local().await.unwrap();
        let dir = tempdir("media-stop-merge");
        let req = request(
            format!("{}/hls/v0/index.m3u8?segments=1", server.url()),
            &dir,
        );
        let tool = req.ffmpeg.clone().unwrap();
        let ready = dir.join("ready");
        std::fs::write(
            &tool,
            r#"#!/bin/sh
for out; do :; done
echo pending > "$out"
touch "${0%/*}/ready"
exec sleep 10
"#,
        )
        .unwrap();
        let cancel = CancelToken::new();
        let job = {
            let cancel = cancel.clone();
            let req = req.clone();
            tokio::spawn(async move {
                media::download_media(&engine(), &req, Progress::new(), cancel).await
            })
        };
        timeout(Duration::from_secs(6), async {
            while !ready.exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        cancel.cancel();
        let result = timeout(Duration::from_secs(2), job).await.unwrap().unwrap();
        assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
        assert!(!req.output.exists());
        assert!(
            !std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .any(|f| f.file_name().to_string_lossy().starts_with(".ydm-merge-"))
        );
        assert!(
            run(&MediaRequest {
                ffmpeg: Some(fake_ffmpeg(&dir)),
                ..req
            })
            .await
            .0
            .is_ok()
        );
    }
}
