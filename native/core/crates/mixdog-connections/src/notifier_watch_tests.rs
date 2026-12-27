//! The final-answer watcher over fakes, for both of its users (this PC's session notifier and a server's): the tracker that finds
//! the turn that just ended, and the reads of its answer. Each test names the test of the TypeScript watcher it replaces
//! (`final-answer-watcher.test.mjs` = FAW, `push-turn-events.test.mjs` = PTE, `desktop-turn-notifier.test.mjs` = DTN).

use super::*;

fn facts(working: bool) -> TurnFacts {
    TurnFacts { working, lead_busy: working, silent: false }
}

fn nothing_pending() -> HashSet<String> {
    HashSet::new()
}

// the tracker (PTE)

/// PTE "the first roster only establishes a baseline", "a session that never started working is not announced", "a repeated
/// idle roster does not announce the same finish twice".
#[test]
fn a_session_is_announced_once_when_it_stops_working_and_never_before_it_worked() {
    let mut tracker = TurnTracker::default();
    assert_eq!(tracker.observe("a", &facts(false), 10, &nothing_pending()), None);
    assert_eq!(tracker.observe("a", &facts(false), 11, &nothing_pending()), None);
    assert_eq!(tracker.observe("a", &facts(true), 20, &nothing_pending()), None);
    assert!(!tracker.is_idle("a"));
    assert_eq!(tracker.observe("a", &facts(false), 30, &nothing_pending()), Some(TurnEnd { started_at: 20, lead_finished: true }));
    assert!(tracker.is_idle("a"));
    assert_eq!(tracker.observe("a", &facts(false), 40, &nothing_pending()), None, "a repeated idle roster is not a second finish");
}

// the reads
