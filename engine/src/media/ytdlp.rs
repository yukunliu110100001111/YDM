//! Optional yt-dlp integration (SPEC §6): for sites whose real media
//! address is hard to find, run the user's own yt-dlp to get the format
//! list, then download with YDM's engine. yt-dlp is never bundled; DRM
//! formats are refused.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use tokio::process::Command;

use super::ffmpeg::find_tool;
use super::{MediaInfo, MediaKind, StreamOption};
use crate::error::{Error, Result};

/// `$YDM_YTDLP`, the configured path, or a search.
pub fn find_ytdlp(configured: Option<&Path>) -> Option<PathBuf> {
    let env = std::env::var_os("YDM_YTDLP").map(PathBuf::from);
    find_tool("yt-dlp", env.as_deref().or(configured))
}

/// The parts of `yt-dlp -J` we use.
#[derive(Debug, Clone, Deserialize)]
pub struct YtInfo {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub formats: Vec<YtFormat>,
    #[serde(default, rename = "_has_drm")]
    pub has_drm: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct YtFormat {
    pub format_id: String,
    pub url: String,
    /// DASH/HLS formats: the manifest the format comes from.
    #[serde(default)]
    pub manifest_url: Option<String>,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub ext: Option<String>,
    #[serde(default)]
    pub vcodec: Option<String>,
    #[serde(default)]
    pub acodec: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// Total bitrate, kbit/s.
    #[serde(default)]
    pub tbr: Option<f64>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub format_note: Option<String>,
    #[serde(default)]
    pub http_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub has_drm: Option<serde_json::Value>,
}

fn has(codec: &Option<String>) -> bool {
    codec.as_deref().is_some_and(|c| c != "none")
}

impl YtFormat {
    pub fn has_video(&self) -> bool {
        has(&self.vcodec) || (self.vcodec.is_none() && self.height.is_some())
    }

    pub fn has_audio(&self) -> bool {
        has(&self.acodec)
    }

    /// yt-dlp reports `has_drm` as `true`, `false` or `"maybe"`.
    pub fn is_drm(&self) -> bool {
        matches!(&self.has_drm, Some(serde_json::Value::Bool(true)))
    }

    fn bandwidth(&self) -> u64 {
        (self.tbr.unwrap_or(0.0) * 1000.0) as u64
    }

    /// How YDM downloads this format.
    pub fn transfer(&self) -> Transfer {
        match self.protocol.as_deref().unwrap_or("https") {
            "http" | "https" => Transfer::Direct,
            p if p.starts_with("m3u8") => Transfer::Hls,
            p if p.contains("dash") => Transfer::Dash,
            _ => Transfer::Unsupported,
        }
    }

    pub fn headers(&self) -> Vec<(String, String)> {
        self.http_headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Direct,
    Hls,
    Dash,
    Unsupported,
}

impl YtInfo {
    fn usable(&self) -> impl Iterator<Item = &YtFormat> {
        self.formats
            .iter()
            .filter(|f| !f.is_drm() && f.transfer() != Transfer::Unsupported)
    }

    pub fn check_drm(&self) -> Result<()> {
        let all_drm = !self.formats.is_empty() && self.formats.iter().all(YtFormat::is_drm);
        if self.has_drm == Some(true) || all_drm {
            return Err(Error::Drm("yt-dlp reports DRM".into()));
        }
        Ok(())
    }

    /// Video formats, best first (height, then bitrate; with-audio wins ties).
    pub fn videos(&self) -> Vec<&YtFormat> {
        let mut v: Vec<&YtFormat> = self.usable().filter(|f| f.has_video()).collect();
        v.sort_by(|a, b| {
            (b.height, b.has_audio(), b.bandwidth()).cmp(&(a.height, a.has_audio(), a.bandwidth()))
        });
        v
    }

    /// Audio-only formats, best first.
    pub fn audios(&self) -> Vec<&YtFormat> {
        let mut v: Vec<&YtFormat> = self
            .usable()
            .filter(|f| f.has_audio() && !f.has_video())
            .collect();
        v.sort_by_key(|f| std::cmp::Reverse(f.bandwidth()));
        v
    }

    pub fn format(&self, id: &str) -> Option<&YtFormat> {
        self.usable().find(|f| f.format_id == id)
    }

    /// The formats to download: one video (+ separate audio if the video has none).
    pub fn choose(
        &self,
        video: Option<&str>,
        audio: Option<&str>,
    ) -> Result<(&YtFormat, Option<&YtFormat>)> {
        self.check_drm()?;
        let v = match video {
            Some(id) => self
                .format(id)
                .ok_or_else(|| Error::Media(format!("format {id} not offered")))?,
            None => self
                .videos()
                .first()
                .copied()
                .or_else(|| self.audios().first().copied())
                .ok_or_else(|| Error::Media("yt-dlp found no downloadable formats".into()))?,
        };
        if v.has_audio() || !v.has_video() {
            return Ok((v, None));
        }
        let a = match audio {
            Some(id) => self.format(id),
            None => self.audios().first().copied(),
        };
        Ok((v, a))
    }

    pub fn media_info(&self) -> MediaInfo {
        let opt = |f: &YtFormat| StreamOption {
            id: f.format_id.clone(),
            bandwidth: f.bandwidth(),
            width: f.width,
            height: f.height,
            codecs: [f.vcodec.as_deref(), f.acodec.as_deref()]
                .into_iter()
                .flatten()
                .filter(|c| *c != "none")
                .collect::<Vec<_>>()
                .join(",")
                .into(),
            language: f.language.clone(),
            name: f.format_note.clone(),
        };
        MediaInfo {
            kind: MediaKind::Ytdlp,
            video: self.videos().into_iter().map(opt).collect(),
            audio: self.audios().into_iter().map(opt).collect(),
            duration: None,
            title: self.title.clone(),
        }
    }
}

/// Run `yt-dlp -J` for a page URL.
pub async fn extract(ytdlp: &Path, url: &str, headers: &[(String, String)]) -> Result<YtInfo> {
    let mut cmd = Command::new(ytdlp);
    cmd.args(["-J", "--no-playlist", "--no-warnings", "--no-progress"]);
    for (k, v) in headers {
        // Cookies from the browser are passed as a header too.
        cmd.arg("--add-header").arg(format!("{k}:{v}"));
    }
    cmd.arg("--").arg(url);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(90), cmd.output())
        .await
        .map_err(|_| Error::Tool("yt-dlp timed out".into()))?
        .map_err(|e| Error::Tool(format!("cannot run {}: {e}", ytdlp.display())))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or("unknown error");
        if line.to_ascii_lowercase().contains("drm") {
            return Err(Error::Drm(line.trim().to_string()));
        }
        return Err(Error::Tool(format!("yt-dlp: {}", line.trim())));
    }
    let info: YtInfo = serde_json::from_slice(&out.stdout)
        .map_err(|e| Error::Tool(format!("unexpected yt-dlp output: {e}")))?;
    info.check_drm()?;
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> YtInfo {
        serde_json::from_str(
            r#"{"title":"Clip","formats":[
            {"format_id":"18","url":"https://h/18.mp4","protocol":"https","ext":"mp4","vcodec":"avc1","acodec":"mp4a","height":360,"tbr":500},
            {"format_id":"137","url":"https://h/137.mp4","protocol":"https","ext":"mp4","vcodec":"avc1","acodec":"none","height":1080,"tbr":4000},
            {"format_id":"136","url":"https://h/136.mp4","protocol":"https","ext":"mp4","vcodec":"avc1","acodec":"none","height":720,"tbr":2000},
            {"format_id":"140","url":"https://h/140.m4a","protocol":"https","ext":"m4a","vcodec":"none","acodec":"mp4a","tbr":128},
            {"format_id":"139","url":"https://h/139.m4a","protocol":"https","ext":"m4a","vcodec":"none","acodec":"mp4a","tbr":48},
            {"format_id":"hls-1","url":"https://h/x.m3u8","protocol":"m3u8_native","vcodec":"avc1","acodec":"mp4a","height":480,"tbr":900},
            {"format_id":"drm","url":"https://h/d","protocol":"https","vcodec":"avc1","acodec":"none","height":2160,"has_drm":true},
            {"format_id":"sb","url":"https://h/sb","protocol":"mhtml","vcodec":"none","acodec":"none"}
        ]}"#,
        )
        .unwrap()
    }

    #[test]
    fn choose_best_video_plus_audio() {
        let i = info();
        let (v, a) = i.choose(None, None).unwrap();
        assert_eq!(v.format_id, "137", "DRM format skipped");
        assert_eq!(a.unwrap().format_id, "140");
        let (v, a) = i.choose(Some("18"), None).unwrap();
        assert_eq!((v.format_id.as_str(), a.is_none()), ("18", true));
        let (_, a) = i.choose(Some("136"), Some("139")).unwrap();
        assert_eq!(a.unwrap().format_id, "139");
        assert_eq!(i.format("hls-1").unwrap().transfer(), Transfer::Hls);
        assert!(i.choose(Some("drm"), None).is_err());
        let m = i.media_info();
        assert_eq!(m.video[0].height, Some(1080));
        assert_eq!(m.video.len(), 4);
        assert_eq!(m.audio.len(), 2);
        assert_eq!(m.title.as_deref(), Some("Clip"));
    }

    #[test]
    fn drm_only_is_refused() {
        let i: YtInfo = serde_json::from_str(
            r#"{"formats":[{"format_id":"a","url":"https://h/a","has_drm":true}]}"#,
        )
        .unwrap();
        assert!(matches!(i.check_drm(), Err(Error::Drm(_))));
        let i: YtInfo = serde_json::from_str(r#"{"_has_drm":true,"formats":[]}"#).unwrap();
        assert!(matches!(i.choose(None, None), Err(Error::Drm(_))));
    }
}
