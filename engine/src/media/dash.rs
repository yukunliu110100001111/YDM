//! MPEG-DASH manifests (static/VOD): representations and their segment URLs
//! from `SegmentTemplate` (with or without `SegmentTimeline`),
//! `SegmentList`, `SegmentBase` or a plain `BaseURL`.

use reqwest::Url;
use roxmltree::{Document, Node};

use super::fetch::Part;
use super::hls::ByteRange;
use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    Video,
    Audio,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Representation {
    pub id: String,
    pub kind: ContentKind,
    pub bandwidth: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub codecs: Option<String>,
    pub mime: Option<String>,
    pub lang: Option<String>,
    pub init: Option<Part>,
    pub parts: Vec<Part>,
}

impl Representation {
    /// File extension for the joined track.
    pub fn ext(&self) -> &'static str {
        let webm = self.mime.as_deref().is_some_and(|m| m.contains("webm"));
        match (self.kind, webm) {
            (_, true) => "webm",
            (ContentKind::Audio, false) => "m4a",
            _ => "mp4",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub duration: Option<f64>,
    pub representations: Vec<Representation>,
}

/// Parse `PT1H2M3.5S` style durations (days allowed, years/months not).
pub fn parse_duration(s: &str) -> Option<f64> {
    let s = s.trim().strip_prefix('P')?;
    let (date, time) = match s.split_once('T') {
        Some((d, t)) => (d, t),
        None => (s, ""),
    };
    let mut secs = 0.0;
    let mut num = String::new();
    for c in date.chars() {
        match c {
            'D' => {
                secs += num.parse::<f64>().ok()? * 86400.0;
                num.clear();
            }
            c if c.is_ascii_digit() || c == '.' => num.push(c),
            _ => return None,
        }
    }
    if !num.is_empty() {
        return None;
    }
    for c in time.chars() {
        let mult = match c {
            'H' => 3600.0,
            'M' => 60.0,
            'S' => 1.0,
            c if c.is_ascii_digit() || c == '.' => {
                num.push(c);
                continue;
            }
            _ => return None,
        };
        secs += num.parse::<f64>().ok()? * mult;
        num.clear();
    }
    Some(secs)
}

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
}

fn children<'a, 'i: 'a>(n: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    n.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}

fn resolve_base(base: &Url, n: Node<'_, '_>) -> Result<Url> {
    match child(n, "BaseURL").and_then(|b| b.text()) {
        Some(t) => base
            .join(t.trim())
            .map_err(|e| Error::Media(format!("bad BaseURL {t:?}: {e}"))),
        None => Ok(base.clone()),
    }
}

fn parse_range(s: &str) -> Result<ByteRange> {
    let bad = || Error::Media(format!("bad byte range {s}"));
    let (a, b) = s.split_once('-').ok_or_else(bad)?;
    let a: u64 = a.trim().parse().map_err(|_| bad())?;
    let b: u64 = b.trim().parse().map_err(|_| bad())?;
    if b < a || b == u64::MAX {
        return Err(bad());
    }
    Ok(ByteRange {
        offset: a,
        length: b - a + 1,
    })
}

/// Expand `$RepresentationID$`, `$Number%05d$`, `$Bandwidth$`, `$Time$`, `$$`.
pub fn expand_template(t: &str, id: &str, number: u64, bandwidth: u64, time: u64) -> String {
    let mut out = String::new();
    let mut rest = t;
    while let Some(start) = rest.find('$') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('$') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let tag = &after[..end];
        let (name, fmt) = match tag.split_once('%') {
            Some((n, f)) => (n, Some(f)),
            None => (tag, None),
        };
        let num = |v: u64| match fmt.and_then(|f| f.trim_end_matches('d').parse::<usize>().ok()) {
            Some(w) => format!("{v:0w$}"),
            None => v.to_string(),
        };
        match name {
            "" => out.push('$'),
            "RepresentationID" => out.push_str(id),
            "Number" => out.push_str(&num(number)),
            "Bandwidth" => out.push_str(&num(bandwidth)),
            "Time" => out.push_str(&num(time)),
            _ => {
                out.push('$');
                out.push_str(tag);
                out.push('$');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Attribute lookup on the representation first, then the adaptation set.
fn attr_of<'a>(nodes: &[Option<Node<'a, '_>>], name: &str) -> Option<&'a str> {
    nodes.iter().flatten().find_map(|n| n.attribute(name))
}

fn has_drm(nodes: &[Node<'_, '_>]) -> bool {
    nodes
        .iter()
        .any(|n| children(*n, "ContentProtection").next().is_some())
}

pub fn parse(text: &str, base: &Url) -> Result<Manifest> {
    let doc = Document::parse(text).map_err(|e| Error::Media(format!("invalid MPD: {e}")))?;
    let mpd = doc.root_element();
    if mpd.tag_name().name() != "MPD" {
        return Err(Error::Media("not a DASH manifest".into()));
    }
    if mpd.attribute("type") == Some("dynamic") {
        return Err(Error::Media("live streams are not supported".into()));
    }
    let periods: Vec<_> = children(mpd, "Period").collect();
    let period = match periods.as_slice() {
        [p] => *p,
        [] => return Err(Error::Media("MPD has no Period".into())),
        _ => {
            return Err(Error::Media(
                "multi-period DASH manifests are not supported".into(),
            ));
        }
    };
    let duration = period
        .attribute("duration")
        .or_else(|| mpd.attribute("mediaPresentationDuration"))
        .and_then(parse_duration);
    let base = resolve_base(&resolve_base(base, mpd)?, period)?;

    let mut reps = Vec::new();
    let mut drm = false;
    for set in children(period, "AdaptationSet") {
        let set_base = resolve_base(&base, set)?;
        for rep in children(set, "Representation") {
            if has_drm(&[set, rep]) {
                drm = true;
                continue;
            }
            let nodes = [Some(rep), Some(set)];
            let mime = attr_of(&nodes, "mimeType").map(str::to_string);
            let content = attr_of(&nodes, "contentType")
                .map(str::to_string)
                .or_else(|| {
                    mime.as_deref()
                        .and_then(|m| m.split('/').next())
                        .map(str::to_string)
                });
            let kind = match content.as_deref() {
                Some("video") => ContentKind::Video,
                Some("audio") => ContentKind::Audio,
                _ => ContentKind::Other,
            };
            let id = rep.attribute("id").unwrap_or_default().to_string();
            let bandwidth = rep
                .attribute("bandwidth")
                .and_then(|b| b.parse().ok())
                .unwrap_or(0);
            let rep_base = resolve_base(&set_base, rep)?;
            let (init, parts) = segments(&nodes, &rep_base, &id, bandwidth, duration)?;
            reps.push(Representation {
                id,
                kind,
                bandwidth,
                width: attr_of(&nodes, "width").and_then(|v| v.parse().ok()),
                height: attr_of(&nodes, "height").and_then(|v| v.parse().ok()),
                codecs: attr_of(&nodes, "codecs").map(str::to_string),
                mime,
                lang: attr_of(&nodes, "lang").map(str::to_string),
                init,
                parts,
            });
        }
    }
    if reps.is_empty() {
        if drm {
            return Err(Error::Drm("DASH ContentProtection".into()));
        }
        return Err(Error::Media("MPD has no representations".into()));
    }
    Ok(Manifest {
        duration,
        representations: reps,
    })
}

fn url(base: &Url, rel: &str) -> Result<Url> {
    base.join(rel.trim())
        .map_err(|e| Error::Media(format!("bad segment URL {rel:?}: {e}")))
}

type Segments = (Option<Part>, Vec<Part>);

fn segments(
    nodes: &[Option<Node<'_, '_>>; 2],
    base: &Url,
    id: &str,
    bandwidth: u64,
    duration: Option<f64>,
) -> Result<Segments> {
    let [rep, set] = nodes;
    let tmpl = [
        rep.and_then(|n| child(n, "SegmentTemplate")),
        set.and_then(|n| child(n, "SegmentTemplate")),
    ];
    if tmpl.iter().any(Option::is_some) {
        return template(&tmpl, base, id, bandwidth, duration);
    }
    let list = rep
        .and_then(|n| child(n, "SegmentList"))
        .or_else(|| set.and_then(|n| child(n, "SegmentList")));
    if let Some(list) = list {
        let init = match child(list, "Initialization") {
            Some(i) => Some(Part {
                url: match i.attribute("sourceURL") {
                    Some(s) => url(base, s)?,
                    None => base.clone(),
                },
                range: i.attribute("range").map(parse_range).transpose()?,
                key: None,
            }),
            None => None,
        };
        let parts = children(list, "SegmentURL")
            .map(|s| {
                Ok(Part {
                    url: match s.attribute("media") {
                        Some(m) => url(base, m)?,
                        None => base.clone(),
                    },
                    range: s.attribute("mediaRange").map(parse_range).transpose()?,
                    key: None,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if parts.is_empty() {
            return Err(Error::Media("empty SegmentList".into()));
        }
        return Ok((init, parts));
    }
    // SegmentBase or nothing: the BaseURL is the whole file.
    Ok((None, vec![Part::new(base.clone())]))
}

fn template(
    tmpl: &[Option<Node<'_, '_>>; 2],
    base: &Url,
    id: &str,
    bandwidth: u64,
    duration: Option<f64>,
) -> Result<Segments> {
    let get = |name: &str| attr_of(tmpl, name);
    let media = get("media").ok_or_else(|| Error::Media("SegmentTemplate without media".into()))?;
    let timescale: u64 = get("timescale")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
        .max(1);
    let start: u64 = get("startNumber").and_then(|v| v.parse().ok()).unwrap_or(1);
    let init = match get("initialization") {
        Some(i) => Some(Part::new(url(
            base,
            &expand_template(i, id, 0, bandwidth, 0),
        )?)),
        None => None,
    };
    let timeline = tmpl
        .iter()
        .flatten()
        .find_map(|t| child(*t, "SegmentTimeline"));
    let mut parts = Vec::new();
    let mut push = |number: u64, time: u64| -> Result<()> {
        parts.push(Part::new(url(
            base,
            &expand_template(media, id, number, bandwidth, time),
        )?));
        Ok(())
    };
    if let Some(tl) = timeline {
        let end = duration.map(|d| (d * timescale as f64).round() as u64);
        let mut t = 0u64;
        let mut number = start;
        let entries: Vec<_> = children(tl, "S").collect();
        for (i, s) in entries.iter().enumerate() {
            if let Some(v) = s.attribute("t").and_then(|v| v.parse().ok()) {
                t = v;
            }
            let d: u64 = s
                .attribute("d")
                .and_then(|v| v.parse().ok())
                .filter(|d| *d > 0)
                .ok_or_else(|| Error::Media("SegmentTimeline S without d".into()))?;
            let r: i64 = s.attribute("r").and_then(|v| v.parse().ok()).unwrap_or(0);
            let repeats = if r >= 0 {
                r as u64 + 1
            } else {
                // Until the next S@t or the end of the period.
                let until = entries
                    .get(i + 1)
                    .and_then(|n| n.attribute("t"))
                    .and_then(|v| v.parse().ok())
                    .or(end)
                    .ok_or_else(|| Error::Media("open-ended S@r without duration".into()))?;
                until.saturating_sub(t).div_ceil(d)
            };
            for _ in 0..repeats {
                push(number, t)?;
                t += d;
                number += 1;
            }
        }
    } else {
        let seg: u64 = get("duration")
            .and_then(|v| v.parse().ok())
            .filter(|d| *d > 0)
            .ok_or_else(|| Error::Media("SegmentTemplate without duration or timeline".into()))?;
        let total = duration.ok_or_else(|| Error::Media("MPD has no duration".into()))?;
        let count = ((total * timescale as f64) / seg as f64).ceil().max(1.0) as u64;
        for i in 0..count {
            push(start + i, i * seg)?;
        }
    }
    Ok((init, parts))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://cdn.example/v/manifest.mpd").unwrap()
    }

    #[test]
    fn range_must_have_a_representable_exclusive_end() {
        assert!(parse_range("0-18446744073709551615").is_err());
    }

    #[test]
    fn durations_and_templates() {
        assert_eq!(parse_duration("PT1H2M3.5S"), Some(3723.5));
        assert_eq!(parse_duration("PT10S"), Some(10.0));
        assert_eq!(parse_duration("P1DT1S"), Some(86401.0));
        assert_eq!(parse_duration("1S"), None);
        assert_eq!(
            expand_template(
                "$RepresentationID$/s-$Number%05d$-$Time$-$Bandwidth$$$.m4s",
                "v1",
                7,
                800,
                1234
            ),
            "v1/s-00007-1234-800$.m4s"
        );
        assert_eq!(expand_template("a$Unknown$b", "x", 1, 1, 1), "a$Unknown$b");
    }

    #[test]
    fn template_with_duration_and_timeline() {
        let mpd = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT9.5S">
  <BaseURL>media/</BaseURL>
  <Period>
    <AdaptationSet contentType="video" mimeType="video/mp4">
      <SegmentTemplate timescale="1000" duration="2000" startNumber="1"
        initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/$Number$.m4s"/>
      <Representation id="720" bandwidth="2400000" width="1280" height="720" codecs="avc1.4d401f"/>
      <Representation id="360" bandwidth="800000" width="640" height="360"/>
    </AdaptationSet>
    <AdaptationSet mimeType="audio/mp4" lang="en">
      <Representation id="aud" bandwidth="128000">
        <SegmentTemplate timescale="48000" initialization="a/init.mp4" media="a/$Time$.m4s">
          <SegmentTimeline><S t="0" d="96000" r="2"/><S d="48000"/><S d="24000" r="-1"/></SegmentTimeline>
        </SegmentTemplate>
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>"#;
        let m = parse(mpd, &base()).unwrap();
        assert_eq!(m.duration, Some(9.5));
        let v = &m.representations[0];
        assert_eq!(
            (v.kind, v.height, v.id.as_str()),
            (ContentKind::Video, Some(720), "720")
        );
        assert_eq!(
            v.init.as_ref().unwrap().url.as_str(),
            "https://cdn.example/v/media/720/init.mp4"
        );
        assert_eq!(v.parts.len(), 5, "ceil(9.5/2)");
        assert_eq!(
            v.parts[4].url.as_str(),
            "https://cdn.example/v/media/720/5.m4s"
        );
        let a = &m.representations[2];
        assert_eq!(
            (a.kind, a.lang.as_deref(), a.ext()),
            (ContentKind::Audio, Some("en"), "m4a")
        );
        // 3×2 s + 1 s, then 0.5 s pieces until 9.5 s: 5 more.
        let times: Vec<&str> = a
            .parts
            .iter()
            .map(|p| p.url.path().rsplit('/').next().unwrap())
            .collect();
        assert_eq!(
            times,
            [
                "0.m4s",
                "96000.m4s",
                "192000.m4s",
                "288000.m4s",
                "336000.m4s",
                "360000.m4s",
                "384000.m4s",
                "408000.m4s",
                "432000.m4s"
            ]
        );
    }

    #[test]
    fn segment_list_base_and_drm() {
        let mpd = r#"<MPD type="static" mediaPresentationDuration="PT4S"><Period>
  <AdaptationSet mimeType="video/mp4">
    <Representation id="list" bandwidth="1">
      <SegmentList><Initialization sourceURL="init.mp4"/>
        <SegmentURL media="all.mp4" mediaRange="0-99"/><SegmentURL media="all.mp4" mediaRange="100-249"/>
      </SegmentList>
    </Representation>
    <Representation id="whole" bandwidth="2"><BaseURL>https://other/whole.mp4</BaseURL>
      <SegmentBase indexRange="0-100"/></Representation>
  </AdaptationSet>
  <AdaptationSet mimeType="video/mp4">
    <ContentProtection schemeIdUri="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"/>
    <Representation id="drm" bandwidth="3"/>
  </AdaptationSet>
</Period></MPD>"#;
        let m = parse(mpd, &base()).unwrap();
        assert_eq!(m.representations.len(), 2, "DRM set skipped");
        let l = &m.representations[0];
        assert_eq!(
            l.parts[1].range,
            Some(ByteRange {
                offset: 100,
                length: 150
            })
        );
        assert_eq!(
            l.init.as_ref().unwrap().url.as_str(),
            "https://cdn.example/v/init.mp4"
        );
        let w = &m.representations[1];
        assert_eq!(
            w.parts,
            vec![Part::new(Url::parse("https://other/whole.mp4").unwrap())]
        );

        let only_drm = r#"<MPD type="static"><Period><AdaptationSet>
          <ContentProtection schemeIdUri="urn:mpeg:dash:mp4protection:2011" value="cenc"/>
          <Representation id="x" bandwidth="1"/></AdaptationSet></Period></MPD>"#;
        assert!(matches!(parse(only_drm, &base()), Err(Error::Drm(_))));
        assert!(parse(r#"<MPD type="dynamic"><Period/></MPD>"#, &base()).is_err());
        assert!(parse("<html/>", &base()).is_err());
    }
}
