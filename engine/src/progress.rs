//! Live download progress, shared between the download workers and observers
//! (CLI, UI). Readers take cheap snapshots; nothing here blocks the workers.

use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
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
    /// End of a positioned write that may still be on the blocking pool.
    /// Splits must respect it, but checkpoints must only use committed pos.
    reserved: Mutex<u64>,
    end: AtomicU64,
    /// A connection is working on this segment.
    claimed: AtomicBool,
    /// Ask the owning connection to drop and reconnect (slow connection).
    restart: AtomicBool,
}

impl Segment {
    pub fn new(start: u64, pos: u64, end: u64) -> Self {
        Self {
            start,
            pos: AtomicU64::new(pos),
            reserved: Mutex::new(pos),
            end: AtomicU64::new(end),
            claimed: AtomicBool::new(false),
            restart: AtomicBool::new(false),
        }
    }

    /// Next byte to download (never beyond `end`).
    pub fn pos(&self) -> u64 {
        self.pos.load(Ordering::Acquire).min(self.end())
    }

    pub fn end(&self) -> u64 {
        self.end.load(Ordering::Acquire)
    }

    pub(crate) fn reserve_write(&self, pos: u64, len: usize) -> usize {
        let mut reserved = self
            .reserved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let end = self.end().min(pos.saturating_add(len as u64));
        *reserved = end;
        end.saturating_sub(pos) as usize
    }

    pub(crate) fn set_pos(&self, pos: u64) {
        self.pos.store(pos, Ordering::Release);
    }

    pub fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::Acquire)
    }

    pub(crate) fn release(&self) {
        self.claimed.store(false, Ordering::Release);
    }

    pub(crate) fn request_restart(&self) {
        self.restart.store(true, Ordering::Release);
    }

    pub(crate) fn take_restart(&self) -> bool {
        self.restart.swap(false, Ordering::AcqRel)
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<crate::LinkSnapshot>,
    /// Total size, if known.
    pub total: Option<u64>,
    /// Bytes on disk so far.
    pub downloaded: u64,
    /// Per-connection ranges (empty for single-stream downloads).
    pub segments: Vec<SegmentState>,
    /// Number of connections currently transferring.
    pub active_connections: usize,
    /// Media downloads: finished and total playlist segments (0 otherwise).
    #[serde(default)]
    pub parts_done: u64,
    #[serde(default)]
    pub parts_total: u64,
}

/// Shared progress tracker for one download.
#[derive(Debug, Default)]
pub struct Progress {
    links: RwLock<Option<Arc<crate::multipath::Pool>>>,
    total: RwLock<Option<u64>>,
    segments: RwLock<Vec<Arc<Segment>>>,
    /// Bytes written by a single-stream (non-segmented) download.
    stream_bytes: AtomicU64,
    active: AtomicU64,
    parts_done: AtomicU64,
    parts_total: AtomicU64,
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
            links: self
                .links
                .read()
                .ok()
                .and_then(|p| p.as_ref().map(|pool| pool.snapshots()))
                .unwrap_or_default(),
            total: self.total.read().map(|t| *t).unwrap_or(None),
            downloaded,
            segments,
            active_connections: self.active.load(Ordering::Acquire) as usize,
            parts_done: self.parts_done.load(Ordering::Acquire),
            parts_total: self.parts_total.load(Ordering::Acquire),
        }
    }

    pub(crate) fn set_links(&self, links: Option<Arc<crate::multipath::Pool>>) {
        if let Ok(mut active) = self.links.write() {
            *active = links;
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

    pub(crate) fn segments(&self) -> Vec<Arc<Segment>> {
        self.segments.read().map(|s| s.clone()).unwrap_or_default()
    }

    /// Give an idle connection something to do (SPEC §3.2):
    ///
    /// 1. an unfinished segment nobody is working on, else
    /// 2. split the segment with the most bytes left at the midpoint of its
    ///    remaining range, if that remainder exceeds `min_split`; the
    ///    original connection keeps the first half, the caller gets the
    ///    second half.
    ///
    /// Returns `None` when there is nothing worth taking.
    pub(crate) fn claim_work(&self, min_split: u64) -> Option<Arc<Segment>> {
        let mut segs = self.segments.write().ok()?;
        for s in segs.iter() {
            if !s.is_done()
                && s.claimed
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Some(s.clone());
            }
        }
        let (idx, victim) = segs
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_claimed())
            .max_by_key(|(_, s)| s.remaining())?;
        let reserved = victim.reserved.lock().ok()?;
        let old_end = victim.end();
        let pos = victim.pos().max(*reserved);
        let remaining = old_end.saturating_sub(pos);
        if remaining <= min_split.max(1) {
            return None;
        }
        let mid = pos + remaining / 2;
        victim.end.store(mid, Ordering::Release);
        drop(reserved);
        let new = Arc::new(Segment::new(mid, mid, old_end));
        new.claimed.store(true, Ordering::Release);
        segs.insert(idx + 1, new.clone());
        Some(new)
    }

    pub(crate) fn set_stream_bytes(&self, n: u64) {
        self.stream_bytes.store(n, Ordering::Release);
    }

    pub(crate) fn add_stream_bytes(&self, n: u64) {
        self.stream_bytes.fetch_add(n, Ordering::AcqRel);
    }

    pub(crate) fn sub_stream_bytes(&self, n: u64) {
        self.stream_bytes.fetch_sub(n, Ordering::AcqRel);
    }

    pub(crate) fn set_parts(&self, done: u64, total: u64) {
        self.parts_done.store(done, Ordering::Release);
        self.parts_total.store(total, Ordering::Release);
    }

    pub(crate) fn part_done(&self) -> u64 {
        self.parts_done.fetch_add(1, Ordering::AcqRel) + 1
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
    fn claim_prefers_unclaimed_then_splits_largest() {
        let p = Progress::new();
        p.set_segments(vec![
            Arc::new(Segment::new(0, 0, 100)),
            Arc::new(Segment::new(100, 100, 1000)),
        ]);
        let a = p.claim_work(10).unwrap();
        let b = p.claim_work(10).unwrap();
        assert_eq!((a.start, b.start), (0, 100));
        // Both claimed: next call splits the larger one (900 left) at 550.
        let c = p.claim_work(10).unwrap();
        assert_eq!((c.start, c.end()), (550, 1000));
        assert_eq!(b.end(), 550);
        let snap = p.snapshot();
        assert_eq!(snap.segments.len(), 3);
        assert_eq!(snap.segments[1].end, snap.segments[2].start);
        // Nothing worth splitting below the threshold.
        assert!(p.claim_work(10_000).is_none());
    }

    #[test]
    fn in_flight_writes_are_excluded_from_splits_and_checkpoints() {
        let p = Progress::new();
        p.set_segments(vec![Arc::new(Segment::new(0, 0, 100))]);
        let worker = p.claim_work(1).unwrap();
        assert_eq!(worker.reserve_write(0, 80), 80);
        let next = p.claim_work(1).unwrap();
        assert_eq!(next.start, 90);
        assert_eq!(p.snapshot().downloaded, 0);
        worker.set_pos(80);
        assert_eq!(p.claim_work(1).unwrap().start, 95);
        assert_eq!(worker.reserve_write(80, 20), 10);
    }

    #[test]
    fn position_is_clamped_to_end() {
        let s = Segment::new(0, 0, 100);
        s.set_pos(150);
        assert_eq!(s.pos(), 100);
        assert!(s.is_done());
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
