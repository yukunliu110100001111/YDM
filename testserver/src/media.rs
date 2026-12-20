//! Synthetic HLS streams for engine tests.
//!
//! Every URL carries the same query string, so the playlists can reference
//! each other with relative URIs.
//!
//! | param      | meaning                                              | default |
//! |------------|------------------------------------------------------|---------|
//! | `seed`     | content seed                                         | `1`     |
//! | `segments` | segments per track                                   | `5`     |
//! | `seg_size` | bytes per segment                                    | `64K`   |
//! | `audio`    | `1` adds a separate audio rendition                  | `0`     |
//! | `aes`      | `1` encrypts segments with AES-128 (key at `key.bin`) | `0`     |
//! | `drm`      | `1` marks the stream as SAMPLE-AES (DRM)             | `0`     |
//! | `map`      | `1` adds an `#EXT-X-MAP` init section                | `0`     |
//! | `br`       | `1` serves segments as byte ranges of one resource   | `0`     |
//! | `live`     | `1` omits `#EXT-X-ENDLIST`                           | `0`     |
//! | `rate`     | per-connection rate for segments                     | `0`     |
//! | `fail_seg` | segment index that fails ...                         | none    |
//! | `fail`     | ... for its first N requests (status 500)            | `0`     |
//! | `expire`   | after this many segment requests, answer 403         | none    |
//!
//! Content: segment `i` of track `t` is bytes `[i*seg_size, (i+1)*seg_size)`
//! of file [`track_seed`]`(seed, t)`; the init section is the first 100
//! bytes of file `track_seed(seed, t) + 50`. Use [`expected_track`] in tests.

use std::collections::HashMap;

use axum::{
    body::Body,
    extract::{Path, Query, RawQuery, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::{AppState, content, parse_size};

pub const INIT_SIZE: usize = 100;

/// Tracks: `v0` (low), `v1` (high), `a0` (audio).
pub fn track_seed(seed: u64, track: &str) -> u64 {
    let t = match track {
        "v0" => 0,
        "v1" => 1,
        _ => 10,
    };
    seed * 100 + t
}

/// 16-byte AES key for a seed.
pub fn aes_key(seed: u64) -> [u8; 16] {
    let mut k = [0u8; 16];
    content::fill(seed ^ 0xA5A5, 0, &mut k);
    k
}

/// IV used for segment `i`: explicit for even segments, the sequence number
/// (media sequence 0) for odd ones.
pub fn aes_iv(i: u64) -> [u8; 16] {
    if i.is_multiple_of(2) {
        let mut iv = [0u8; 16];
        content::fill(0x1111 + i, 0, &mut iv);
        iv
    } else {
        (i as u128).to_be_bytes()
    }
}

/// Expected decrypted bytes of a whole track (init section + segments).
pub fn expected_track(seed: u64, track: &str, segments: u64, seg_size: u64, map: bool) -> Vec<u8> {
    let s = track_seed(seed, track);
    let mut v = Vec::new();
    if map {
        v.extend(content::bytes(s + 50, 0, INIT_SIZE));
    }
    v.extend(content::bytes(s, 0, (segments * seg_size) as usize));
    v
}

#[derive(Debug, Clone)]
struct Opts {
    seed: u64,
    segments: u64,
    seg_size: u64,
    audio: bool,
    aes: bool,
    drm: bool,
    map: bool,
    br: bool,
    live: bool,
    rate: u64,
    fail_seg: Option<u64>,
    fail: u32,
    expire: Option<u32>,
}

fn opts(q: &HashMap<String, String>) -> Opts {
    let flag = |k: &str| q.get(k).is_some_and(|v| v == "1");
    let num = |k: &str, d: u64| q.get(k).and_then(|v| parse_size(v)).unwrap_or(d);
    Opts {
        seed: num("seed", 1),
        segments: num("segments", 5).max(1),
        seg_size: num("seg_size", 64 * 1024).max(16),
        audio: flag("audio"),
        aes: flag("aes"),
        drm: flag("drm"),
        map: flag("map"),
        br: flag("br"),
        live: flag("live"),
        rate: num("rate", 0),
        fail_seg: q.get("fail_seg").and_then(|v| v.parse().ok()),
        fail: q.get("fail").and_then(|v| v.parse().ok()).unwrap_or(0),
        expire: q.get("expire").and_then(|v| v.parse().ok()),
    }
}

fn playlist(body: String) -> Response {
    let mut r = body.into_response();
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.apple.mpegurl"),
    );
    r
}

pub(crate) async fn master(
    Query(q): Query<HashMap<String, String>>,
    RawQuery(raw): RawQuery,
) -> Response {
    let o = opts(&q);
    let qs = raw.map(|r| format!("?{r}")).unwrap_or_default();
    let mut m = String::from("#EXTM3U\n#EXT-X-VERSION:6\n");
    let audio_attr = if o.audio {
        m.push_str(&format!(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"a0/index.m3u8{qs}\"\n"
        ));
        ",AUDIO=\"aud\""
    } else {
        ""
    };
    m.push_str(&format!(
        "#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,CODECS=\"avc1.4d401e,mp4a.40.2\"{audio_attr}\nv0/index.m3u8{qs}\n"
    ));
    m.push_str(&format!(
        "#EXT-X-STREAM-INF:BANDWIDTH=2400000,RESOLUTION=1280x720,CODECS=\"avc1.4d401f,mp4a.40.2\"{audio_attr}\nv1/index.m3u8{qs}\n"
    ));
    playlist(m)
}

pub(crate) async fn media(
    Path(track): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    RawQuery(raw): RawQuery,
) -> Response {
    let o = opts(&q);
    let qs = raw.map(|r| format!("?{r}")).unwrap_or_default();
    let dur = 2.0;
    let mut m = format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{dur}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n"
    );
    if o.map {
        m.push_str(&format!("#EXT-X-MAP:URI=\"init.mp4{qs}\"\n"));
    }
    if o.drm {
        m.push_str("#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://drm-key\",KEYFORMAT=\"com.apple.streamingkeydelivery\",KEYFORMATVERSIONS=\"1\"\n");
    }
    for i in 0..o.segments {
        if o.aes {
            let iv = aes_iv(i);
            if i % 2 == 0 {
                let hex: String = iv.iter().map(|b| format!("{b:02x}")).collect();
                m.push_str(&format!(
                    "#EXT-X-KEY:METHOD=AES-128,URI=\"../key.bin{qs}\",IV=0x{hex}\n"
                ));
            } else {
                m.push_str(&format!(
                    "#EXT-X-KEY:METHOD=AES-128,URI=\"../key.bin{qs}\"\n"
                ));
            }
        }
        m.push_str(&format!("#EXTINF:{dur:.3},\n"));
        if o.br {
            m.push_str(&format!(
                "#EXT-X-BYTERANGE:{}@{}\nall.bin{qs}\n",
                o.seg_size,
                i * o.seg_size
            ));
        } else {
            m.push_str(&format!("seg/{i}{qs}\n"));
        }
    }
    if !o.live {
        m.push_str("#EXT-X-ENDLIST\n");
    }
    let _ = track;
    playlist(m)
}

pub(crate) async fn init(
    Path(track): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let o = opts(&q);
    content::bytes(track_seed(o.seed, &track) + 50, 0, INIT_SIZE).into_response()
}

pub(crate) async fn key(Query(q): Query<HashMap<String, String>>) -> Response {
    aes_key(opts(&q).seed).to_vec().into_response()
}

pub(crate) async fn segment(
    State(state): State<AppState>,
    Path((track, i)): Path<(String, u64)>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let o = opts(&q);
    if i >= o.segments {
        return StatusCode::NOT_FOUND.into_response();
    }
    let n = state.hit("hls-seg");
    if o.expire.is_some_and(|e| n > e) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if o.fail_seg == Some(i) && state.hit(&format!("hls-fail-{track}-{i}")) <= o.fail {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let seed = track_seed(o.seed, &track);
    let plain = content::bytes(seed, i * o.seg_size, o.seg_size as usize);
    let body = if o.aes {
        crate::crypt::encrypt(&aes_key(o.seed), &aes_iv(i), &plain)
    } else {
        plain
    };
    if o.rate == 0 {
        return body.into_response();
    }
    // Paced body.
    let rate = o.rate;
    let began = tokio::time::Instant::now();
    let stream = futures_util::stream::unfold(0usize, move |sent| {
        let body = body.clone();
        async move {
            if sent >= body.len() {
                return None;
            }
            let n = (body.len() - sent).min(16 * 1024);
            let due = began + std::time::Duration::from_secs_f64((sent + n) as f64 / rate as f64);
            tokio::time::sleep_until(due).await;
            Some((
                Ok::<_, std::io::Error>(bytes::Bytes::copy_from_slice(&body[sent..sent + n])),
                sent + n,
            ))
        }
    });
    Body::from_stream(stream).into_response()
}

/// Byte-range mode: all segments of a track as one resource.
pub(crate) async fn all(
    state: State<AppState>,
    Path(track): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    let o = opts(&q);
    let mut fq = HashMap::new();
    fq.insert("size".to_string(), (o.segments * o.seg_size).to_string());
    fq.insert("seed".to_string(), track_seed(o.seed, &track).to_string());
    crate::file_handler(
        state,
        axum::http::Method::GET,
        axum::http::Uri::from_static("/file"),
        headers,
        Query(fq),
    )
    .await
}

/// DASH manifest over the same tracks and segments as the HLS routes
/// (representations `v0`, `v1`, `a0`; segment numbers start at 0).
///
/// Extra params: `mode` = `template` (default, `@duration`), `timeline`,
/// `list` (byte ranges of one resource) or `base` (one whole file per
/// representation, no init section); `drm=1` adds `ContentProtection`.
pub(crate) async fn dash(
    Query(q): Query<HashMap<String, String>>,
    RawQuery(raw): RawQuery,
) -> Response {
    let o = opts(&q);
    let mode = q.get("mode").map(String::as_str).unwrap_or("template");
    let qs = raw
        .map(|r| format!("?{}", r.replace('&', "&amp;")))
        .unwrap_or_default();
    let secs = o.segments * 2;
    let rep = |id: &str, attrs: &str| -> String {
        let inner = match mode {
            "list" => {
                let mut s = format!(
                    "<SegmentList><Initialization sourceURL=\"../hls/{id}/init.mp4{qs}\"/>"
                );
                for i in 0..o.segments {
                    s.push_str(&format!(
                        "<SegmentURL media=\"../hls/{id}/all.bin{qs}\" mediaRange=\"{}-{}\"/>",
                        i * o.seg_size,
                        (i + 1) * o.seg_size - 1
                    ));
                }
                s + "</SegmentList>"
            }
            "base" => format!(
                "<BaseURL>../hls/{id}/all.bin{qs}</BaseURL><SegmentBase indexRange=\"0-99\"/>"
            ),
            _ => String::new(),
        };
        format!("<Representation id=\"{id}\" {attrs}>{inner}</Representation>")
    };
    let template = match mode {
        "timeline" => format!(
            "<SegmentTemplate timescale=\"1000\" startNumber=\"0\" initialization=\"../hls/$RepresentationID$/init.mp4{qs}\" media=\"../hls/$RepresentationID$/seg/$Number${qs}\"><SegmentTimeline><S t=\"0\" d=\"2000\" r=\"{}\"/></SegmentTimeline></SegmentTemplate>",
            o.segments - 1
        ),
        "template" => format!(
            "<SegmentTemplate timescale=\"1000\" duration=\"2000\" startNumber=\"0\" initialization=\"../hls/$RepresentationID$/init.mp4{qs}\" media=\"../hls/$RepresentationID$/seg/$Number${qs}\"/>"
        ),
        _ => String::new(),
    };
    let drm = if o.drm {
        "<ContentProtection schemeIdUri=\"urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed\"/>"
    } else {
        ""
    };
    let mut m = format!(
        "<?xml version=\"1.0\"?>\n<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" mediaPresentationDuration=\"PT{secs}S\"><Period>"
    );
    m.push_str(&format!(
        "<AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">{drm}{template}"
    ));
    m.push_str(&rep(
        "v0",
        "bandwidth=\"800000\" width=\"640\" height=\"360\"",
    ));
    m.push_str(&rep(
        "v1",
        "bandwidth=\"2400000\" width=\"1280\" height=\"720\"",
    ));
    m.push_str("</AdaptationSet>");
    if o.audio {
        m.push_str(&format!(
            "<AdaptationSet contentType=\"audio\" mimeType=\"audio/mp4\" lang=\"en\">{template}"
        ));
        m.push_str(&rep("a0", "bandwidth=\"128000\""));
        m.push_str("</AdaptationSet>");
    }
    m.push_str("</Period></MPD>\n");
    let mut r = m.into_response();
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/dash+xml"),
    );
    r
}
