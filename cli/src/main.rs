//! `ydm` command line tool: download files with the YDM engine, for testing
//! and debugging.

mod format;
mod tasks;
mod video;

use std::{io::Write, path::PathBuf, process::ExitCode, sync::Arc, time::Duration};

use clap::{Parser, Subcommand};
use engine::{
    CancelToken, DownloadRequest, Engine, EngineConfig, Error, Output, Progress, RetryPolicy,
};
use tracing_subscriber::EnvFilter;

use crate::format::{SpeedMeter, bytes, duration};

#[derive(Debug, Parser)]
#[command(name = "ydm", version, about = "YDM download manager (CLI)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print CLI and engine versions.
    Info,
    /// Show what the server reports about a URL, without downloading.
    Probe {
        url: String,
        /// Extra request header, e.g. -H 'Cookie: a=b' (repeatable).
        #[arg(short = 'H', long = "header")]
        headers: Vec<String>,
    },
    /// Download a URL (resumes automatically if a previous run was interrupted).
    Download(DownloadArgs),
    /// Manage persistent download tasks and queues (SQLite).
    Task(tasks::TaskArgs),
    /// Download a video: HLS/DASH playlist, or a page via yt-dlp (merged with ffmpeg).
    Video(video::VideoArgs),
}

#[derive(Debug, clap::Args)]
struct DownloadArgs {
    url: String,
    /// Directory to save into (file name from the server).
    #[arg(short = 'd', long, default_value = ".", conflicts_with = "output")]
    dir: PathBuf,
    /// Exact output file path.
    #[arg(short = 'o', long)]
    output: Option<PathBuf>,
    /// Number of parallel connections (1-32).
    #[arg(short = 'n', long, default_value_t = 8,
          value_parser = clap::value_parser!(u16).range(1..=32))]
    connections: u16,
    /// Extra request header, e.g. -H 'Referer: https://x/' (repeatable).
    #[arg(short = 'H', long = "header")]
    headers: Vec<String>,
    /// Retries per connection for network errors.
    #[arg(long, default_value_t = 8)]
    retries: u32,
    /// Ignore any saved progress and start over.
    #[arg(long)]
    restart: bool,
    /// Do not print progress.
    #[arg(short, long)]
    quiet: bool,
}

pub(crate) fn parse_headers(raw: &[String]) -> Result<Vec<(String, String)>, String> {
    raw.iter()
        .map(|h| {
            h.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .ok_or_else(|| format!("invalid header (expected 'Name: value'): {h}"))
        })
        .collect()
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    match cli.command {
        Command::Info => {
            println!("ydm-cli {}", env!("CARGO_PKG_VERSION"));
            println!("{}", engine::version_string());
            ExitCode::SUCCESS
        }
        Command::Probe { url, headers } => probe(url, headers).await,
        Command::Download(args) => download(args).await,
        Command::Task(args) => tasks::run(args).await,
        Command::Video(args) => video::run(args).await,
    }
}

fn make_engine() -> Result<Engine, Error> {
    Engine::new(EngineConfig::default())
}

async fn probe(url: String, headers: Vec<String>) -> ExitCode {
    let headers = match parse_headers(&headers) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let res = match make_engine() {
        Ok(e) => e.probe(&url, &headers).await,
        Err(e) => Err(e),
    };
    match res {
        Ok(info) => {
            println!("url:           {}", info.final_url);
            println!("file name:     {}", info.filename);
            println!(
                "size:          {}",
                info.size
                    .map(|s| format!("{} ({s} bytes)", bytes(s)))
                    .unwrap_or_else(|| "unknown".into())
            );
            println!(
                "ranges:        {}",
                if info.accepts_ranges { "yes" } else { "no" }
            );
            println!(
                "resumable:     {}",
                if info.resumable() { "yes" } else { "no" }
            );
            println!("etag:          {}", info.etag.as_deref().unwrap_or("-"));
            println!(
                "last-modified: {}",
                info.last_modified.as_deref().unwrap_or("-")
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn download(args: DownloadArgs) -> ExitCode {
    let headers = match parse_headers(&args.headers) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let engine = match make_engine() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let output = match args.output {
        Some(p) => Output::File(p),
        None => Output::Dir(args.dir),
    };
    let mut req = DownloadRequest::new(args.url, output);
    req.connections = args.connections as usize;
    req.headers = headers;
    req.restart = args.restart;
    req.retry = RetryPolicy {
        max_retries: args.retries,
        ..RetryPolicy::default()
    };

    let progress = Progress::new();
    let cancel = CancelToken::new();
    {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel.cancel();
            }
        });
    }

    let task = {
        let (progress, cancel) = (progress.clone(), cancel.clone());
        tokio::spawn(async move { engine.download(req, progress, cancel).await })
    };
    let reporter = (!args.quiet).then(|| tokio::spawn(report(progress.clone())));

    let res = match task.await {
        Ok(r) => r,
        Err(e) => Err(Error::State(format!("download task failed: {e}"))),
    };
    if let Some(r) = reporter {
        r.abort();
        eprint!("\r\x1b[2K");
    }
    match res {
        Ok(done) => {
            if !args.quiet {
                let resumed = if done.resumed_from > 0 {
                    format!(", resumed from {}", bytes(done.resumed_from))
                } else {
                    String::new()
                };
                let mode = if done.resumable {
                    format!("{} connections", done.connections)
                } else {
                    "1 connection, server does not support resume".to_string()
                };
                eprintln!(
                    "saved {} ({}; {mode}{resumed})",
                    done.path.display(),
                    bytes(done.size)
                );
            }
            ExitCode::SUCCESS
        }
        Err(Error::Cancelled) => {
            eprintln!("paused; run the same command again to resume");
            ExitCode::from(130)
        }
        Err(e) => {
            eprintln!("error: {e}");
            if e.is_retryable() {
                eprintln!("(temporary error; progress was saved, run again to resume)");
            }
            ExitCode::FAILURE
        }
    }
}

/// Redraw a one-line progress display on stderr.
async fn report(progress: Arc<Progress>) {
    let mut meter = SpeedMeter::new(Duration::from_secs(3));
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tick.tick().await;
        let s = progress.snapshot();
        let speed = meter.update(s.downloaded);
        let line = match s.total {
            Some(total) if total > 0 => {
                let pct = s.downloaded as f64 * 100.0 / total as f64;
                let eta = if speed > 0.0 {
                    duration(Duration::from_secs_f64(
                        total.saturating_sub(s.downloaded) as f64 / speed,
                    ))
                } else {
                    "--".into()
                };
                format!(
                    "{pct:5.1}% {} / {}  {}/s  ETA {eta}  [{} conn] {}",
                    bytes(s.downloaded),
                    bytes(total),
                    bytes(speed as u64),
                    s.active_connections,
                    format::segment_bar(&s.segments, total, 32),
                )
            }
            _ => format!(
                "{}  {}/s  [{} conn]",
                bytes(s.downloaded),
                bytes(speed as u64),
                s.active_connections
            ),
        };
        let mut err = std::io::stderr().lock();
        let _ = write!(err, "\r\x1b[2K{line}");
        let _ = err.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_info() {
        let cli = Cli::try_parse_from(["ydm", "info"]).unwrap();
        assert!(matches!(cli.command, Command::Info));
    }

    #[test]
    fn parses_download() {
        let cli = Cli::try_parse_from([
            "ydm",
            "download",
            "http://x/y",
            "-n",
            "16",
            "-H",
            "Cookie: a=b",
            "-o",
            "out.bin",
        ])
        .unwrap();
        let Command::Download(a) = cli.command else {
            panic!("expected download");
        };
        assert_eq!(a.connections, 16);
        assert_eq!(a.output, Some(PathBuf::from("out.bin")));
        assert_eq!(
            parse_headers(&a.headers).unwrap(),
            vec![("Cookie".into(), "a=b".into())]
        );
    }

    #[test]
    fn rejects_bad_connection_count() {
        assert!(Cli::try_parse_from(["ydm", "download", "http://x", "-n", "0"]).is_err());
        assert!(Cli::try_parse_from(["ydm", "download", "http://x", "-n", "33"]).is_err());
    }

    #[test]
    fn rejects_bad_header() {
        assert!(parse_headers(&["nocolon".into()]).is_err());
    }
}
