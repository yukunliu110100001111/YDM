//! `ydm video`: HLS / DASH / yt-dlp downloads merged with ffmpeg.

use std::{io::Write, path::PathBuf, process::ExitCode, time::Duration};

use engine::media::{self, MediaKind, MediaRequest};
use engine::{CancelToken, EngineConfig, Error, Progress};

use crate::format::{SpeedMeter, bytes};
use crate::parse_headers;

#[derive(Debug, clap::Args)]
pub struct VideoArgs {
    /// Playlist (.m3u8 / .mpd) or, with --ytdlp, a web page.
    url: String,
    /// Directory to save into.
    #[arg(short = 'd', long, default_value = ".")]
    dir: PathBuf,
    /// Exact output name (must be free). By default a numbered name is chosen on conflict.
    #[arg(short = 'o', long)]
    output: Option<String>,
    /// Only list the available qualities and tracks.
    #[arg(short, long)]
    list: bool,
    /// Quality id from --list (default: best).
    #[arg(short = 'q', long)]
    quality: Option<String>,
    /// Audio track id from --list (default: the playlist's default).
    #[arg(short = 'a', long)]
    audio: Option<String>,
    /// Resolve the page with yt-dlp.
    #[arg(long)]
    ytdlp: bool,
    /// Parallel segment connections.
    #[arg(short = 'n', long, default_value_t = 8)]
    connections: usize,
    #[arg(short = 'H', long = "header")]
    headers: Vec<String>,
    /// Path to ffmpeg (default: search PATH and Homebrew).
    #[arg(long)]
    ffmpeg: Option<PathBuf>,
}

pub async fn run(args: VideoArgs) -> ExitCode {
    let headers = match parse_headers(&args.headers) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let kind = if args.ytdlp {
        MediaKind::Ytdlp
    } else if let Some(k) = MediaKind::detect(&args.url, None) {
        k
    } else {
        eprintln!("error: not an .m3u8/.mpd URL (use --ytdlp for web pages)");
        return ExitCode::from(2);
    };
    let engine = match engine::Engine::new(EngineConfig::default()) {
        Ok(e) => e,
        Err(e) => return fail(&e),
    };
    if args.list {
        return match media::inspect(&engine, &args.url, kind, &headers).await {
            Ok(info) => {
                if let Some(t) = &info.title {
                    println!("title: {t}");
                }
                if let Some(d) = info.duration {
                    println!("duration: {d:.1}s");
                }
                for v in &info.video {
                    println!("video  {:<10} {}", v.label(), v.id);
                }
                for a in &info.audio {
                    println!("audio  {:<10} {}", a.label(), a.id);
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(&e),
        };
    }
    let output = if let Some(name) = &args.output {
        args.dir.join(name)
    } else {
        let stem = engine::category::guess_name(&args.url)
            .and_then(|n| {
                std::path::Path::new(&n)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "video".into());
        let name = engine::filename::sanitize(&format!("{stem}.mp4"));
        let Some(path) = (0..10_000)
            .map(|n| args.dir.join(engine::filename::numbered(&name, n)))
            .find(|path| matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound))
        else {
            return fail(&Error::State("no free video file name".into()));
        };
        path
    };
    let mut req = MediaRequest::new(args.url.clone(), kind, output);
    req.video = args.quality;
    req.audio = args.audio;
    req.headers = headers;
    req.connections = args.connections;
    req.ffmpeg = args.ffmpeg;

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
    let p = progress.clone();
    let ticker = tokio::spawn(async move {
        let mut meter = SpeedMeter::new(Duration::from_secs(3));
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let s = p.snapshot();
            let speed = meter.update(s.downloaded);
            eprint!(
                "\r{} segments {}/{}  {}/s     ",
                bytes(s.downloaded),
                s.parts_done,
                s.parts_total,
                bytes(speed as u64)
            );
            let _ = std::io::stderr().flush();
        }
    });
    let res = media::download_media(&engine, &req, progress, cancel).await;
    ticker.abort();
    eprintln!();
    match res {
        Ok(path) => {
            println!("saved {}", path.display());
            ExitCode::SUCCESS
        }
        Err(Error::Cancelled) => {
            eprintln!("paused; run the same command again to resume");
            ExitCode::from(130)
        }
        Err(e) => fail(&e),
    }
}

fn fail(e: &Error) -> ExitCode {
    eprintln!("error: {e}");
    ExitCode::FAILURE
}
