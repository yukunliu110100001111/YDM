//! Console video downloads should never replace existing output or scratch files.
#![cfg(unix)] // Uses an executable shell script as an ffmpeg stand-in.
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[tokio::test(flavor = "multi_thread")]
async fn media_cli_uses_free_number_for_default_filename() {
    let server = testserver::TestServer::spawn_local().await.unwrap();
    let dir = std::env::temp_dir().join(format!("ydm-media-cli-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let original = dir.join("master.mp4");
    let sibling = dir.join("master.merging.mp4");
    fs::write(&original, b"original video").unwrap();
    fs::write(&sibling, b"unrelated file").unwrap();
    let fake = dir.join("ffmpeg");
    fs::write(
        &fake,
        "#!/bin/sh\nfor out; do :; done\necho merged > \"$out\"\n",
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ydm"))
        .args([
            "video",
            &format!("{}/hls/master.m3u8?segments=1", server.url()),
        ])
        .arg("-d")
        .arg(&dir)
        .env("YDM_FFMPEG", fake)
        .env("NO_PROXY", "127.0.0.1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(original).unwrap(), b"original video");
    assert_eq!(fs::read(sibling).unwrap(), b"unrelated file");
    assert_eq!(fs::read(dir.join("master (1).mp4")).unwrap(), b"merged\n");
    fs::remove_dir_all(dir).unwrap();
}
