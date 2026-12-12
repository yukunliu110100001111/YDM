//! Live download progress, shared between the download workers and observers
//! (CLI, UI). Readers take cheap snapshots; nothing here blocks the workers.

use std::sync::{
    Arc, RwLock,
    atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

/// One byte range `[start, end)` downloaded by one connection.
///
/// `pos` is the next byte to write (bytes `start..pos` are on disk). `end`
/// is atomic so that a range can later be split while it is being
/// downloaded (Phase 2 dynamic segmentation): the worker re-reads `end`
/// before every write.
#[derive(Debug)]
pub struct Segment {
    pub start: u64,
    pos: AtomicU64,
    end: AtomicU64,
}

impl Segment {
    pub fn new(start: u64, pos: u64, end: u64) -> Self {
        Self {
            start,
            pos: AtomicU64::new(pos),
            end: AtomicU64::new(end),
        }
    }

    pub fn pos(&self) -> u64 {
        self.pos.load(Ordering::Acquire)
    }

    pub fn end(&self) -> u64 {
        self.end.load(Ordering::Acquire)
    }

    pub(crate) fn set_pos(&self, pos: u64) {
        self.pos.store(pos, Ordering::Release);
    }

    pub fn remaining(&self) -> u64 {
        self.end().saturating_sub(self.pos())
    }

    pub fn is_done(&self) -> bool {
        self.pos() >= self.end()
    }

    pub fn snapshot(&self) -> SegmentState {
        SegmentState {
            start: self.start,
            pos: self.pos(),
            end: self.end(),
        }
    }
}

/// Plain-data copy of a [`Segment`]; also the on-disk format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentState {
    pub start: u64,
    pub pos: u64,
    pub end: u64,
}

impl SegmentState {
    pub fn downloaded(&self) -> u64 {
        self.pos.saturating_sub(self.start)
    }
}

/// Split `size` bytes into at most `connections` ranges of at least
/// `min_segment` bytes each (the last one may be shorter).
pub fn plan_segments(size: u64, connections: usize, min_segment: u64) -> Vec<SegmentState> {
    if size == 0 {
        return Vec::new();
    }
    let by_size = size.div_ceil(min_segment.max(1));
    let n = (connections.max(1) as u64).min(by_size).max(1);
    let step = size.div_ceil(n);
    (0..n)
        .map(|i| {
            let start = i * step;
            SegmentState {
                start,
                pos: start,
                end: ((i + 1) * step).min(size),
            }
        })
        .filter(|s| s.start < s.end)
        .collect()
}

/// Snapshot of a whole download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressSnapshot {
    /// Total size, if known.
    pub total: Option<u64>,
    /// Bytes on disk so far.
    pub downloaded: u64,
    /// Per-connection ranges (empty for single-stream downloads).
    pub segments: Vec<SegmentState>,
    /// Number of connections currently transferring.
    pub active_connections: usize,
}

/// Shared progress tracker for one download.
#[derive(Debug, Default)]
pub struct Progress {
    total: RwLock<Option<u64>>,
    segments: RwLock<Vec<Arc<Segment>>>,
    /// Bytes written by a single-stream (non-segmented) download.
    stream_bytes: AtomicU64,
    active: AtomicU64,
}

impl Progress {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        let segments: Vec<SegmentState> = self
            .segments
            .read()
            .map(|s| s.iter().map(|s| s.snapshot()).collect())
            .unwrap_or_default();
        let downloaded = if segments.is_empty() {
            self.stream_bytes.load(Ordering::Acquire)
        } else {
            segments.iter().map(SegmentState::downloaded).sum()
        };
        ProgressSnapshot {
            total: self.total.read().map(|t| *t).unwrap_or(None),
            downloaded,
            segments,
            active_connections: self.active.load(Ordering::Acquire) as usize,
        }
    }

    pub(crate) fn set_total(&self, total: Option<u64>) {
        if let Ok(mut t) = self.total.write() {
            *t = total;
        }
    }

    pub(crate) fn set_segments(&self, segs: Vec<Arc<Segment>>) {
        if let Ok(mut s) = self.segments.write() {
            *s = segs;
        }
    }

    pub(crate) fn set_stream_bytes(&self, n: u64) {
        self.stream_bytes.store(n, Ordering::Release);
    }

    pub(crate) fn connection_started(&self) {
        self.active.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn connection_finished(&self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_covers_file_exactly() {
        for (size, conns, min) in [
            (100u64, 8usize, 1u64),
            (1_000_003, 7, 1),
            (10, 3, 100),
            (1, 8, 1),
        ] {
            let p = plan_segments(size, conns, min);
            assert!(!p.is_empty());
            assert!(p.len() <= conns);
            assert_eq!(p[0].start, 0);
            assert_eq!(p.last().unwrap().end, size);
            for w in p.windows(2) {
                assert_eq!(w[0].end, w[1].start);
            }
        }
        assert!(plan_segments(0, 8, 1).is_empty());
    }

    #[test]
    fn plan_respects_min_segment() {
        assert_eq!(plan_segments(3 << 20, 8, 1 << 20).len(), 3);
        assert_eq!(plan_segments(100, 8, 1 << 20).len(), 1);
    }

    #[test]
    fn snapshot_sums_segments() {
        let p = Progress::new();
        p.set_total(Some(100));
        p.set_segments(vec![
            Arc::new(Segment::new(0, 10, 50)),
            Arc::new(Segment::new(50, 75, 100)),
        ]);
        let s = p.snapshot();
        assert_eq!(s.downloaded, 35);
        assert_eq!(s.total, Some(100));
    }
}
