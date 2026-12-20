//! YDM native messaging host (SPEC §5.2).
//!
//! Started by the browser with stdin/stdout connected to the extension. Each
//! framed message is forwarded unchanged as one line to the YDM app's Unix
//! socket or Windows named pipe. The host frames each reply for the browser.
//! If the app is not running it is launched in the background.
//!
//! Manual use:
//!
//! ```text
//! ydm-native-host --install     # write/repair browser manifests
//! ydm-native-host --check       # show manifest status
//! ydm-native-host --uninstall   # remove manifests
//! ```

#[cfg(windows)]
use std::fs::File as Stream;
use std::io::{self, BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream as Stream;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use native_host::framing::{read_message, write_message};
use native_host::protocol::{Response, socket_path};
use native_host::{PROTOCOL_VERSION, install};

/// Total time to wait for the app's socket after launching it.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);
/// Per-request I/O timeout once connected. The app answers immediately (a
/// dialog, if any, is shown asynchronously), so this only guards against a
/// hung app.
const IO_TIMEOUT: Duration = Duration::from_secs(30);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--install") => manage(Mode::Install),
        Some("--check") => manage(Mode::Check),
        Some("--uninstall") => manage(Mode::Uninstall),
        Some("--version") => {
            println!(
                "ydm-native-host {} (protocol {PROTOCOL_VERSION})",
                env!("CARGO_PKG_VERSION")
            );
            ExitCode::SUCCESS
        }
        // Browsers pass the caller origin / manifest path; ignore them.
        _ => match serve(&mut io::stdin().lock(), &mut io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("ydm-native-host: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

enum Mode {
    Install,
    Check,
    Uninstall,
}

fn manage(mode: Mode) -> ExitCode {
    let Some(home) = install::home_dir() else {
        eprintln!("user profile directory is not set");
        return ExitCode::FAILURE;
    };
    let host = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cannot locate this executable: {e}");
            return ExitCode::FAILURE;
        }
    };
    let reports = match mode {
        Mode::Install => install::install(&home, &host),
        Mode::Check => install::check(&home, &host),
        Mode::Uninstall => {
            return match install::uninstall(&home) {
                Ok(n) => {
                    println!("removed {n} manifest(s)");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            };
        }
    };
    let mut ok = true;
    for r in &reports {
        println!("{r}");
        ok &= !matches!(
            r.status,
            install::Status::Failed(_) | install::Status::NeedsRepair(_)
        );
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Forward messages until the browser closes stdin.
fn serve(input: &mut impl io::Read, output: &mut impl Write) -> io::Result<()> {
    let socket = socket_path();
    while let Some(msg) = read_message(input)? {
        #[cfg(unix)]
        let result = forward(&socket, &msg);
        #[cfg(windows)]
        let result = {
            // Synchronous pipe handles do not support Unix-style read timeouts.
            let (send, receive) = std::sync::mpsc::channel();
            let socket = socket.clone();
            std::thread::spawn(move || {
                let _ = send.send(forward(&socket, &msg));
            });
            receive
                .recv_timeout(LAUNCH_TIMEOUT + IO_TIMEOUT)
                .unwrap_or_else(|_| {
                    Err(io::Error::new(io::ErrorKind::TimedOut, "YDM pipe timeout"))
                })
        };
        #[cfg(windows)]
        let timed_out = result
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::TimedOut);
        let reply = match result {
            Ok(r) => r,
            Err(e) => {
                eprintln!("ydm-native-host: {e}");
                serde_json::to_vec(&Response::error(
                    "app_unavailable",
                    format!("YDM is not reachable: {e}"),
                ))?
            }
        };
        write_message(output, &reply)?;
        // Do not let a blocked worker send a late download on a reused port.
        #[cfg(windows)]
        if timed_out {
            break;
        }
    }
    Ok(())
}

fn forward(socket: &Path, msg: &[u8]) -> io::Result<Vec<u8>> {
    // The app reads one line per request; JSON from the browser never
    // contains raw newlines, but normalize anyway.
    let mut line: Vec<u8> = msg
        .iter()
        .map(|&b| if b == b'\n' || b == b'\r' { b' ' } else { b })
        .collect();
    line.push(b'\n');

    let mut stream = connect_or_launch(socket)?;
    stream.write_all(&line)?;
    let mut reply = Vec::new();
    let limit = native_host::framing::MAX_MESSAGE + 1;
    BufReader::new(stream)
        .take(limit as u64)
        .read_until(b'\n', &mut reply)?;
    if !reply.ends_with(b"\n") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete or oversized reply",
        ));
    }
    while reply.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
        reply.pop();
    }
    if serde_json::from_slice::<serde_json::Value>(&reply).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid reply from YDM",
        ));
    }
    Ok(reply)
}

#[cfg(unix)]
fn connect(path: &Path) -> io::Result<Stream> {
    let stream = Stream::connect(path)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(stream)
}

#[cfg(windows)]
fn connect(path: &Path) -> io::Result<Stream> {
    use native_host::windows::Session;
    use std::os::windows::fs::OpenOptionsExt;
    let session = Session::read(path)?;
    let mut pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(0x0001_0000) // SECURITY_IDENTIFICATION
        .open(session.pipe_name())?;
    session.authenticate(&mut pipe)?;
    Ok(pipe)
}

fn connect_or_launch(socket: &Path) -> io::Result<Stream> {
    if let Ok(s) = connect(socket) {
        return Ok(s);
    }
    launch_app()?;
    let timeout = std::env::var("YDM_LAUNCH_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(LAUNCH_TIMEOUT);
    let deadline = Instant::now() + timeout;
    loop {
        match connect(socket) {
            Ok(s) => return Ok(s),
            Err(e) if Instant::now() >= deadline => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("app did not start ({}): {e}", socket.display()),
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// Start the app without bringing it to the front.
fn launch_app() -> io::Result<()> {
    #[cfg(windows)]
    let mut cmd = Command::new(std::env::current_exe()?.with_file_name("ydm-app.exe"));
    #[cfg(unix)]
    let mut cmd = if let Some(c) = std::env::var_os("YDM_APP_COMMAND") {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(c);
        cmd
    } else if cfg!(target_os = "macos") {
        let mut cmd = Command::new("/usr/bin/open");
        cmd.args(["-g", "-b", "app.ydm.desktop"]);
        cmd
    } else {
        Command::new(std::env::current_exe()?.with_file_name("ydm-app"))
    };
    // Never let the child touch our stdio: stdout is the browser channel.
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn().map(drop)
}
