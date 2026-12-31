//! Scheduled queues (SPEC §4): start and/or stop a queue at set times on
//! chosen weekdays; when a queue started by a schedule has nothing left
//! to do, optionally put the Mac to sleep, shut it down or quit YDM.
//!
//! The engine decides *when*; carrying out sleep / shutdown / quit is up
//! to the app ([`Outcome::WhenDone`]).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::{Event, Manager, QueueId, Result, TaskId, TaskInfo, TaskStatus};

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
    (h < 24 && m < 60).then(|| h * 60 + m)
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
    fn crossed(&self, at: &str, prev: LocalTime, now: LocalTime) -> bool {
        self.crossing_age(at, prev, now).is_some()
    }

    /// Minutes since a missed boundary, limited to the last hour after wake.
    fn crossing_age(&self, at: &str, prev: LocalTime, now: LocalTime) -> Option<u16> {
        let m = parse_hhmm(at)?;
        let age = (now.minute + 1440 - m) % 1440;
        let day = (now.weekday + 7 - u8::from(m > now.minute)) % 7;
        (u32::from(age) < elapsed(prev, now).min(60)
            && (self.days.is_empty() || self.days.contains(&day)))
        .then_some(age)
    }
}

fn elapsed(prev: LocalTime, now: LocalTime) -> u32 {
    const WEEK: u32 = 7 * 1440;
    (now.week_minute() + WEEK - prev.week_minute()) % WEEK
}

/// The exact plan and queue membership that authorized a scheduled start.
/// Idle alone cannot tell a successful run from a paused or deleted one.
#[derive(Debug)]
struct Run {
    plan: Schedule,
    ids: HashSet<TaskId>,
    events: broadcast::Receiver<Event>,
    cancelled: crate::CancelToken,
}

#[derive(PartialEq, Eq)]
enum State {
    Running,
    Interrupted,
    Complete,
}

impl Run {
    fn start(m: &Manager, plan: &Schedule) -> Result<Option<Self>> {
        if plan.when_done == AfterDone::Nothing {
            m.cancel_scheduled_action(plan.queue);
            m.start_queue(plan.queue)?;
            return Ok(None);
        }
        let cancelled = m.watch_schedule(plan.queue);
        let events = m.subscribe();
        let tasks = m.tasks()?;
        let queue = tasks.iter().filter(|t| t.queue == plan.queue);
        let paused = queue
            .clone()
            .filter(|t| t.status == TaskStatus::Paused)
            .count();
        let resumed = m.start_queue(plan.queue)?;
        // A schedule can only authorize an action for work it actually
        // resumed, never for a manually running or previously finished queue.
        if resumed == 0 || resumed != paused || cancelled.is_cancelled() {
            return Ok(None);
        }
        Ok(Some(Self {
            plan: plan.clone(),
            ids: queue.map(|t| t.id).collect(),
            events,
            cancelled,
        }))
    }

    fn state(&mut self, m: &Manager, tasks: &[TaskInfo], during_countdown: bool) -> Result<State> {
        // Catch a pause/resume or a deletion followed by reuse of the SQLite
        // row id even when both happened between two polls.
        loop {
            match self.events.try_recv() {
                Ok(Event::Removed { id } | Event::Added { id }) if self.ids.contains(&id) => {
                    return Ok(State::Interrupted);
                }
                Ok(Event::Status { id, status, .. }) if self.ids.contains(&id) => {
                    if matches!(status, TaskStatus::Paused | TaskStatus::NeedsRefresh)
                        || (during_countdown && status != TaskStatus::Completed)
                    {
                        return Ok(State::Interrupted);
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(_) => return Ok(State::Interrupted), // lost history: fail closed
            }
        }
        let mut count = 0;
        let mut busy = false;
        for task in tasks.iter().filter(|t| t.queue == self.plan.queue) {
            if !self.ids.contains(&task.id) {
                return Ok(State::Interrupted);
            }
            count += 1;
            match task.status {
                TaskStatus::Paused | TaskStatus::NeedsRefresh => return Ok(State::Interrupted),
                TaskStatus::Failed if !m.db().retry_pending(task.id)? => {
                    return Ok(State::Interrupted);
                }
                TaskStatus::Failed | TaskStatus::Queued | TaskStatus::Downloading => busy = true,
                TaskStatus::Completed => {}
            }
        }
        if count == 0 || count != self.ids.len() || self.cancelled.is_cancelled() {
            return Ok(State::Interrupted);
        }
        Ok(if busy {
            State::Running
        } else {
            State::Complete
        })
    }
}

/// A successful run, retained by the app while the user can cancel.
/// Recheck immediately before any power action, even after a timer expires.
#[derive(Debug)]
pub struct Completion {
    run: Run,
    finished: LocalTime,
}

impl Completion {
    pub fn action(&self) -> AfterDone {
        self.run.plan.when_done
    }

    /// A delayed action is obsolete if the plan, queue contents or work
    /// changed, a new scheduled boundary passed, or the Mac slept too long.
    pub fn still_valid(
        &mut self,
        m: &Manager,
        schedules: &[Schedule],
        now: LocalTime,
    ) -> Result<bool> {
        if elapsed(self.finished, now) > 2
            || !schedules.contains(&self.run.plan)
            || schedules.iter().any(|s| {
                s.enabled
                    && s.queue == self.run.plan.queue
                    && (s.crossed(&s.stop, self.finished, now)
                        || s.crossed(&s.start, self.finished, now))
            })
        {
            return Ok(false);
        }
        let tasks = m.tasks()?;
        if self.run.state(m, &tasks, true)? != State::Complete
            || tasks
                .iter()
                .any(|t| matches!(t.status, TaskStatus::Queued | TaskStatus::Downloading))
        {
            return Ok(false);
        }
        // Sleep, quit and shutdown affect the whole app, including retries
        // waiting in other queues.
        for q in m.queues()? {
            if m.has_pending_retries(q.id)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Runs the schedules: call [`tick`](Self::tick) every ~20 s.
#[derive(Debug, Default)]
pub struct Runner {
    prev: Option<LocalTime>,
    armed: Vec<Run>,
    completed: Vec<Completion>,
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
    pub fn armed(&self) -> Vec<(QueueId, AfterDone)> {
        self.armed
            .iter()
            .map(|r| (r.plan.queue, r.plan.when_done))
            .collect()
    }

    /// Take the checks associated with this tick's `WhenDone` outcomes.
    pub fn take_completions(&mut self) -> Vec<Completion> {
        std::mem::take(&mut self.completed)
    }

    pub async fn tick(
        &mut self,
        m: &Manager,
        schedules: &[Schedule],
        now: LocalTime,
    ) -> Result<Vec<Outcome>> {
        self.completed.clear();
        self.armed.retain(|r| schedules.contains(&r.plan));
        let mut out = Vec::new();
        let Some(prev) = self.prev else {
            self.prev = Some(now);
            return Ok(out);
        };
        // After a gap beyond the catch-up window even a stop could have
        // been missed. Don't carry a power action across that gap.
        if elapsed(prev, now) > 60 {
            self.armed.clear();
        }

        // Catch up in wall-clock order, across plans and midnight. Skip
        // expired start windows rather than launching a download just to
        // pause it. For simultaneous events a stop wins.
        let mut events = Vec::new();
        for s in schedules.iter().filter(|s| s.enabled) {
            for (at, stop) in [(&s.start, false), (&s.stop, true)] {
                if let Some(age) = s.crossing_age(at, prev, now) {
                    events.push((age, stop, s));
                }
            }
        }
        events.sort_by_key(|&(age, stop, _)| (std::cmp::Reverse(age), stop));
        for (i, &(_, stop, s)) in events.iter().enumerate() {
            self.armed.retain(|r| r.plan.queue != s.queue);
            if stop {
                m.stop_queue(s.queue).await?;
                out.push(Outcome::Stopped(s.queue));
            } else if !events[i + 1..]
                .iter()
                .any(|(_, later_stop, later)| *later_stop && later.queue == s.queue)
            {
                if let Some(run) = Run::start(m, s)? {
                    self.armed.push(run);
                }
                out.push(Outcome::Started(s.queue));
            }
        }

        self.prev = Some(now);
        if !self.armed.is_empty() {
            let tasks = m.tasks()?;
            for mut run in std::mem::take(&mut self.armed) {
                let q = run.plan.queue;
                match run.state(m, &tasks, false)? {
                    State::Interrupted => {}
                    State::Running => self.armed.push(run),
                    State::Complete if out.contains(&Outcome::Started(q)) => self.armed.push(run),
                    State::Complete => {
                        let action = run.plan.when_done;
                        tracing::info!(queue = %q, ?action, "scheduled queue finished");
                        self.completed.push(Completion { run, finished: now });
                        out.push(Outcome::WhenDone(action));
                    }
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DEFAULT_QUEUE, Engine, ManagerConfig, NewTask, manager::Db};

    fn sched(start: &str, days: &[u8]) -> Schedule {
        Schedule {
            enabled: true,
            start: start.into(),
            days: days.to_vec(),
            ..Schedule::default()
        }
    }

    // No worker tasks, network, files, wall-clock timers or power commands.
    fn manager() -> Manager {
        Manager::with_db(
            Db::open_in_memory().unwrap(),
            Engine::new(Default::default()).unwrap(),
            ManagerConfig {
                autostart: false,
                ..ManagerConfig::default()
            },
        )
        .unwrap()
    }

    fn paused(m: &Manager) -> TaskId {
        let mut task = NewTask::new("https://example.invalid/a.zip", ".");
        task.paused = true;
        m.add(task).unwrap()
    }

    fn shutdown_schedule() -> Schedule {
        Schedule {
            when_done: AfterDone::Shutdown,
            ..sched("02:00", &[])
        }
    }

    async fn start(m: &Manager, s: &Schedule) -> Runner {
        let mut r = Runner::new();
        let schedules = std::slice::from_ref(s);
        r.tick(m, schedules, LocalTime::new(0, 1, 59))
            .await
            .unwrap();
        let started = r.tick(m, schedules, LocalTime::new(0, 2, 0)).await.unwrap();
        assert_eq!(started, vec![Outcome::Started(s.queue)]);
        r
    }

    #[tokio::test]
    async fn empty_or_already_completed_queue_never_powers_off() {
        let m = manager();
        for empty in [true, false] {
            if !empty {
                let id = paused(&m);
                m.db().set_status(id, TaskStatus::Completed, None).unwrap();
            }
            let s = shutdown_schedule();
            let mut r = start(&m, &s).await;
            let out = r.tick(&m, &[s], LocalTime::new(0, 2, 1)).await.unwrap();
            assert!(out.is_empty(), "unexpected action {out:?}");
            assert!(r.armed().is_empty());
        }
    }

    #[tokio::test]
    async fn interrupted_or_failed_run_never_powers_off() {
        for status in [
            TaskStatus::Paused,
            TaskStatus::Failed,
            TaskStatus::NeedsRefresh,
        ] {
            let m = manager();
            let id = paused(&m);
            let s = shutdown_schedule();
            let mut r = start(&m, &s).await;
            m.db().set_status(id, status, None).unwrap();
            let out = r
                .tick(&m, std::slice::from_ref(&s), LocalTime::new(0, 2, 1))
                .await
                .unwrap();
            assert!(out.is_empty(), "{status} triggered {out:?}");
            assert!(r.armed().is_empty());
            m.db().set_status(id, TaskStatus::Completed, None).unwrap();
            assert!(
                r.tick(&m, &[s], LocalTime::new(0, 2, 2))
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[tokio::test]
    async fn removing_or_editing_a_plan_disarms_its_run() {
        let s = shutdown_schedule();
        for plans in [
            vec![],
            vec![Schedule {
                enabled: false,
                ..s.clone()
            }],
            vec![Schedule {
                when_done: AfterDone::Nothing,
                ..s.clone()
            }],
            vec![Schedule {
                start: "03:00".into(),
                ..s.clone()
            }],
        ] {
            let m = manager();
            let id = paused(&m);
            let mut r = start(&m, &s).await;
            m.db().set_status(id, TaskStatus::Completed, None).unwrap();
            let out = r.tick(&m, &plans, LocalTime::new(0, 2, 1)).await.unwrap();
            assert!(out.is_empty(), "obsolete plan triggered {out:?}");
            assert!(r.armed().is_empty());
        }
    }

    #[tokio::test]
    async fn removing_or_moving_a_task_does_not_count_as_completion() {
        for remove in [false, true] {
            let m = manager();
            let id = paused(&m);
            let other = paused(&m);
            let s = shutdown_schedule();
            let mut r = start(&m, &s).await;
            if remove {
                m.remove(id, false).await.unwrap();
            } else {
                m.move_task(id, m.create_queue("other", 1).unwrap(), 0)
                    .unwrap();
            }
            m.db()
                .set_status(other, TaskStatus::Completed, None)
                .unwrap();
            let out = r.tick(&m, &[s], LocalTime::new(0, 2, 1)).await.unwrap();
            assert!(out.is_empty(), "missing task triggered {out:?}");
            assert!(r.armed().is_empty());
        }
    }

    #[tokio::test]
    async fn missed_windows_end_in_the_last_scheduled_state() {
        let m = manager();
        let id = paused(&m);
        let mut r = Runner::new();
        let plans = [Schedule {
            stop: "02:10".into(),
            ..shutdown_schedule()
        }];
        r.tick(&m, &plans, LocalTime::new(0, 1, 59)).await.unwrap();
        let out = r.tick(&m, &plans, LocalTime::new(0, 2, 11)).await.unwrap();
        assert_eq!(out.last(), Some(&Outcome::Stopped(DEFAULT_QUEUE)));
        assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Paused);
        assert!(r.armed().is_empty());
    }

    #[tokio::test]
    async fn cancellation_between_polls_cannot_be_undone_by_manual_resume() {
        let m = manager();
        let id = paused(&m);
        let s = shutdown_schedule();
        let mut r = start(&m, &s).await;
        m.pause(id).await.unwrap();
        m.resume(id).unwrap();
        m.db().set_status(id, TaskStatus::Completed, None).unwrap();
        assert!(
            r.tick(&m, &[s], LocalTime::new(0, 2, 1))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(r.armed().is_empty());
    }

    #[tokio::test]
    async fn moving_out_and_back_between_polls_disarms_the_run() {
        let m = manager();
        let id = paused(&m);
        let other = m.create_queue("other", 1).unwrap();
        let s = shutdown_schedule();
        let mut runner = start(&m, &s).await;
        m.move_task(id, other, 0).unwrap();
        m.move_task(id, DEFAULT_QUEUE, 0).unwrap();
        m.db().set_status(id, TaskStatus::Completed, None).unwrap();
        let out = runner
            .tick(&m, &[s], LocalTime::new(0, 2, 1))
            .await
            .unwrap();
        assert!(out.is_empty());
        assert!(runner.armed().is_empty());
    }

    #[tokio::test]
    async fn manual_stop_revokes_countdown_even_if_the_queue_is_already_idle() {
        for all in [false, true] {
            let m = manager();
            let id = paused(&m);
            let plans = [shutdown_schedule()];
            let mut runner = start(&m, &plans[0]).await;
            m.db().set_status(id, TaskStatus::Completed, None).unwrap();
            let now = LocalTime::new(0, 2, 1);
            runner.tick(&m, &plans, now).await.unwrap();
            let mut action = runner.take_completions().pop().unwrap();
            assert!(action.still_valid(&m, &plans, now).unwrap());
            if all {
                m.pause_all().await.unwrap();
            } else {
                assert_eq!(m.stop_queue(DEFAULT_QUEUE).await.unwrap(), 0);
            }
            assert!(!action.still_valid(&m, &plans, now).unwrap());
        }
    }

    #[tokio::test]
    async fn schedule_cannot_claim_a_manually_started_download() {
        let m = manager();
        let id = paused(&m);
        m.resume(id).unwrap();
        let s = shutdown_schedule();
        let mut r = start(&m, &s).await;
        m.db().set_status(id, TaskStatus::Completed, None).unwrap();
        assert!(
            r.tick(&m, &[s], LocalTime::new(0, 2, 1))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(r.armed().is_empty());
    }

    #[tokio::test]
    async fn catch_up_orders_different_plans_across_sunday_midnight() {
        let m = manager();
        let id = paused(&m);
        let mut r = Runner::new();
        // Listed in reverse order. Sunday stop is followed by a Monday start.
        let plans = [
            sched("00:05", &[0]),
            Schedule {
                stop: "23:55".into(),
                ..sched("", &[6])
            },
        ];
        r.tick(&m, &plans, LocalTime::new(6, 23, 50)).await.unwrap();
        let out = r.tick(&m, &plans, LocalTime::new(0, 0, 10)).await.unwrap();
        assert_eq!(
            out,
            vec![
                Outcome::Stopped(DEFAULT_QUEUE),
                Outcome::Started(DEFAULT_QUEUE)
            ]
        );
        assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Queued);

        let tie = Schedule {
            stop: "02:00".into(),
            ..shutdown_schedule()
        };
        let out = r.tick(&m, &[tie], LocalTime::new(0, 2, 0)).await.unwrap();
        assert_eq!(out, vec![Outcome::Stopped(DEFAULT_QUEUE)]);
        assert_eq!(m.task(id).unwrap().unwrap().status, TaskStatus::Paused);
        assert!(r.armed().is_empty());
    }

    #[tokio::test]
    async fn retry_waits_and_success_emits_one_recheckable_action() {
        let m = manager();
        let id = paused(&m);
        let plans = [shutdown_schedule()];
        let mut r = start(&m, &plans[0]).await;
        m.db().set_retry(id, Some(999), 1).unwrap();
        m.db().set_status(id, TaskStatus::Failed, None).unwrap();
        assert!(
            r.tick(&m, &plans, LocalTime::new(0, 2, 1))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(r.armed(), vec![(DEFAULT_QUEUE, AfterDone::Shutdown)]);
        m.db().set_retry(id, None, 1).unwrap();
        m.db().set_status(id, TaskStatus::Completed, None).unwrap();
        let out = r.tick(&m, &plans, LocalTime::new(0, 2, 2)).await.unwrap();
        assert_eq!(out, vec![Outcome::WhenDone(AfterDone::Shutdown)]);
        let mut completed = r.take_completions().pop().unwrap();
        assert_eq!(completed.action(), AfterDone::Shutdown);
        let now = LocalTime::new(0, 2, 3);
        assert!(completed.still_valid(&m, &plans, now).unwrap());
        assert!(r.tick(&m, &plans, now).await.unwrap().is_empty());
        assert!(r.take_completions().is_empty());
    }

    #[tokio::test]
    async fn countdown_rechecks_plan_stop_time_tasks_and_other_queues() {
        let m = manager();
        let id = paused(&m);
        let plans = [Schedule {
            stop: "02:03".into(),
            ..shutdown_schedule()
        }];
        let mut r = start(&m, &plans[0]).await;
        m.db().set_status(id, TaskStatus::Completed, None).unwrap();
        r.tick(&m, &plans, LocalTime::new(0, 2, 1)).await.unwrap();
        let mut completed = r.take_completions().pop().unwrap();
        let now = LocalTime::new(0, 2, 2);
        assert!(completed.still_valid(&m, &plans, now).unwrap());
        assert!(!completed.still_valid(&m, &[], now).unwrap());
        let changed = [Schedule {
            when_done: AfterDone::Sleep,
            ..plans[0].clone()
        }];
        assert!(!completed.still_valid(&m, &changed, now).unwrap());
        assert!(
            !completed
                .still_valid(&m, &plans, LocalTime::new(0, 2, 3))
                .unwrap()
        );
        assert!(
            !completed
                .still_valid(&m, &plans, LocalTime::new(0, 4, 0))
                .unwrap()
        );
        let other = paused(&m);
        assert!(!completed.still_valid(&m, &plans, now).unwrap());
        m.move_task(other, m.create_queue("other", 1).unwrap(), 0)
            .unwrap();
        m.resume(other).unwrap();
        assert!(!completed.still_valid(&m, &plans, now).unwrap());
        m.db().set_retry(other, Some(999), 1).unwrap();
        m.db().set_status(other, TaskStatus::Failed, None).unwrap();
        assert!(!completed.still_valid(&m, &plans, now).unwrap());
        m.db()
            .set_status(other, TaskStatus::Completed, None)
            .unwrap();
        m.remove(id, false).await.unwrap();
        assert!(!completed.still_valid(&m, &plans, now).unwrap());
    }

    #[tokio::test]
    async fn stale_run_cannot_power_off_after_a_long_sleep_past_stop() {
        let m = manager();
        let id = paused(&m);
        let plans = [Schedule {
            stop: "02:10".into(),
            ..shutdown_schedule()
        }];
        let mut r = start(&m, &plans[0]).await;
        m.db().set_status(id, TaskStatus::Completed, None).unwrap();
        // The stop is too old for catch-up. The old action must still expire.
        let out = r.tick(&m, &plans, LocalTime::new(0, 8, 0)).await.unwrap();
        assert!(out.is_empty(), "old run triggered {out:?}");
        assert!(r.armed().is_empty());
    }

    #[tokio::test]
    async fn restarting_a_completed_task_invalidates_the_prior_countdown() {
        let m = manager();
        let id = paused(&m);
        let plans = [shutdown_schedule()];
        let mut r = start(&m, &plans[0]).await;
        m.db().set_status(id, TaskStatus::Completed, None).unwrap();
        r.tick(&m, &plans, LocalTime::new(0, 2, 1)).await.unwrap();
        let mut completed = r.take_completions().pop().unwrap();
        m.restart(id).await.unwrap();
        m.db().set_status(id, TaskStatus::Completed, None).unwrap();
        assert!(
            !completed
                .still_valid(&m, &plans, LocalTime::new(0, 2, 2))
                .unwrap()
        );
    }

    #[test]
    fn hhmm() {
        assert_eq!(parse_hhmm("02:30"), Some(150));
        assert_eq!(parse_hhmm(" 23:59 "), Some(1439));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("65535:59"), None);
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
