//! Video downloads (SPEC §6): HLS and DASH playlists, segment downloads and
//! merging with ffmpeg. DRM-protected media is refused, never decrypted.
//!
//! Flow: [`inspect`] a playlist URL to list the qualities, then
//! [`download_media`] one choice. Parts go to `<output>.ydm-media/`; finished
//! parts survive pauses and crashes, so a rerun resumes.

mod cache;
pub use cache::cleanup_work_dir;
pub mod crypt;
pub mod dash;
pub mod fetch;
pub mod ffmpeg;
pub mod hls;
pub mod ytdlp;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cancel::CancelToken;
use crate::download::{Engine, header_map, parse_url, scoped_headers};
use crate::error::{Error, Result};
use crate::limit::RateLimiter;
use crate::progress::Progress;
use crate::retry::RetryPolicy;
use fetch::{FetchCtx, Part, PartKey};
use hls::{KeyMethod, MediaPlaylist, MediaType, Playlist};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Hls,
    Dash,
    /// A web page resolved by yt-dlp at download time.
    Ytdlp,
}

impl MediaKind {
    /// Guess from a URL or MIME type (`.m3u8`, `.mpd`).
    pub fn detect(url: &str, mime: Option<&str>) -> Option<Self> {
        let mime = mime.unwrap_or_default().to_ascii_lowercase();
        let path = Url::parse(url)
            .map(|u| u.path().to_ascii_lowercase())
            .unwrap_or_default();
        if path.ends_with(".m3u8") || path.ends_with(".m3u") || mime.contains("mpegurl") {
            Some(Self::Hls)
        } else if path.ends_with(".mpd") || mime.contains("dash+xml") {
            Some(Self::Dash)
        } else {
            None
        }
    }
}

/// One selectable stream (a video quality or an audio track).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamOption {
    /// Pass back in [`MediaRequest::video`] / [`MediaRequest::audio`].
    pub id: String,
    pub bandwidth: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub codecs: Option<String>,
    pub language: Option<String>,
    pub name: Option<String>,
}

impl StreamOption {
    /// "1080p · 4.5 Mbps" style label.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if let Some(h) = self.height {
            parts.push(format!("{h}p"));
        }
        if let Some(n) = &self.name {
            parts.push(n.clone());
        } else if let Some(l) = &self.language {
            parts.push(l.clone());
        }
        if self.bandwidth > 0 {
            parts.push(format!("{:.1} Mbps", self.bandwidth as f64 / 1e6));
        }
        parts.join(" · ")
    }
}

/// What a playlist offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub kind: MediaKind,
    /// Best first.
    pub video: Vec<StreamOption>,
    /// Separate audio tracks (empty when audio is muxed into the video).
    pub audio: Vec<StreamOption>,
    /// Seconds, when known.
    pub duration: Option<f64>,
    /// Title, when the source has one (yt-dlp).
    #[serde(default)]
    pub title: Option<String>,
}

/// One media download.
#[derive(Debug, Clone)]
pub struct MediaRequest {
    pub url: String,
    pub kind: MediaKind,
    /// [`StreamOption::id`]; `None` = best quality.
    pub video: Option<String>,
    /// `None` = default/first audio track.
    pub audio: Option<String>,
    /// Final file (normally `.mp4`).
    pub output: PathBuf,
    /// Only this task may reuse or discard its workspace. None for the CLI.
    pub task_id: Option<crate::TaskId>,
    pub headers: Vec<(String, String)>,
    pub connections: usize,
    pub retry: RetryPolicy,
    pub rate_limit: Option<Arc<RateLimiter>>,
    /// Explicit ffmpeg; otherwise found at runtime.
    pub ffmpeg: Option<PathBuf>,
    /// Explicit yt-dlp (for [`MediaKind::Ytdlp`]); otherwise found at runtime.
    pub ytdlp: Option<PathBuf>,
}

impl MediaRequest {
    pub fn new(url: impl Into<String>, kind: MediaKind, output: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            kind,
            video: None,
            audio: None,
            output: output.into(),
            task_id: None,
            headers: Vec::new(),
            connections: 8,
            retry: RetryPolicy::default(),
            rate_limit: None,
            ffmpeg: None,
            ytdlp: None,
        }
    }
}

/// A track ready to fetch: optional init section + segments.
#[derive(Debug, Clone)]
struct Track {
    name: &'static str,
    /// Effective playlist URL, response validators, playlist content and
    /// (for DASH) the selected representation.
    version: String,
    init: Option<Part>,
    parts: Vec<Part>,
    ext: String,
    /// Estimated size (bandwidth × duration), if known.
    estimate: Option<u64>,
}

/// Work directory for an output file.
pub fn work_dir(output: &Path) -> PathBuf {
    let mut s = output.as_os_str().to_owned();
    s.push(".ydm-media");
    PathBuf::from(s)
}

async fn fetch_text(
    engine: &Engine,
    origin: &Url,
    url: &Url,
    headers: &[(String, String)],
) -> Result<(String, Url, String)> {
    let headers = scoped_headers(&header_map(headers)?, origin, url);
    let mut resp = engine.send_scoped(url, &headers).await?;
    let status = resp.status();
    if status != reqwest::StatusCode::OK {
        return Err(Error::Http {
            status: status.as_u16(),
            url: resp.url().to_string(),
        });
    }
    // Playlists are small; cap anyway so a wrong URL can't eat memory.
    const LIMIT: usize = 32 * 1024 * 1024;
    if resp.content_length().is_some_and(|n| n > LIMIT as u64) {
        return Err(Error::Media("playlist is too large".into()));
    }
    let final_url = resp.url().clone();
    let mut hash = Sha256::new();
    hash.update(final_url.as_str());
    for name in [reqwest::header::ETAG, reqwest::header::LAST_MODIFIED] {
        hash.update([0]);
        if let Some(value) = resp.headers().get(name) {
            hash.update(value.as_bytes());
        }
    }
    hash.update([0]);
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if chunk.len() > LIMIT - bytes.len() {
            return Err(Error::Media("playlist is too large".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    hash.update(&bytes);
    let text =
        String::from_utf8(bytes).map_err(|_| Error::Media("playlist is not UTF-8".into()))?;
    Ok((text, final_url, crate::auth::hex(&hash.finalize())))
}

async fn fetch_hls(
    engine: &Engine,
    origin: &Url,
    url: &Url,
    headers: &[(String, String)],
) -> Result<(Playlist, String)> {
    let (text, base, version) = fetch_text(engine, origin, url, headers).await?;
    Ok((hls::parse(&text, &base)?, version))
}

/// List the qualities and tracks of a playlist (or, for
/// [`MediaKind::Ytdlp`], of a page via yt-dlp).
pub async fn inspect(
    engine: &Engine,
    url: &str,
    kind: MediaKind,
    headers: &[(String, String)],
) -> Result<MediaInfo> {
    inspect_with(engine, url, kind, headers, None).await
}

/// [`inspect`] with an explicit yt-dlp path.
pub async fn inspect_with(
    engine: &Engine,
    url: &str,
    kind: MediaKind,
    headers: &[(String, String)],
    ytdlp: Option<&Path>,
) -> Result<MediaInfo> {
    let parsed = parse_url(url)?;
    match kind {
        MediaKind::Hls => inspect_hls(engine, &parsed, headers).await,
        MediaKind::Dash => inspect_dash(engine, &parsed, headers).await,
        MediaKind::Ytdlp => {
            let bin = ytdlp::find_ytdlp(ytdlp).ok_or_else(ytdlp_missing)?;
            Ok(ytdlp::extract(&bin, url, headers).await?.media_info())
        }
    }
}

fn ytdlp_missing() -> Error {
    let hint = if cfg!(target_os = "macos") {
        "yt-dlp is not installed (brew install yt-dlp)"
    } else {
        "yt-dlp is not installed. Add yt-dlp to PATH, or set its path in Settings."
    };
    Error::Tool(hint.into())
}

async fn inspect_hls(
    engine: &Engine,
    url: &Url,
    headers: &[(String, String)],
) -> Result<MediaInfo> {
    match fetch_hls(engine, url, url, headers).await?.0 {
        Playlist::Media(p) => {
            check_hls_drm(&p)?;
            Ok(MediaInfo {
                kind: MediaKind::Hls,
                video: vec![StreamOption {
                    id: url.to_string(),
                    bandwidth: 0,
                    width: None,
                    height: None,
                    codecs: None,
                    language: None,
                    name: None,
                }],
                audio: Vec::new(),
                duration: p.end_list.then(|| p.duration()),
                title: None,
            })
        }
        Playlist::Master(m) => {
            for k in &m.session_keys {
                k.check_drm()?;
            }
            let mut video: Vec<StreamOption> = m
                .variants
                .iter()
                .map(|v| StreamOption {
                    id: v.uri.to_string(),
                    bandwidth: v.bandwidth,
                    width: v.resolution.map(|r| r.0),
                    height: v.resolution.map(|r| r.1),
                    codecs: v.codecs.clone(),
                    language: None,
                    name: None,
                })
                .collect();
            video.sort_by_key(|v| std::cmp::Reverse(v.bandwidth));
            video.dedup_by(|a, b| a.id == b.id);
            let audio = m
                .renditions
                .iter()
                .filter(|r| r.kind == MediaType::Audio)
                .filter_map(|r| {
                    Some(StreamOption {
                        id: r.uri.as_ref()?.to_string(),
                        bandwidth: 0,
                        width: None,
                        height: None,
                        codecs: None,
                        language: r.language.clone(),
                        name: Some(r.name.clone()),
                    })
                })
                .collect();
            Ok(MediaInfo {
                kind: MediaKind::Hls,
                video,
                audio,
                duration: None,
                title: None,
            })
        }
    }
}

async fn fetch_dash(
    engine: &Engine,
    url: &Url,
    headers: &[(String, String)],
) -> Result<(dash::Manifest, String)> {
    let (text, base, version) = fetch_text(engine, url, url, headers).await?;
    Ok((dash::parse(&text, &base)?, version))
}

fn dash_option(r: &dash::Representation) -> StreamOption {
    StreamOption {
        id: r.id.clone(),
        bandwidth: r.bandwidth,
        width: r.width,
        height: r.height,
        codecs: r.codecs.clone(),
        language: r.lang.clone(),
        name: None,
    }
}

async fn inspect_dash(
    engine: &Engine,
    url: &Url,
    headers: &[(String, String)],
) -> Result<MediaInfo> {
    let (m, _) = fetch_dash(engine, url, headers).await?;
    let pick = |k: dash::ContentKind| {
        let mut v: Vec<StreamOption> = m
            .representations
            .iter()
            .filter(|r| r.kind == k)
            .map(dash_option)
            .collect();
        v.sort_by_key(|o| std::cmp::Reverse(o.bandwidth));
        v
    };
    let mut video = pick(dash::ContentKind::Video);
    if video.is_empty() {
        // Untyped representations: treat as video.
        video = pick(dash::ContentKind::Other);
    }
    Ok(MediaInfo {
        kind: MediaKind::Dash,
        video,
        audio: pick(dash::ContentKind::Audio),
        duration: m.duration,
        title: None,
    })
}

fn dash_track(name: &'static str, r: &dash::Representation, version: &str) -> Track {
    Track {
        name,
        version: format!("{version}:{}", r.id),
        init: r.init.clone(),
        parts: r.parts.clone(),
        ext: r.ext().to_string(),
        estimate: None,
    }
}

async fn dash_tracks(engine: &Engine, req: &MediaRequest) -> Result<Vec<Track>> {
    let url = parse_url(&req.url)?;
    let (m, version) = fetch_dash(engine, &url, &req.headers).await?;
    let best = |k: dash::ContentKind| {
        m.representations
            .iter()
            .filter(|r| r.kind == k)
            .max_by_key(|r| r.bandwidth)
    };
    let by_id = |id: &str| {
        m.representations
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| Error::Media(format!("representation {id} not in manifest")))
    };
    let video = match &req.video {
        Some(id) => by_id(id)?,
        None => best(dash::ContentKind::Video)
            .or_else(|| best(dash::ContentKind::Other))
            .or_else(|| best(dash::ContentKind::Audio))
            .ok_or_else(|| Error::Media("no representations".into()))?,
    };
    let audio = match &req.audio {
        Some(id) => Some(by_id(id)?),
        None if video.kind != dash::ContentKind::Audio => best(dash::ContentKind::Audio),
        None => None,
    };
    let estimate = |r: &dash::Representation| {
        m.duration
            .filter(|_| r.bandwidth > 0)
            .map(|d| (r.bandwidth as f64 * d / 8.0) as u64)
    };
    let mut tracks = vec![Track {
        estimate: estimate(video),
        ..dash_track("video", video, &version)
    }];
    if let Some(a) = audio {
        tracks.push(Track {
            estimate: estimate(a),
            ..dash_track("audio", a, &version)
        });
    }
    Ok(tracks)
}

fn check_hls_drm(p: &MediaPlaylist) -> Result<()> {
    for s in &p.segments {
        if let Some(k) = &s.key {
            k.check_drm()?;
        }
    }
    Ok(())
}

fn hls_track(
    name: &'static str,
    p: &MediaPlaylist,
    bandwidth: u64,
    version: String,
) -> Result<Track> {
    if !p.end_list {
        return Err(Error::Media(
            "live streams are not supported (the playlist has no end)".into(),
        ));
    }
    check_hls_drm(p)?;
    let map = p.segments[0].map.clone();
    if p.segments.iter().any(|s| s.map != map) {
        return Err(Error::Media(
            "playlists that switch init sections are not supported".into(),
        ));
    }
    let parts = p
        .segments
        .iter()
        .map(|s| Part {
            url: s.uri.clone(),
            range: s.byte_range,
            key: s.key.as_ref().and_then(|k| match k.method {
                KeyMethod::Aes128 => Some(PartKey {
                    uri: k.uri.clone()?,
                    iv: s.iv(),
                }),
                _ => None,
            }),
        })
        .collect::<Vec<_>>();
    if let Some(s) = p.segments.iter().find(|s| {
        s.key
            .as_ref()
            .is_some_and(|k| k.method == KeyMethod::Aes128 && k.uri.is_none())
    }) {
        return Err(Error::Media(format!(
            "AES-128 key without URI at {}",
            s.uri
        )));
    }
    let ext = if map.is_some() {
        "mp4".to_string()
    } else {
        let e = Path::new(p.segments[0].uri.path())
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match e.as_str() {
            "aac" | "mp3" | "ac3" | "ec3" => e,
            _ => "ts".to_string(),
        }
    };
    Ok(Track {
        name,
        version,
        init: map.map(|m| Part {
            url: m.uri,
            range: m.byte_range,
            key: None,
        }),
        parts,
        ext,
        estimate: (bandwidth > 0).then(|| (bandwidth as f64 * p.duration() / 8.0) as u64),
    })
}

async fn hls_tracks(engine: &Engine, req: &MediaRequest) -> Result<Vec<Track>> {
    let url = parse_url(&req.url)?;
    let (playlist, version) = fetch_hls(engine, &url, &url, &req.headers).await?;
    let (media_url, bandwidth, audio_url) = match playlist {
        Playlist::Media(p) => return Ok(vec![hls_track("video", &p, 0, version)?]),
        Playlist::Master(m) => {
            for k in &m.session_keys {
                k.check_drm()?;
            }
            let variant = match &req.video {
                Some(id) => m
                    .variants
                    .iter()
                    .find(|v| v.uri.as_str() == id)
                    .ok_or_else(|| Error::Media(format!("quality {id} not in playlist")))?,
                None => m
                    .variants
                    .iter()
                    .max_by_key(|v| v.bandwidth)
                    .ok_or_else(|| Error::Media("no variants".into()))?,
            };
            let group: Vec<_> = m
                .renditions
                .iter()
                .filter(|r| {
                    r.kind == MediaType::Audio
                        && r.uri.is_some()
                        && Some(&r.group_id) == variant.audio.as_ref()
                })
                .collect();
            let audio = match &req.audio {
                Some(id) => m
                    .renditions
                    .iter()
                    .find(|r| r.uri.as_ref().is_some_and(|u| u.as_str() == id)),
                None => group
                    .iter()
                    .find(|r| r.default)
                    .or_else(|| group.first())
                    .copied(),
            };
            (
                variant.uri.clone(),
                variant.bandwidth,
                audio.and_then(|r| r.uri.clone()),
            )
        }
    };
    let (Playlist::Media(vp), video_version) =
        fetch_hls(engine, &url, &media_url, &req.headers).await?
    else {
        return Err(Error::Media("variant is not a media playlist".into()));
    };
    let mut tracks = vec![hls_track(
        "video",
        &vp,
        bandwidth,
        format!("{version}:{video_version}"),
    )?];
    if let Some(a) = audio_url {
        let (Playlist::Media(ap), audio_version) =
            fetch_hls(engine, &url, &a, &req.headers).await?
        else {
            return Err(Error::Media(
                "audio rendition is not a media playlist".into(),
            ));
        };
        tracks.push(hls_track(
            "audio",
            &ap,
            0,
            format!("{version}:{audio_version}"),
        )?);
    }
    Ok(tracks)
}

/// Download, merge and clean up. Returns the output path.
pub async fn download_media(
    engine: &Engine,
    req: &MediaRequest,
    progress: Arc<Progress>,
    cancel: CancelToken,
) -> Result<PathBuf> {
    download_media_stamped(engine, req, progress, cancel)
        .await
        .map(|(path, _)| path)
}

/// Carry the identity observed *before* publishing through to the task
/// database. A later lookup by name alone could claim a replacement file.
pub(crate) async fn download_media_stamped(
    engine: &Engine,
    req: &MediaRequest,
    progress: Arc<Progress>,
    cancel: CancelToken,
) -> Result<(PathBuf, String)> {
    // Fail before downloading anything if we can't produce the file.
    let ffmpeg = ffmpeg::find_ffmpeg(req.ffmpeg.as_deref())
        .ok_or_else(|| Error::Tool(ffmpeg::INSTALL_HINT.into()))?;
    if req.output.try_exists()? {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} already exists", req.output.display()),
        )));
    }
    if req.kind == MediaKind::Ytdlp {
        return download_ytdlp(engine, req, progress, cancel, &ffmpeg).await;
    }
    let tracks = tokio::select! {
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        result = async {
            if req.kind == MediaKind::Hls {
                hls_tracks(engine, req).await
            } else {
                dash_tracks(engine, req).await
            }
        } => result?,
    };
    let total_parts: usize = tracks
        .iter()
        .map(|t| t.parts.len() + t.init.is_some() as usize)
        .sum();
    progress.set_parts(0, total_parts as u64);
    let estimate: Option<u64> = tracks.iter().map(|t| t.estimate).sum();
    progress.set_total(estimate);

    let workspace = cache::Workspace::open(req)?;
    let inputs = fetch_tracks(
        engine,
        req,
        &tracks,
        &workspace,
        &workspace.dir,
        &progress,
        &cancel,
    )
    .await?;
    finish_merge(&ffmpeg, &inputs, req, &progress, &workspace, &cancel).await
}

/// Fetch tracks' parts into `dir` and join each into one file.
async fn fetch_tracks(
    engine: &Engine,
    req: &MediaRequest,
    tracks: &[Track],
    workspace: &cache::Workspace,
    dir: &Path,
    progress: &Arc<Progress>,
    cancel: &CancelToken,
) -> Result<Vec<PathBuf>> {
    let ctx = FetchCtx {
        engine,
        headers: header_map(&req.headers)?,
        origin: parse_url(&req.url)?,
        connections: req.connections,
        retry: req.retry.clone(),
        cancel: cancel.clone(),
        progress: progress.clone(),
        rate_limit: req.rate_limit.clone(),
    };
    workspace.verify()?;
    std::fs::create_dir_all(dir)?;
    let directory = cache::DirectoryId::at(dir)?;
    let mut inputs = Vec::new();
    let versions =
        fetch::RangeVersions::new(tracks.iter().flat_map(|t| t.init.iter().chain(&t.parts)));
    for t in tracks {
        directory.verify(dir)?;
        // A changed playlist also invalidates its init section, byte ranges
        // and segment key references, even if the request URL stayed fixed.
        let version = cache::identity(req, &t.version)?;
        let prefix = format!("{}-{version}-", t.name);
        let mut files = Vec::new();
        if let Some(init) = &t.init {
            let prefix = format!("{prefix}init-");
            files.extend(
                fetch::fetch_checked(&ctx, std::slice::from_ref(init), dir, &prefix, &versions)
                    .await?,
            );
        }
        files.extend(fetch::fetch_checked(&ctx, &t.parts, dir, &prefix, &versions).await?);
        workspace.verify()?;
        directory.verify(dir)?;
        let joined = dir.join(format!("{}.{}", t.name, t.ext));
        fetch::concat_cancellable(&files, &joined, cancel)?;
        inputs.push(joined);
    }
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(inputs)
}

async fn finish_merge(
    ffmpeg: &Path,
    inputs: &[PathBuf],
    req: &MediaRequest,
    progress: &Arc<Progress>,
    workspace: &cache::Workspace,
    cancel: &CancelToken,
) -> Result<(PathBuf, String)> {
    workspace.verify()?;
    let identity =
        ffmpeg::merge_stamped(ffmpeg, inputs, &req.output, cancel, Some(workspace)).await?;
    let size = identity.size;
    progress.set_total(Some(size));
    progress.set_stream_bytes(size);
    let dir = &workspace.dir;
    if let Err(e) = workspace.cleanup() {
        tracing::warn!(error = %e, dir = %dir.display(), "could not remove media work dir");
    }
    Ok((req.output.clone(), identity.stamp()))
}

/// yt-dlp page: resolve formats now (their URLs expire), download the chosen
/// video (+ audio) with YDM, merge.
async fn download_ytdlp(
    engine: &Engine,
    req: &MediaRequest,
    progress: Arc<Progress>,
    cancel: CancelToken,
    ffmpeg: &Path,
) -> Result<(PathBuf, String)> {
    use ytdlp::Transfer;
    let bin = ytdlp::find_ytdlp(req.ytdlp.as_deref()).ok_or_else(ytdlp_missing)?;
    let info = tokio::select! {
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        r = ytdlp::extract(&bin, &req.url, &req.headers) => r?,
    };
    let (video, audio) = info.choose(req.video.as_deref(), req.audio.as_deref())?;
    let workspace = cache::Workspace::open(req)?;
    let dir = &workspace.dir;
    let origin = parse_url(&req.url)?;
    let chosen: Vec<(&str, &ytdlp::YtFormat)> = std::iter::once(("video", video))
        .chain(audio.map(|a| ("audio", a)))
        .collect();
    let mut inputs = Vec::new();
    for (i, (name, f)) in chosen.iter().enumerate() {
        progress.set_parts(i as u64, chosen.len() as u64);
        // The page's headers, overridden by what yt-dlp says the format needs.
        let scoped = scoped_headers(&header_map(&req.headers)?, &origin, &parse_url(&f.url)?);
        let mut headers: Vec<(String, String)> = req
            .headers
            .iter()
            .filter(|(k, _)| {
                scoped.contains_key(k.trim())
                    && !f.http_headers.keys().any(|h| h.eq_ignore_ascii_case(k))
            })
            .cloned()
            .collect();
        headers.extend(f.headers());
        match f.transfer() {
            Transfer::Direct => {
                let ext = f
                    .ext
                    .as_deref()
                    .filter(|e| {
                        !e.is_empty()
                            && e.len() <= 12
                            && e.bytes().all(|c| c.is_ascii_alphanumeric())
                    })
                    .unwrap_or("mp4");
                let version = cache::identity(req, (&f.format_id, &f.url, ext, &headers))?;
                let file = dir.join(format!("{name}-{version}.{ext}"));
                if cache::verified(&file).await?.is_none() {
                    let mut dr = crate::DownloadRequest::new(
                        f.url.clone(),
                        crate::Output::File(file.clone()),
                    );
                    dr.headers = headers;
                    dr.connections = req.connections;
                    dr.retry = req.retry.clone();
                    dr.rate_limit = req.rate_limit.clone();
                    engine
                        .download(dr, progress.clone(), cancel.clone())
                        .await?;
                    let digest = cache::digest(&file).await?;
                    cache::record(&file, &digest)?;
                }
                inputs.push(file);
            }
            Transfer::Hls => {
                let mut sub = req.clone();
                sub.url = f.url.clone();
                sub.kind = MediaKind::Hls;
                sub.video = None;
                sub.audio = None;
                sub.headers = headers;
                let tracks = tokio::select! {
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    r = hls_tracks(engine, &sub) => r?,
                };
                let sub_dir = dir.join(format!("{name}-hls"));
                inputs.extend(
                    fetch_tracks(
                        engine, &sub, &tracks, &workspace, &sub_dir, &progress, &cancel,
                    )
                    .await?,
                );
            }
            Transfer::Dash => {
                return Err(Error::Media("DASH formats are not supported yet".into()));
            }
            Transfer::Unsupported => {
                return Err(Error::Media(format!(
                    "unsupported protocol {:?}",
                    f.protocol
                )));
            }
        }
    }
    progress.set_parts(chosen.len() as u64, chosen.len() as u64);
    finish_merge(ffmpeg, &inputs, req, &progress, &workspace, &cancel).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_kind() {
        assert_eq!(
            MediaKind::detect("https://h/a/master.m3u8?x=1", None),
            Some(MediaKind::Hls)
        );
        assert_eq!(
            MediaKind::detect("https://h/manifest.mpd", None),
            Some(MediaKind::Dash)
        );
        assert_eq!(
            MediaKind::detect("https://h/play", Some("application/vnd.apple.mpegurl")),
            Some(MediaKind::Hls)
        );
        assert_eq!(
            MediaKind::detect("https://h/play", Some("application/dash+xml")),
            Some(MediaKind::Dash)
        );
        assert_eq!(
            MediaKind::detect("https://h/a.mp4", Some("video/mp4")),
            None
        );
    }

    #[test]
    fn option_label() {
        let o = StreamOption {
            id: "x".into(),
            bandwidth: 4_500_000,
            width: Some(1920),
            height: Some(1080),
            codecs: None,
            language: None,
            name: None,
        };
        assert_eq!(o.label(), "1080p · 4.5 Mbps");
        assert_eq!(
            work_dir(Path::new("/d/v.mp4")),
            PathBuf::from("/d/v.mp4.ydm-media")
        );
    }
}
