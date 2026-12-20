//! Path resolution must be shared with the desktop app. Set variables only on
//! child processes and place every possible data directory under a fresh root.
use std::{fs, path::Path, process::Command};

fn add_task(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ydm"));
    cmd.current_dir(root)
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env("LOCALAPPDATA", root.join("local"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env_remove("YDM_DB")
        .env_remove("YDM_DATA_DIR")
        .args([
            "task",
            "add",
            "--paused",
            "https://example.test/fixture.bin",
        ]);
    cmd
}

#[test]
fn task_db_uses_native_directory_and_honors_both_overrides() {
    let root = std::env::temp_dir().join(format!("ydm-platform-db-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let native = match std::env::consts::OS {
        "macos" => root.join("Library/Application Support/YDM"),
        "windows" => root.join("local/YDM"),
        _ => root.join("data/YDM"),
    };
    let app = root.join("isolated app");
    let explicit = root.join("explicit.db");
    let add = |cmd: &mut Command, expected: &Path| {
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(expected.is_file(), "missing {}", expected.display());
    };
    add(&mut add_task(&root), &native.join("ydm.db"));
    add(
        add_task(&root).env("YDM_DATA_DIR", &app),
        &app.join("ydm.db"),
    );
    add(
        add_task(&root)
            .env("YDM_DATA_DIR", &app)
            .env("YDM_DB", &explicit),
        &explicit,
    );
    fs::remove_dir_all(root).unwrap();
}
