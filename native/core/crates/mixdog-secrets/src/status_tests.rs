//! The keychain health: how each outcome of a keychain call moves the state a user sees, and when it raises a notice.

use super::MemoryStore;
use super::SecretError;
use super::SecretStore;
use super::status::StatusTracker;
use super::status::TrackedStore;
use std::sync::Arc;

/// A store that fails or never runs, on demand.
struct Scripted(Mutex<Vec<Result<Option<String>, SecretError>>>);

use std::sync::Mutex;

#[async_trait::async_trait]
impl SecretStore for Scripted {
    async fn get(&self, _: &str) -> Result<Option<String>, SecretError> {
        self.0.lock().unwrap().remove(0)
    }
    async fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
        self.0.lock().unwrap().remove(0).map(|_| ())
    }
    async fn delete(&self, _: &str) -> Result<(), SecretError> {
        self.0.lock().unwrap().remove(0).map(|_| ())
    }
}

#[tokio::test]
async fn a_tracked_store_notes_each_outcome_but_not_a_call_that_never_ran() {
    let tracker = StatusTracker::new(false, Arc::new(|| {}));
    let script = Arc::new(Scripted(Mutex::new(vec![
        Ok(None),
        Err(SecretError::new("[keychain] the keyring is locked")),
        Err(SecretError::unrun("lane full")),
        Ok(Some("v".into())),
    ])));
    let store = TrackedStore::new(script, Arc::clone(&tracker));
    assert_eq!(tracker.snapshot().state, "unknown");
    store.get("a").await.unwrap();
    assert_eq!(tracker.snapshot().state, "ok", "an absent account is still a keychain that answered");
    store.get("a").await.unwrap_err();
    assert_eq!(tracker.snapshot().state, "locked");
    store.get("a").await.unwrap_err();
    assert_eq!(tracker.snapshot().state, "locked", "a call that never ran says nothing");
    store.get("a").await.unwrap();
    assert_eq!(tracker.snapshot().state, "ok");
    let _ = MemoryStore::default();
}

#[tokio::test]
async fn the_no_provider_report_is_a_fallback_only_on_linux() {
    for (linux, fallback) in [(true, true), (false, false)] {
        let tracker = StatusTracker::new(linux, Arc::new(|| {}));
        let mut missing = SecretError::new("no secret service");
        missing.no_provider = true;
        let store = TrackedStore::new(Arc::new(Scripted(Mutex::new(vec![Err(missing)]))), Arc::clone(&tracker));
        store.get("a").await.unwrap_err();
        assert_eq!(tracker.snapshot().fallback, fallback);
    }
}

fn tracker_with_notices(linux: bool) -> (Arc<StatusTracker>, Arc<std::sync::atomic::AtomicUsize>) {
    let notices = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&notices);
    let tracker = StatusTracker::new(
        linux,
        Arc::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }),
    );
    (tracker, notices)
}

#[test]
fn a_failure_raises_one_notice_unless_it_is_only_the_absence_of_a_keychain() {
    use crate::status::FailureCode;
    let (tracker, notices) = tracker_with_notices(false);
    let count = || notices.load(std::sync::atomic::Ordering::SeqCst);
    tracker.note_failure("something else broke", FailureCode::Other);
    assert_eq!(count(), 1);
    tracker.note_failure("cannot reach the keyring", FailureCode::Unreachable);
    assert_eq!(count(), 1, "an unreachable keyring raises nothing more");
    tracker.note_ok();
    assert_eq!(count(), 1, "a success raises nothing");
}

#[test]
fn only_linux_reports_the_private_file_as_a_fallback_and_only_after_a_failure() {
    use crate::status::FailureCode;
    for (linux, fallback) in [(true, true), (false, false)] {
        let (tracker, _) = tracker_with_notices(linux);
        assert!(!tracker.snapshot().fallback);
        tracker.note_failure("no provider", FailureCode::Unavailable);
        assert_eq!(tracker.snapshot().fallback, fallback, "linux: {linux}");
    }
}
