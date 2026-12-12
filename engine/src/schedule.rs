//! Scheduled queues (SPEC §4): start and/or stop a queue at set times on
//! chosen weekdays; when a queue started by a schedule has nothing left
//! to do, optionally put the Mac to sleep, shut it down or quit YDM.
//!
//! The engine decides *when*; carrying out sleep / shutdown / quit is up
//! to the app ([`Outcome::WhenDone`]).

use serde::{Deserialize, Serialize};

use crate::{Manager, QueueId, Result, TaskStatus};

/// What to do once a scheduled queue has finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AfterDone {
    #[default]
    Nothing,
    Sleep,
    Shutdown,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    pub enabled: bool,
    pub queue: QueueId,
    /// `HH:MM` (24 h, local time) to start the queue; empty = never.
    pub start: String,
    /// `HH:MM` to stop (pause) the queue; empty = never.
    pub stop: String,
    /// Weekdays, 0 = Monday … 6 = Sunday; empty = every day.
    pub days: Vec<u8>,
    pub when_done: AfterDone,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            enabled: false,
            queue: crate::DEFAULT_QUEUE,
            start: String::new(),
            stop: String::new(),
            days: Vec::new(),
            when_done: AfterDone::Nothing,
        }
    }
}

/// Local wall-clock time, to the minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalTime {
    /// 0 = Monday … 6 = Sunday.
    pub weekday: u8,
    /// Minutes since midnight.
    pub minute: u16,
}

impl LocalTime {
    pub fn new(weekday: u8, hour: u16, minute: u16) -> Self {
        Self {
            weekday: weekday % 7,
            minute: hour * 60 + minute,
        }
    }

    /// Minutes since Monday 00:00.
    fn week_minute(self) -> u32 {
        u32::from(self.weekday) * 1440 + u32::from(self.minute)
    }
}

/// Parse `HH:MM`.
pub fn parse_hhmm(s: &str) -> Option<u16> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u16, u16) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Started(QueueId),
    Stopped(QueueId),
    /// A queue started by a schedule finished; carry out `AfterDone`.
    WhenDone(AfterDone),
}

impl Schedule {
    /// Whether `at` (`HH:MM`) on an allowed weekday lies in `(prev, now]`.
    /// Ticks that are more than an hour apart (the Mac slept) only fire
    /// times within the last hour, so waking up doesn't replay old events.
    fn crossed(&self, at: &str, prev: LocalTime, now: LocalTime) -> bool {
        let Some(m) = parse_hhmm(at) else {
            return false;
        };
        let (p, n) = (prev.week_minute(), now.week_minute());
        let week = 7 * 1440;
        let span = (n + week - p) % week;
        if span == 0 {
            return false;
        }
        let window = span.min(60);
        // Today's and yesterday's occurrence (the window may cross midnight).
        (0..2).any(|back| {
            let day = (u32::from(now.weekday) + 7 - back) % 7;
            if !self.days.is_empty() && !self.days.contains(&(day as u8)) {
                return false;
            }
            let t = day * 1440 + u32::from(m);
            (n + week - t) % week < window
        })
    }
}

/// Runs the schedules: call [`tick`](Self::tick) every ~20 s.
#[derive(Debug, Default)]
pub struct Runner {
    prev: Option<LocalTime>,
    /// Queues started by a schedule that want an after-done action.
    armed: Vec<(QueueId, AfterDone)>,
}

/// Whether a queue still has work (queued, running or about to retry).
pub fn queue_busy(m: &Manager, queue: QueueId) -> Result<bool> {
    Ok(m.tasks()?.iter().any(|t| {
        t.queue == queue && matches!(t.status, TaskStatus::Queued | TaskStatus::Downloading)
    }) || m.has_pending_retries(queue)?)
}

impl Runner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues waiting for an after-done action.
    pub fn armed(&self) -> &[(QueueId, AfterDone)] {
        &self.armed
    }

    pub async fn tick(
        &mut self,
        m: &Manager,
        schedules: &[Schedule],
        now: LocalTime,
    ) -> Result<Vec<Outcome>> {
        let mut out = Vec::new();
        if let Some(prev) = self.prev {
            for s in schedules.iter().filter(|s| s.enabled) {
                if s.crossed(&s.stop, prev, now) {
                    m.stop_queue(s.queue).await?;
                    self.armed.retain(|(q, _)| *q != s.queue);
                    out.push(Outcome::Stopped(s.queue));
                }
                if s.crossed(&s.start, prev, now) {
                    m.start_queue(s.queue)?;
                    out.push(Outcome::Started(s.queue));
                    if s.when_done != AfterDone::Nothing {
                        self.armed.retain(|(q, _)| *q != s.queue);
                        self.armed.push((s.queue, s.when_done));
                    }
                }
            }
        }
        self.prev = Some(now);
        // Only consider "done" once started tasks had a chance to be picked up.
        if !out.iter().any(|o| matches!(o, Outcome::Started(_))) {
            let mut fired = Vec::new();
            for (q, action) in &self.armed {
                if !queue_busy(m, *q)? {
                    fired.push((*q, *action));
                }
            }
            for (q, action) in fired {
                self.armed.retain(|(a, _)| *a != q);
                tracing::info!(queue = %q, ?action, "scheduled queue finished");
                out.push(Outcome::WhenDone(action));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sched(start: &str, days: &[u8]) -> Schedule {
        Schedule {
            enabled: true,
            start: start.into(),
            days: days.to_vec(),
            ..Schedule::default()
        }
    }

    #[test]
    fn hhmm() {
        assert_eq!(parse_hhmm("02:30"), Some(150));
        assert_eq!(parse_hhmm(" 23:59 "), Some(1439));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("7"), None);
        assert_eq!(parse_hhmm(""), None);
    }

    #[test]
    fn crossing_detection() {
        let s = sched("02:00", &[]);
        let t = LocalTime::new;
        assert!(s.crossed(&s.start, t(0, 1, 59), t(0, 2, 0)));
        assert!(!s.crossed(&s.start, t(0, 2, 0), t(0, 2, 1)));
        assert!(!s.crossed(&s.start, t(0, 1, 0), t(0, 1, 59)));
        // Across midnight.
        let late = sched("23:59", &[]);
        assert!(late.crossed(&late.start, t(0, 23, 58), t(1, 0, 1)));
        let mid = sched("00:00", &[]);
        assert!(mid.crossed(&mid.start, t(0, 23, 59), t(1, 0, 0)));
        // Slept for hours: events more than an hour old are not replayed.
        assert!(!s.crossed(&s.start, t(0, 1, 0), t(0, 9, 0)));
        assert!(s.crossed(&s.start, t(0, 0, 0), t(0, 2, 30)));
        // Weekday filter: only Saturday (5).
        let sat = sched("02:00", &[5]);
        assert!(!sat.crossed(&sat.start, t(0, 1, 59), t(0, 2, 0)));
        assert!(sat.crossed(&sat.start, t(5, 1, 59), t(5, 2, 0)));
        // Empty time never fires.
        let none = sched("", &[]);
        assert!(!none.crossed(&none.start, t(0, 0, 0), t(0, 0, 30)));
    }
}
