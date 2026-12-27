//! Idle release: an agent idle with its result delivered is parked (its
//! runtime released, the agent kept open and listed) after [`IDLE_RELEASE_MS`] without a send. One deadline per idle
//! agent, armed when its row is seen idle and cleared when it stops being idle: nothing is due while no agent is idle. A
//! release that did not happen (a busy session, a result not delivered yet) is tried again one period later.
//!
//! This is the bookkeeping only: the host keeps one wait for the earliest deadline
//! ([`IdleRelease::next_due`]) and asks again whenever the worker rows may have changed.

use std::collections::HashMap;
use std::collections::HashSet;

use super::dispatch::IdleOutcome;

/// `IDLE_RELEASE_MS`: how long an idle agent waits before its runtime is parked.
/// Also read by `apps/desktop/scripts/dev-isolated.mjs` as the idle backstop for isolated capture instances.
pub const IDLE_RELEASE_MS: f64 = 600_000.0;

#[derive(Default)]
pub struct IdleRelease {
    /// `timers`: session id -> when its release is due (epoch ms).
    due: HashMap<String, f64>,
    /// The idle agents whose runtime is already released.
    parked: HashSet<String>,
}

impl IdleRelease {
    /// Called when the worker rows may have changed. `idle`: every open idle row's session with its
    /// `workerRowTime`. The deadline of a session no longer idle is cleared, and an idle one without a deadline gets one a
    /// period after its row's time (at once when that has passed: a restart finds every old idle agent due). Answers the
    /// parked agents that stopped being idle (a send resumed them): they can be parked again later.
    pub fn check(&mut self, idle: &HashMap<String, f64>, now: f64) -> Vec<String> {
        self.due.retain(|session, _| idle.contains_key(session));
        let mut resumed: Vec<String> = self.parked.iter().filter(|session| !idle.contains_key(*session)).cloned().collect();
        resumed.sort_unstable();
        for session in &resumed {
            self.parked.remove(session);
        }
        for (session, row_time) in idle {
            if self.due.contains_key(session) || self.parked.contains(session) {
                continue;
            }
            self.due.insert(session.clone(), now + (IDLE_RELEASE_MS - (now - row_time)).max(0.0));
        }
        resumed
    }

    /// The deadline that came first, taken (the fired timer leaves `timers`); `None` while none has come. One at a time:
    /// the host releases it and yields before it takes the next.
    pub fn take_due(&mut self, now: f64) -> Option<String> {
        let (session, _) = self.due.iter().filter(|(_, at)| **at <= now).min_by(|a, b| a.1.total_cmp(b.1).then_with(|| a.0.cmp(b.0)))?;
        let session = session.clone();
        self.due.remove(&session);
        Some(session)
    }

    /// When the earliest deadline comes.
    pub fn next_due(&self) -> Option<f64> {
        self.due.values().copied().min_by(f64::total_cmp)
    }

    /// The end of `releaseDue`: a parked agent is remembered; one whose session was deleted is done with; any other
    /// (busy, undelivered, failed) is tried again one period later while its row is still idle and nothing armed it
    /// meanwhile. `true` for a park that failed while the row is still idle: the agent's external process is let go of
    /// where it is idle, so a park that keeps failing never holds it.
    pub fn settled(&mut self, session: &str, outcome: &IdleOutcome, still_idle: bool, now: f64) -> bool {
        match outcome {
            IdleOutcome::Parked => {
                self.parked.insert(session.to_owned());
                false
            }
            IdleOutcome::Gone => false,
            _ if still_idle => {
                if !self.due.contains_key(session) {
                    self.due.insert(session.to_owned(), now + IDLE_RELEASE_MS);
                }
                true
            }
            _ => false,
        }
    }

    /// Whether the agent was parked and has not been seen busy since.
    pub fn is_parked(&self, session: &str) -> bool {
        self.parked.contains(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle(rows: &[(&str, f64)]) -> HashMap<String, f64> {
        rows.iter().map(|(session, at)| ((*session).to_owned(), *at)).collect()
    }

    /// A park that fails while the row is still idle lets go of the agent's process every time it fails, and is tried
    /// again a period later; parked, gone, or a row no longer idle keeps it.
    #[test]
    fn a_park_that_fails_while_idle_lets_go_of_the_agents_process_and_is_tried_again() {
        let mut release = IdleRelease::default();
        let rows = idle(&[("busy", 0.0), ("undelivered", 0.0), ("failed", 0.0)]);
        release.check(&rows, 600_000.0);
        while release.take_due(600_000.0).is_some() {}
        for now in [600_000.0, 1_200_000.0, 1_800_000.0] {
            assert!(release.settled("busy", &IdleOutcome::Busy, true, now));
            assert!(release.settled("undelivered", &IdleOutcome::Undelivered, true, now));
            assert!(release.settled("failed", &IdleOutcome::Failed { reason: Some("boom".into()) }, true, now));
            assert_eq!(release.next_due(), Some(now + IDLE_RELEASE_MS));
            while release.take_due(now + IDLE_RELEASE_MS).is_some() {}
        }
        assert!(!release.settled("left", &IdleOutcome::Failed { reason: None }, false, 2_400_000.0));
        assert!(!release.settled("parked", &IdleOutcome::Parked, true, 2_400_000.0));
        assert!(!release.settled("gone", &IdleOutcome::Gone, true, 2_400_000.0));
    }
}
