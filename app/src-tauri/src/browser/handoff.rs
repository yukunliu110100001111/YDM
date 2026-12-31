//! Correlate an automatic capture with a committed task. Only the browser
//! controls the deadline. Losing this in-memory state (e.g. on app exit)
//! means the original browser download must continue.
use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use native_host::protocol::Response;

const POLL: Duration = Duration::from_secs(8);
// A crashed extension cannot leave an actionable dialog behind. This is
// shorter than the lifetime of an idle extension service worker.
const LEASE_MS: u64 = 20_000;
const MAX_WINDOW_MS: u64 = 120_000;

#[derive(PartialEq)]
enum Decision {
    Waiting(String),
    Saving,
    Saved(i64),
    Cancelled,
}

struct Entry {
    decision: Decision,
    expires: u64,
    lease: u64,
}

#[derive(Default)]
pub struct Handoffs {
    entries: Mutex<HashMap<String, Entry>>,
    changed: Condvar,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn cancelled() -> Response {
    Response::error("cancelled", "browser handoff ended")
}

fn valid_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|c| c == b'-' || c.is_ascii_hexdigit())
}

impl Handoffs {
    pub fn begin(&self, id: &str, url: &str, expires: u64) -> Result<(), Box<Response>> {
        let current = now();
        if !valid_id(id) || expires <= current || expires - current > MAX_WINDOW_MS {
            return Err(Box::new(cancelled()));
        }
        let mut entries = self.entries.lock().map_err(|_| Box::new(cancelled()))?;
        // A slow credential dialog or remote verification may outlast the
        // original claim deadline. Never forget an in-progress commit.
        entries.retain(|_, e| {
            e.decision == Decision::Saving || e.expires.saturating_add(60_000) > current
        });
        if entries.contains_key(id) || entries.len() >= 4096 {
            return Err(Box::new(cancelled()));
        }
        entries.insert(
            id.to_owned(),
            Entry {
                decision: Decision::Waiting(url.to_owned()),
                expires,
                lease: current.saturating_add(LEASE_MS).min(expires),
            },
        );
        Ok(())
    }

    // Claim and cancellation are mutually exclusive. Even a stale WebView
    // cannot submit after fallback, change the URL or submit twice.
    pub fn claim(&self, id: &str, url: &str) -> Result<(), String> {
        if let Ok(mut entries) = self.entries.lock()
            && let Some(e) = entries.get_mut(id)
            && e.lease > now()
            && matches!(&e.decision, Decision::Waiting(expected) if expected == url)
        {
            e.decision = Decision::Saving;
            return Ok(());
        }
        Err("capture_expired".into())
    }

    pub fn finish(&self, id: &str, saved: Option<i64>) {
        if let Ok(mut entries) = self.entries.lock()
            && let Some(e) = entries.get_mut(id)
            && e.decision == Decision::Saving
        {
            e.decision = saved.map(Decision::Saved).unwrap_or(Decision::Cancelled);
            // Allow recovery for at least a minute after a late commit.
            e.expires = e.expires.max(now());
            self.changed.notify_all();
        }
    }

    pub fn cancel(&self, id: &str) {
        if let Ok(mut entries) = self.entries.lock()
            && let Some(e) = entries.get_mut(id)
            && matches!(e.decision, Decision::Waiting(_))
        {
            e.decision = Decision::Cancelled;
            self.changed.notify_all();
        }
    }

    /// Called only from the IPC blocking pool. Long polling avoids continuously
    /// launching native host processes while a user reviews a dialog.
    pub fn status(&self, id: &str, cancel: bool, wait: bool) -> Response {
        let Ok(mut entries) = self.entries.lock() else {
            return cancelled();
        };
        let current = now();
        let Some(entry) = entries.get_mut(id) else {
            // The first host may still be launching the app or queued in
            // its blocking pool when another host revokes a timed-out ID.
            // A late take_over must not resurrect that download.
            if cancel && valid_id(id) && entries.len() < 4096 {
                entries.insert(
                    id.to_owned(),
                    Entry {
                        decision: Decision::Cancelled,
                        expires: current.saturating_add(MAX_WINDOW_MS),
                        lease: 0,
                    },
                );
            }
            return cancelled();
        };
        if matches!(entry.decision, Decision::Waiting(_)) {
            if cancel || entry.lease <= current {
                entry.decision = Decision::Cancelled;
                self.changed.notify_all();
                return cancelled();
            }
            entry.lease = current.saturating_add(LEASE_MS).min(entry.expires);
        }
        if wait {
            let timeout = match entry.decision {
                Decision::Waiting(_) => {
                    POLL.min(Duration::from_millis(entry.lease.saturating_sub(now())))
                }
                _ => POLL,
            };
            let Ok((locked, _)) = self.changed.wait_timeout_while(entries, timeout, |all| {
                all.get(id)
                    .is_some_and(|e| matches!(e.decision, Decision::Waiting(_) | Decision::Saving))
            }) else {
                return cancelled();
            };
            entries = locked;
        }
        let Some(entry) = entries.get_mut(id) else {
            return cancelled();
        };
        if entry.lease <= now() && matches!(entry.decision, Decision::Waiting(_)) {
            entry.decision = Decision::Cancelled;
        }
        let mut response = Response::ok();
        response.request_id = Some(id.to_owned());
        match entry.decision {
            Decision::Saved(task) => response.task_ids.push(task),
            Decision::Saving => response.code = Some("saving".into()),
            Decision::Waiting(_) => response.code = Some("pending".into()),
            Decision::Cancelled => return cancelled(),
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "12345678-1234-4321-8321-123456789012";
    const URL: &str = "https://site.test/file.zip";

    #[test]
    fn pending_is_not_saved_and_only_the_original_url_can_commit_once() {
        let h = Handoffs::default();
        h.begin(ID, URL, now() + 60_000).unwrap();
        assert!(h.begin(ID, URL, now() + 60_000).is_err());
        let r = h.status(ID, false, false);
        assert!(r.task_ids.is_empty());
        assert_eq!(r.code.as_deref(), Some("pending"));
        assert!(h.claim(ID, "https://site.test/other").is_err());
        h.claim(ID, URL).unwrap();
        assert!(h.claim(ID, URL).is_err());
        h.cancel(ID);
        h.finish(ID, Some(42));
        for _ in 0..2 {
            let r = h.status(ID, true, true);
            assert_eq!(r.task_ids, vec![42]);
            assert_eq!(r.request_id.as_deref(), Some(ID));
        }
    }

    #[test]
    fn revocation_before_the_original_request_prevents_a_late_takeover() {
        let h = Handoffs::default();
        assert!(!h.status(ID, true, false).ok);
        assert!(h.begin(ID, URL, now() + 60_000).is_err());
        assert!(h.claim(ID, URL).is_err());
    }

    #[test]
    fn saving_cannot_expire_or_be_revoked_while_commit_is_in_flight() {
        let h = Handoffs::default();
        h.begin(ID, URL, now() + 60_000).unwrap();
        h.claim(ID, URL).unwrap();
        {
            let mut entries = h.entries.lock().unwrap();
            let entry = entries.get_mut(ID).unwrap();
            entry.lease = 0;
            entry.expires = 0;
        }
        let other = "22345678-1234-4321-8321-123456789012";
        h.begin(other, URL, now() + 60_000).unwrap();
        let pending = h.status(ID, true, false);
        assert!(pending.ok && pending.task_ids.is_empty());
        assert_eq!(pending.request_id.as_deref(), Some(ID));
        assert_eq!(pending.code.as_deref(), Some("saving"));
        h.finish(ID, Some(41));
        // Pruning must retain the result relative to actual completion.
        assert!(h.begin(ID, URL, now() + 60_000).is_err());
        assert_eq!(h.status(ID, true, false).task_ids, vec![41]);
    }

    #[test]
    fn no_submission_after_cancellation_expiry_failure_or_restart() {
        for scenario in 0..4 {
            let h = Handoffs::default();
            assert!(h.begin(ID, URL, now()).is_err());
            h.begin(ID, URL, now() + 60_000).unwrap();
            let h = match scenario {
                0 => {
                    h.cancel(ID);
                    h
                }
                1 => {
                    h.entries.lock().unwrap().get_mut(ID).unwrap().lease = now();
                    h
                }
                2 => {
                    h.claim(ID, URL).unwrap();
                    h.finish(ID, None);
                    h
                }
                _ => Handoffs::default(),
            };
            assert!(h.claim(ID, URL).is_err());
            assert!(!h.status(ID, false, false).ok);
        }
    }
}
