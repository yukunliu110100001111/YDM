//! HLS playlists (RFC 8216): master playlists (variants and renditions) and
//! media playlists (segments, byte ranges, AES-128 keys, init maps).

use reqwest::Url;

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum Playlist {
    Master(MasterPlaylist),
    Media(MediaPlaylist),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MasterPlaylist {
    pub variants: Vec<Variant>,
    pub renditions: Vec<Rendition>,
    pub session_keys: Vec<Key>,
}

/// One quality level (`#EXT-X-STREAM-INF`).
#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub uri: Url,
    pub bandwidth: u64,
    pub average_bandwidth: Option<u64>,
    pub resolution: Option<(u32, u32)>,
    pub codecs: Option<String>,
    pub frame_rate: Option<f64>,
    /// `AUDIO` group id: the variant's audio comes from that rendition group.
    pub audio: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    Audio,
    Video,
    Subtitles,
    ClosedCaptions,
}

/// Alternative rendition (`#EXT-X-MEDIA`), e.g. a separate audio track.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendition {
    pub kind: MediaType,
    pub group_id: String,
    pub name: String,
    pub language: Option<String>,
    /// `None` when the rendition is muxed into the variant stream.
    pub uri: Option<Url>,
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaPlaylist {
    pub target_duration: f64,
    pub media_sequence: u64,
    pub segments: Vec<MediaSegment>,
    /// `#EXT-X-ENDLIST` present: the playlist is complete (VOD).
    pub end_list: bool,
}

impl MediaPlaylist {
    pub fn duration(&self) -> f64 {
        self.segments.iter().map(|s| s.duration).sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub offset: u64,
    pub length: u64,
}

impl ByteRange {
    /// Value for an HTTP `Range` header.
    pub fn header(&self) -> String {
        format!(
            "bytes={}-{}",
            self.offset,
            self.offset + self.length.saturating_sub(1)
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InitMap {
    pub uri: Url,
    pub byte_range: Option<ByteRange>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaSegment {
    pub uri: Url,
    pub duration: f64,
    pub byte_range: Option<ByteRange>,
    pub key: Option<Key>,
    /// fMP4 initialization section (`#EXT-X-MAP`).
    pub map: Option<InitMap>,
    pub sequence: u64,
    pub discontinuity: bool,
}

impl MediaSegment {
    /// AES-128 IV: explicit, or the media sequence number (RFC 8216 §5.2).
    pub fn iv(&self) -> [u8; 16] {
        match self.key.as_ref().and_then(|k| k.iv) {
            Some(iv) => iv,
            None => (self.sequence as u128).to_be_bytes(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyMethod {
    None,
    Aes128,
    /// SAMPLE-AES, SAMPLE-AES-CTR, ...: always DRM territory.
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub method: KeyMethod,
    pub uri: Option<Url>,
    pub iv: Option<[u8; 16]>,
    pub key_format: Option<String>,
}

impl Key {
    /// `Err(Drm)` unless this is no encryption or plain AES-128 with a key
    /// the playlist publishes openly (`KEYFORMAT="identity"`).
    pub fn check_drm(&self) -> Result<()> {
        let format = self.key_format.as_deref().unwrap_or("identity");
        let skd = self.uri.as_ref().is_some_and(|u| u.scheme() == "skd");
        match &self.method {
            KeyMethod::None => Ok(()),
            KeyMethod::Aes128 if format == "identity" && !skd => Ok(()),
            KeyMethod::Aes128 => Err(Error::Drm(format!("HLS key format {format}"))),
            KeyMethod::Other(m) => Err(Error::Drm(format!("HLS {m}"))),
        }
    }
}

/// Parse `KEY=VALUE,KEY="quoted, value"` attribute lists.
pub fn attributes(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else { break };
        let key = rest[..eq].trim().to_string();
        rest = &rest[eq + 1..];
        let value;
        if let Some(r) = rest.strip_prefix('"') {
            let end = r.find('"').unwrap_or(r.len());
            value = r[..end].to_string();
            rest = r.get(end + 1..).unwrap_or("");
            rest = rest.trim_start_matches(|c: char| c != ',');
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            value = rest[..end].trim().to_string();
            rest = &rest[end..];
        }
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
        out.push((key, value));
    }
    out
}

fn attr<'a>(a: &'a [(String, String)], k: &str) -> Option<&'a str> {
    a.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
}

fn resolve(base: &Url, uri: &str) -> Result<Url> {
    base.join(uri.trim())
        .map_err(|e| Error::Media(format!("bad URI {uri:?}: {e}")))
}

fn parse_iv(s: &str) -> Result<[u8; 16]> {
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if hex.len() > 32 || hex.is_empty() {
        return Err(Error::Media(format!("bad IV {s}")));
    }
    let v = u128::from_str_radix(hex, 16).map_err(|_| Error::Media(format!("bad IV {s}")))?;
    Ok(v.to_be_bytes())
}

fn parse_key(a: &[(String, String)], base: &Url) -> Result<Key> {
    let method = match attr(a, "METHOD").unwrap_or("NONE") {
        "NONE" => KeyMethod::None,
        "AES-128" => KeyMethod::Aes128,
        other => KeyMethod::Other(other.to_string()),
    };
    // Unknown schemes (skd://, data:) are kept so DRM can be detected.
    let uri = match attr(a, "URI") {
        Some(u) => Some(resolve(base, u)?),
        None => None,
    };
    let iv = attr(a, "IV").map(parse_iv).transpose()?;
    Ok(Key {
        method,
        uri,
        iv,
        key_format: attr(a, "KEYFORMAT").map(str::to_string),
    })
}

fn parse_byte_range(s: &str, next_offset: u64) -> Result<ByteRange> {
    let bad = || Error::Media(format!("bad byte range {s}"));
    let (len, off) = match s.split_once('@') {
        Some((l, o)) => (l, Some(o)),
        None => (s, None),
    };
    let length = len.trim().parse().map_err(|_| bad())?;
    let offset = match off {
        Some(o) => o.trim().parse().map_err(|_| bad())?,
        None => next_offset,
    };
    if length == 0 || offset.checked_add(length).is_none() {
        return Err(bad());
    }
    Ok(ByteRange { offset, length })
}

/// Parse a playlist fetched from `base`.
pub fn parse(text: &str, base: &Url) -> Result<Playlist> {
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .peekable();
    if lines.next().map(|l| l.trim_start_matches('\u{feff}')) != Some("#EXTM3U") {
        return Err(Error::Media("not an M3U8 playlist".into()));
    }
    let lines: Vec<&str> = lines.collect();
    if lines.iter().any(|l| l.starts_with("#EXT-X-STREAM-INF")) {
        parse_master(&lines, base).map(Playlist::Master)
    } else {
        parse_media(&lines, base).map(Playlist::Media)
    }
}

fn parse_master(lines: &[&str], base: &Url) -> Result<MasterPlaylist> {
    let mut m = MasterPlaylist::default();
    let mut pending: Option<Vec<(String, String)>> = None;
    for line in lines {
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Some(attributes(rest));
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            let a = attributes(rest);
            let kind = match attr(&a, "TYPE") {
                Some("AUDIO") => MediaType::Audio,
                Some("VIDEO") => MediaType::Video,
                Some("SUBTITLES") => MediaType::Subtitles,
                Some("CLOSED-CAPTIONS") => MediaType::ClosedCaptions,
                _ => continue,
            };
            m.renditions.push(Rendition {
                kind,
                group_id: attr(&a, "GROUP-ID").unwrap_or_default().to_string(),
                name: attr(&a, "NAME").unwrap_or_default().to_string(),
                language: attr(&a, "LANGUAGE").map(str::to_string),
                uri: attr(&a, "URI").map(|u| resolve(base, u)).transpose()?,
                default: attr(&a, "DEFAULT") == Some("YES"),
            });
        } else if let Some(rest) = line.strip_prefix("#EXT-X-SESSION-KEY:") {
            m.session_keys.push(parse_key(&attributes(rest), base)?);
        } else if !line.starts_with('#')
            && let Some(a) = pending.take()
        {
            let resolution = attr(&a, "RESOLUTION").and_then(|r| {
                let (w, h) = r.split_once(['x', 'X'])?;
                Some((w.parse().ok()?, h.parse().ok()?))
            });
            m.variants.push(Variant {
                uri: resolve(base, line)?,
                bandwidth: attr(&a, "BANDWIDTH")
                    .and_then(|b| b.parse().ok())
                    .unwrap_or(0),
                average_bandwidth: attr(&a, "AVERAGE-BANDWIDTH").and_then(|b| b.parse().ok()),
                resolution,
                codecs: attr(&a, "CODECS").map(str::to_string),
                frame_rate: attr(&a, "FRAME-RATE").and_then(|f| f.parse().ok()),
                audio: attr(&a, "AUDIO").map(str::to_string),
            });
        }
    }
    if m.variants.is_empty() {
        return Err(Error::Media("master playlist has no variants".into()));
    }
    Ok(m)
}

fn parse_media(lines: &[&str], base: &Url) -> Result<MediaPlaylist> {
    let mut p = MediaPlaylist {
        target_duration: 0.0,
        media_sequence: 0,
        segments: Vec::new(),
        end_list: false,
    };
    let mut key: Option<Key> = None;
    let mut map: Option<InitMap> = None;
    let mut duration: Option<f64> = None;
    let mut range: Option<ByteRange> = None;
    let mut discontinuity = false;
    // Where an offset-less byte range continues, per URI.
    let mut last_range_end: Option<(Url, u64)> = None;
    let mut pending_range: Option<&str> = None;

    for line in lines {
        if let Some(v) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            p.target_duration = v.trim().parse().unwrap_or(0.0);
        } else if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            p.media_sequence = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("#EXTINF:") {
            let d = v.split(',').next().unwrap_or("0").trim();
            duration = Some(
                d.parse()
                    .map_err(|_| Error::Media(format!("bad EXTINF {v}")))?,
            );
        } else if let Some(v) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            pending_range = Some(v);
        } else if let Some(v) = line.strip_prefix("#EXT-X-KEY:") {
            let k = parse_key(&attributes(v), base)?;
            key = (k.method != KeyMethod::None).then_some(k);
        } else if let Some(v) = line.strip_prefix("#EXT-X-MAP:") {
            let a = attributes(v);
            let uri = resolve(
                base,
                attr(&a, "URI").ok_or_else(|| Error::Media("EXT-X-MAP without URI".into()))?,
            )?;
            let byte_range = attr(&a, "BYTERANGE")
                .map(|r| parse_byte_range(r, 0))
                .transpose()?;
            map = Some(InitMap { uri, byte_range });
        } else if *line == "#EXT-X-DISCONTINUITY" {
            discontinuity = true;
        } else if *line == "#EXT-X-ENDLIST" {
            p.end_list = true;
        } else if !line.starts_with('#') {
            let uri = resolve(base, line)?;
            if let Some(r) = pending_range.take() {
                let next = match &last_range_end {
                    Some((u, end)) if *u == uri => *end,
                    _ if r.contains('@') => 0,
                    _ => {
                        return Err(Error::Media(
                            "implicit range needs the previous range of the same object".into(),
                        ));
                    }
                };
                let br = parse_byte_range(r, next)?;
                last_range_end = Some((uri.clone(), br.offset + br.length));
                range = Some(br);
            } else {
                last_range_end = None;
            }
            let sequence = p
                .media_sequence
                .checked_add(p.segments.len() as u64)
                .ok_or_else(|| Error::Media("media sequence overflow".into()))?;
            p.segments.push(MediaSegment {
                uri,
                duration: duration.take().unwrap_or(p.target_duration),
                byte_range: range.take(),
                key: key.clone(),
                map: map.clone(),
                sequence,
                discontinuity: std::mem::take(&mut discontinuity),
            });
        }
    }
    if p.segments.is_empty() {
        return Err(Error::Media("playlist has no segments".into()));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://cdn.example/v/master.m3u8?token=1").unwrap()
    }

    #[test]
    fn attribute_lists() {
        let a = attributes(
            r#"BANDWIDTH=1280000,CODECS="avc1.4d401f,mp4a.40.2",RESOLUTION=1280x720,NAME="a, b""#,
        );
        assert_eq!(attr(&a, "BANDWIDTH"), Some("1280000"));
        assert_eq!(attr(&a, "CODECS"), Some("avc1.4d401f,mp4a.40.2"));
        assert_eq!(attr(&a, "RESOLUTION"), Some("1280x720"));
        assert_eq!(attr(&a, "NAME"), Some("a, b"));
    }

    #[test]
    fn master_playlist() {
        let text = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aud",NAME="English",LANGUAGE="en",DEFAULT=YES,URI="audio/en.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aud",NAME="Deutsch",LANGUAGE="de",URI="audio/de.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,CODECS="avc1.4d401e",AUDIO="aud"
low/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2500000,AVERAGE-BANDWIDTH=2000000,RESOLUTION=1920x1080,FRAME-RATE=29.970,AUDIO="aud"
https://other.example/hi.m3u8
"#;
        let Playlist::Master(m) = parse(text, &base()).unwrap() else {
            panic!("expected master")
        };
        assert_eq!(m.variants.len(), 2);
        assert_eq!(
            m.variants[0].uri.as_str(),
            "https://cdn.example/v/low/index.m3u8"
        );
        assert_eq!(m.variants[0].resolution, Some((640, 360)));
        assert_eq!(m.variants[1].uri.as_str(), "https://other.example/hi.m3u8");
        assert_eq!(m.variants[1].average_bandwidth, Some(2_000_000));
        assert_eq!(m.variants[1].frame_rate, Some(29.97));
        assert_eq!(m.renditions.len(), 2);
        assert!(m.renditions[0].default);
        assert_eq!(
            m.renditions[1].uri.as_ref().unwrap().as_str(),
            "https://cdn.example/v/audio/de.m3u8"
        );
    }

    #[test]
    fn media_playlist_with_keys_ranges_and_map() {
        let text = r#"#EXTM3U
#EXT-X-VERSION:7
#EXT-X-TARGETDURATION:6
#EXT-X-MEDIA-SEQUENCE:100
#EXT-X-MAP:URI="init.mp4",BYTERANGE="720@0"
#EXTINF:6.0,
seg0.m4s
#EXT-X-KEY:METHOD=AES-128,URI="key.bin",IV=0x000102030405060708090a0b0c0d0e0f
#EXTINF:5.5,title
seg1.m4s
#EXT-X-KEY:METHOD=AES-128,URI="key2.bin"
#EXT-X-DISCONTINUITY
#EXTINF:4,
#EXT-X-BYTERANGE:1000@0
all.ts
#EXTINF:4,
#EXT-X-BYTERANGE:500
all.ts
#EXT-X-KEY:METHOD=NONE
#EXTINF:1,
last.ts
#EXT-X-ENDLIST
"#;
        let Playlist::Media(p) = parse(text, &base()).unwrap() else {
            panic!("expected media")
        };
        assert!(p.end_list);
        assert_eq!(p.segments.len(), 5);
        assert!((p.duration() - 20.5).abs() < 1e-9);
        let s = &p.segments;
        assert_eq!(s[0].uri.as_str(), "https://cdn.example/v/seg0.m4s");
        assert_eq!(
            s[0].map.as_ref().unwrap().byte_range,
            Some(ByteRange {
                offset: 0,
                length: 720
            })
        );
        assert!(s[0].key.is_none());
        assert_eq!(s[1].sequence, 101);
        assert_eq!(s[1].iv()[15], 0x0f);
        assert_eq!(
            s[1].key.as_ref().unwrap().uri.as_ref().unwrap().as_str(),
            "https://cdn.example/v/key.bin"
        );
        // No IV attribute: the sequence number is the IV.
        assert_eq!(s[2].iv(), 102u128.to_be_bytes());
        assert!(s[2].discontinuity);
        assert_eq!(
            s[2].byte_range,
            Some(ByteRange {
                offset: 0,
                length: 1000
            })
        );
        assert_eq!(
            s[3].byte_range,
            Some(ByteRange {
                offset: 1000,
                length: 500
            })
        );
        assert_eq!(s[3].byte_range.unwrap().header(), "bytes=1000-1499");
        assert!(s[4].key.is_none());
        for seg in s {
            if let Some(k) = &seg.key {
                k.check_drm().unwrap();
            }
        }
    }

    #[test]
    fn drm_is_detected() {
        let cases = [
            r#"#EXT-X-KEY:METHOD=SAMPLE-AES,URI="skd://abc",KEYFORMAT="com.apple.streamingkeydelivery""#,
            r#"#EXT-X-KEY:METHOD=SAMPLE-AES-CTR,URI="data:text/plain;base64,AAAA",KEYFORMAT="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed""#,
            r#"#EXT-X-KEY:METHOD=AES-128,URI="skd://x""#,
            r#"#EXT-X-KEY:METHOD=AES-128,URI="k",KEYFORMAT="com.microsoft.playready""#,
        ];
        for key in cases {
            let text = format!("#EXTM3U\n{key}\n#EXTINF:1,\na.ts\n#EXT-X-ENDLIST\n");
            let Playlist::Media(p) = parse(&text, &base()).unwrap() else {
                panic!()
            };
            let err = p.segments[0].key.as_ref().unwrap().check_drm().unwrap_err();
            assert!(matches!(err, Error::Drm(_)), "{key}: {err}");
        }
    }

    #[test]
    fn ranges_must_be_nonempty_and_contiguous_when_implicit() {
        for range in ["0@0", "2@18446744073709551615", "5"] {
            let text = format!(
                "#EXTM3U\n#EXT-X-BYTERANGE:1@0\nfirst.ts\n#EXT-X-BYTERANGE:{range}\nother.ts\n#EXT-X-ENDLIST\n"
            );
            assert!(parse(&text, &base()).is_err(), "{range}");
        }
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse("<html>", &base()).is_err());
        assert!(parse("#EXTM3U\n#EXT-X-ENDLIST\n", &base()).is_err());
        assert!(
            parse(
                "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\",IV=0xZZ\n#EXTINF:1,\na.ts",
                &base()
            )
            .is_err()
        );
    }
}
