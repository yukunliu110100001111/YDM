//! Human-readable formatting for the CLI.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use engine::SegmentState;

/// `1536` → `1.5 KiB`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// `3725s` → `1h02m05s`.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m{:02}s", s / 3600, (s % 3600) / 60, s % 60),
    }
}

/// Text bar showing which parts of the file are on disk.
pub fn segment_bar(segments: &[SegmentState], total: u64, width: usize) -> String {
    if segments.is_empty() || total == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(width + 2);
    out.push('[');
    for i in 0..width {
        // Byte at the middle of this cell.
        let at = ((i as u64 * 2 + 1) * total) / (width as u64 * 2);
        let done = segments.iter().any(|s| at >= s.start && at < s.pos);
        out.push(if done { '#' } else { '.' });
    }
    out.push(']');
    out
}

/// Moving-window average speed.
pub struct SpeedMeter {
    window: Duration,
    samples: VecDeque<(Instant, u64)>,
}

impl SpeedMeter {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            samples: VecDeque::new(),
        }
    }

    /// Record the current byte count; returns bytes per second.
    pub fn update(&mut self, downloaded: u64) -> f64 {
        let now = Instant::now();
        self.samples.push_back((now, downloaded));
        while let Some(&(t, _)) = self.samples.front() {
            if now.duration_since(t) > self.window && self.samples.len() > 2 {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        match (self.samples.front(), self.samples.back()) {
            (Some(&(t0, b0)), Some(&(t1, b1))) if t1 > t0 => {
                b1.saturating_sub(b0) as f64 / t1.duration_since(t0).as_secs_f64()
            }
            _ => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_formatting() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(10 << 20), "10.0 MiB");
    }

    #[test]
    fn duration_formatting() {
        assert_eq!(duration(Duration::from_secs(5)), "5s");
        assert_eq!(duration(Duration::from_secs(65)), "1m05s");
        assert_eq!(duration(Duration::from_secs(3725)), "1h02m05s");
    }

    #[test]
    fn bar() {
        let segs = [
            SegmentState {
                start: 0,
                pos: 50,
                end: 50,
            },
            SegmentState {
                start: 50,
                pos: 50,
                end: 100,
            },
        ];
        assert_eq!(segment_bar(&segs, 100, 4), "[##..]");
    }
}
