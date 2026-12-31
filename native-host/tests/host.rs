//! Runs the real host binary against a fake app socket.

#[cfg(unix)]
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixListener;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::Command;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::thread;

#[cfg(unix)]
use native_host::framing::{read_message, write_message};

#[cfg(unix)]
fn tmpdir(name: &str) -> PathBuf {
    // Unix socket paths are limited to ~104 bytes: keep this short.
    let d = PathBuf::from(format!("/tmp/ydmh-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn host() -> Command {
    let mut host = Command::new(env!("CARGO_BIN_EXE_ydm-native-host"));
    host.env_remove("XDG_CONFIG_HOME");
    host
}

#[cfg(unix)]
fn frame(json: &str) -> Vec<u8> {
    let mut v = Vec::new();
    write_message(&mut v, json.as_bytes()).unwrap();
    v
}

#[cfg(unix)]
fn replies(mut out: &[u8]) -> Vec<serde_json::Value> {
    let mut v = Vec::new();
    while let Some(m) = read_message(&mut out).unwrap() {
        v.push(serde_json::from_slice(&m).unwrap());
    }
    v
}

#[cfg(unix)]
#[test]
fn forwards_messages_to_app_socket() {
    let dir = tmpdir("fwd");
    let sock = dir.join("s.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..4 {
            let (s, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line).unwrap();
            let req: serde_json::Value = serde_json::from_str(&line).unwrap();
            let reply = serde_json::json!({"ok": true, "v": 1, "echo": req["type"]});
            (&s).write_all(format!("{reply}\n").as_bytes()).unwrap();
            seen.push(req);
        }
        seen
    });

    let mut input = frame(r#"{"v":1,"type":"hello","ext_version":"0.1.0"}"#);
    input.extend(frame(
        r#"{"v":1,"type":"download","item":{"url":"https://a/b.zip","cookies":"x=1"}}"#,
    ));
    input.extend(frame(
        r#"{"v":1,"type":"take_over","request_id":"test-id","expires_at":1234,"item":{"url":"https://a/b.zip"}}"#,
    ));
    input.extend(frame(
        r#"{"v":1,"type":"capture_status","request_id":"test-id","cancel":true}"#,
    ));
    let mut child = host()
        .env("YDM_SOCKET", &sock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
    assert!(child.wait().unwrap().success());

    let r = replies(&out);
    assert_eq!(r.len(), 4);
    assert_eq!(r[0]["echo"], "hello");
    assert_eq!(r[1]["echo"], "download");
    assert_eq!(r[2]["echo"], "take_over");
    assert_eq!(r[3]["echo"], "capture_status");
    let seen = server.join().unwrap();
    assert_eq!(seen[1]["item"]["cookies"], "x=1");
    assert_eq!(seen[2]["request_id"], "test-id");
    assert_eq!(seen[3]["request_id"], "test-id");
    assert_eq!(seen[3]["cancel"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn launches_app_when_not_running() {
    let dir = tmpdir("launch");
    let sock = dir.join("s.sock");
    let marker = dir.join("launched");
    // The "app": a thread that only binds once the launch command has run.
    let (sock2, marker2) = (sock.clone(), marker.clone());
    let server = thread::spawn(move || {
        while !marker2.exists() {
            thread::sleep(std::time::Duration::from_millis(20));
        }
        let listener = UnixListener::bind(&sock2).unwrap();
        let (s, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&s).read_line(&mut line).unwrap();
        (&s).write_all(b"{\"ok\":true,\"v\":1}\n").unwrap();
    });
    let out = host()
        .env("YDM_SOCKET", &sock)
        .env("YDM_APP_COMMAND", format!("touch '{}'", marker.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin
                .take()
                .unwrap()
                .write_all(&frame(r#"{"v":1,"type":"get_rules"}"#))?;
            c.wait_with_output()
        })
        .unwrap();
    server.join().unwrap();
    let r = replies(&out.stdout);
    assert_eq!(r[0]["ok"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn reports_app_unavailable() {
    let dir = tmpdir("down");
    let out = host()
        .env("YDM_SOCKET", dir.join("none.sock"))
        .env("YDM_APP_COMMAND", "true")
        .env("YDM_LAUNCH_TIMEOUT_MS", "300")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin
                .take()
                .unwrap()
                .write_all(&frame(r#"{"v":1,"type":"hello"}"#))?;
            c.wait_with_output()
        })
        .unwrap();
    assert!(out.status.success());
    let r = replies(&out.stdout);
    assert_eq!(r[0]["ok"], false);
    assert_eq!(r[0]["code"], "app_unavailable");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn install_and_check_commands() {
    let home = tmpdir("home");
    let chrome = native_host::install::BROWSERS[0];
    std::fs::create_dir_all(home.join(chrome.profile_dir)).unwrap();
    let out = host().env("HOME", &home).arg("--install").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(chrome.manifest_path(&home).is_file());
    let out = host().env("HOME", &home).arg("--check").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains(": ok"));
    let out = host()
        .env("HOME", &home)
        .arg("--uninstall")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!chrome.manifest_path(&home).exists());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn version_never_needs_a_browser_profile() {
    let result = host().arg("--version").output().unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("ydm-native-host"));
}

#[cfg(target_os = "linux")]
#[test]
fn xdg_browser_profiles_are_used_only_for_chromium_browsers() {
    let home = tmpdir("xdg");
    let config = home.join("custom_config");
    std::fs::create_dir_all(config.join("vivaldi")).unwrap();
    std::fs::create_dir_all(home.join(".mozilla")).unwrap();
    let output = host()
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &config)
        .arg("--install")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        config
            .join("vivaldi/NativeMessagingHosts/app.ydm.host.json")
            .is_file()
    );
    assert!(
        home.join(".mozilla/native-messaging-hosts/app.ydm.host.json")
            .is_file()
    );
    assert!(!home.join(".config").exists());
    std::fs::remove_dir_all(home).unwrap();
}
