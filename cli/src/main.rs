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
    /// List direct IPv4 network interfaces available to the scheduler.
    Interfaces {
        /// Print a machine-readable list of interface names and IPv4 addresses.
        #[arg(long)]
        json: bool,
    },
    /// Show what the server reports about a URL, without downloading.
    Probe {
        url: String,
        /// Extra request header, e.g. -H 'Cookie: a=b' (repeatable).
        #[arg(short = 'H', long = "header")]
        headers: Vec<String>,
        #[command(flatten)]
        net: NetArgs,
    },
    /// Download a URL (resumes automatically if a previous run was interrupted).
    Download(DownloadArgs),
    /// Manage persistent download tasks and queues (SQLite).
    Task(tasks::TaskArgs),
    /// Download a video: HLS/DASH playlist, or a page via yt-dlp (merged with ffmpeg).
    Video(video::VideoArgs),
    /// Site grabber: list links to files of given types on a web page.
    Grab(GrabArgs),
    /// Expand a batch template like 'https://x/img[001-120].jpg' and print the URLs.
    Expand { template: String },
}

/// Proxy and authentication options.
#[derive(Debug, Clone, clap::Args)]
pub(crate) struct NetArgs {
    /// Proxy: 'system' (default), 'none', or a URL such as
    /// http://host:3128 or socks5h://user:pass@host:1080.
    #[arg(long, default_value = "system")]
    proxy: String,
    /// User name for HTTP Basic/Digest or FTP.
    #[arg(long)]
    user: Option<String>,
    /// Password (default: $YDM_PASSWORD).
    #[arg(long)]
    password: Option<String>,
}

impl NetArgs {
    pub(crate) fn proxy(&self) -> Result<engine::ProxySettings, Error> {
        Self::parse_proxy(&self.proxy)
    }

    pub(crate) fn parse_proxy(value: &str) -> Result<engine::ProxySettings, Error> {
        use engine::{ProxyMode, ProxySettings};
        Ok(match value.trim() {
            "" | "system" => ProxySettings::default(),
            "none" | "direct" => ProxySettings {
                mode: ProxyMode::None,
                ..ProxySettings::default()
            },
            url => {
                let mut p = ProxySettings::manual(url);
                // user:pass in the proxy URL go to the proxy's own login.
                if let Ok(u) = reqwest_url(url)
                    && let Some(c) = engine::Credentials::from_url(&u)
                {
                    p.username = c.user;
                    p.password = c.password;
                    p.url = engine::auth::strip_credentials(&u).to_string();
                }
                p.normalized_url()?;
                p
            }
        })
    }

    pub(crate) fn credentials(&self) -> Option<engine::Credentials> {
        let user = self.user.clone()?;
        let password = self
            .password
            .clone()
            .or_else(|| std::env::var("YDM_PASSWORD").ok())
            .unwrap_or_default();
        Some(engine::Credentials::new(user, password))
    }

    pub(crate) fn engine(&self) -> Result<Engine, Error> {
        Engine::new(EngineConfig {
            proxy: self.proxy()?,
            ..EngineConfig::default()
        })
    }
}

fn reqwest_url(s: &str) -> Result<engine::Url, ()> {
    let full = if s.contains("://") {
        s.to_string()
    } else {
        format!("http://{s}")
    };
    engine::Url::parse(&full).map_err(|_| ())
}

#[derive(Debug, clap::Args)]
struct GrabArgs {
    /// Web page to start from.
    url: String,
    /// File extensions to collect, comma separated (e.g. zip,pdf).
    #[arg(short = 'e', long, value_delimiter = ',', required = true)]
    ext: Vec<String>,
    /// Follow links to other pages this many levels deep.
    #[arg(long, default_value_t = 0)]
    depth: u32,
    /// Also follow pages on other hosts.
    #[arg(long)]
    any_host: bool,
    /// Only collect files hosted on the same host as the page.
    #[arg(long)]
    same_host_files: bool,
    #[arg(long, default_value_t = 50)]
    max_pages: usize,
    #[arg(short = 'H', long = "header")]
    headers: Vec<String>,
    #[command(flatten)]
    net: NetArgs,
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
    /// Use available network interfaces automatically (requires --proxy none).
    #[arg(long, conflicts_with = "interface")]
    multipath: bool,
    /// Bind to a discovered interface by name. Repeat for multiple interfaces.
    #[arg(long)]
    interface: Vec<String>,
    /// Emit newline-delimited JSON arrays of per-interface progress on stdout.
    #[arg(long)]
    link_events: bool,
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
    /// Verify the finished file: sha256:<hex>, md5:<hex> or bare hex.
    #[arg(long)]
    checksum: Option<String>,
    #[command(flatten)]
    net: NetArgs,
}

pub(crate) fn parse_headers(raw: &[String]) -> Result<Vec<(String, String)>, String> {
    raw.iter()
        .map(|h| {
            h.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .ok_or_else(|| "invalid header (expected 'Name: value')".to_owned())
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
        Command::Interfaces { json } => match engine::network::discover() {
            Ok(links) => {
                if json {
                    return match serde_json::to_string(&links) {
                        Ok(data) => {
                            println!("{data}");
                            ExitCode::SUCCESS
                        }
                        Err(_) => ExitCode::FAILURE,
                    };
                }
                for link in links {
                    println!("{}\t{}", link.name.escape_debug(), link.address);
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Command::Info => {
            println!("ydm-cli {}", env!("CARGO_PKG_VERSION"));
            println!("{}", engine::version_string());
            ExitCode::SUCCESS
        }
        Command::Probe { url, headers, net } => probe(url, headers, net).await,
        Command::Download(args) => download(args).await,
        Command::Task(args) => tasks::run(args).await,
        Command::Video(args) => video::run(args).await,
        Command::Grab(args) => grab(args).await,
        Command::Expand { template } => match engine::batch::expand(&template) {
            Ok(urls) => {
                for u in urls {
                    println!("{u}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(2)
            }
        },
    }
}

async fn grab(args: GrabArgs) -> ExitCode {
    let headers = match parse_headers(&args.headers) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let rules = engine::grabber::GrabRules {
        extensions: args.ext,
        depth: args.depth,
        same_host: !args.any_host,
        same_host_files: args.same_host_files,
        max_pages: args.max_pages,
        headers,
    };
    let res = match args.net.engine() {
        Ok(e) => engine::grabber::grab(&e, &args.url, &rules).await,
        Err(e) => Err(e),
    };
    match res {
        Ok(r) => {
            for f in &r.files {
                println!("{}", f.url);
            }
            eprintln!("{} file(s) on {} page(s)", r.files.len(), r.pages_visited);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn probe(url: String, headers: Vec<String>, net: NetArgs) -> ExitCode {
    let headers = match parse_headers(&headers) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let res = match net.engine() {
        Ok(e) => e.probe_auth(&url, &headers, net.credentials()).await,
        Err(e) => Err(e),
    };
    match res {
        Ok(info) => {
            println!(
                "url:           {}",
                engine::error::diagnostic_url(&info.final_url)
            );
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
    let engine = match args.net.engine() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let checksum = match args.checksum.as_deref().map(str::parse).transpose() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let output = match args.output {
        Some(p) => Output::File(p),
        None => Output::Dir(args.dir),
    };
    let mut req = DownloadRequest::new(args.url, output);
    req.connections = args.connections as usize;
    if args.multipath || !args.interface.is_empty() {
        if engine.proxy().mode != engine::ProxyMode::None {
            eprintln!("error: interface routing requires explicit --proxy none");
            return ExitCode::from(2);
        }
        engine.set_multipath(args.multipath);
        if !args.interface.is_empty() {
            let links = match engine::network::discover() {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            for name in &args.interface {
                let Some(link) = links.iter().find(|l| &l.name == name) else {
                    eprintln!("error: unavailable interface; see ydm interfaces");
                    return ExitCode::from(2);
                };
                req.links.push(link.clone());
            }
        }
    }
    req.headers = headers;
    req.restart = args.restart;
    req.auth = args.net.credentials();
    req.checksum = checksum;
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
    let events = args
        .link_events
        .then(|| tokio::spawn(report_links(progress.clone())));
    let reporter =
        (!args.quiet && !args.link_events).then(|| tokio::spawn(report(progress.clone())));

    let res = match task.await {
        Ok(r) => r,
        Err(e) => Err(Error::State(format!("download task failed: {e}"))),
    };

    if let Some(events) = events {
        events.abort();
        let _ = events.await;
        emit_links(&progress);
    }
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
            eprintln!("paused; run the same command to resume if supported");
            ExitCode::from(130)
        }
        Err(e) => {
            eprintln!("error: {e}");
            if e.is_retryable() {
                eprintln!("(temporary error; retry to resume if supported)");
            }
            ExitCode::FAILURE
        }
    }
}

fn emit_links(progress: &Progress) {
    if let Ok(line) = serde_json::to_string(&progress.snapshot().links) {
        let _ = writeln!(std::io::stdout().lock(), "{line}");
    }
}

async fn report_links(progress: Arc<Progress>) {
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tick.tick().await;
        emit_links(&progress);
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
