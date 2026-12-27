//! The wall clock a provider stamps its session state with (`Date.now()`).
//!
//! A development-only seam, compiled only under `cfg(test)` or the `test-support` feature (which `build.rs` refuses in a
//! release-profile build) and inert unless a test sets it: [`set`] fixes the time a recording's frozen `Date.now`
//! returned, so a replay stamps what Node stamped. The time belongs to the replay's scope (`random::run_scoped`): every
//! thread of the replay reads it, no other work does. Without one, the time is the system's.

use std::time::{SystemTime, UNIX_EPOCH};

/// A scope's scripted clock: a fixed time, or a start moving with tokio's clock.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy)]
enum Scripted {
    Fixed(u64),
    Followed(u64, tokio::time::Instant),
}

#[cfg(any(test, feature = "test-support"))]
static CLOCK: crate::random::scripted::Script<Scripted> = crate::random::scripted::Script::new();

/// Unix milliseconds: this scope's scripted time when its test set one, else the system's.
pub(crate) fn now_ms() -> u64 {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(scripted) = CLOCK.peek() {
        return match scripted {
            Scripted::Fixed(ms) => ms,
            Scripted::Followed(at, since) => at + tokio::time::Instant::now().saturating_duration_since(since).as_millis() as u64,
        };
    }
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// [`now_ms`] for the replays' own clocks: the time a recording's frozen `Date.now` returned, moving with the paused clock.
#[cfg(any(test, feature = "test-support"))]
pub fn scripted_now_ms() -> u64 {
    now_ms()
}

/// Fixes this scope's wall clock at `ms`; `None` puts back the system's.
#[cfg(any(test, feature = "test-support"))]
pub fn set(ms: Option<u64>) {
    CLOCK.set(ms.map(|ms| [Scripted::Fixed(ms)].into()));
}

/// Starts this scope's wall clock at `ms` now and moves it with tokio's (paused) clock, as a recording's frozen
/// `Date.now` moved with its fake timers; `None` puts back the system's.
#[cfg(any(test, feature = "test-support"))]
pub fn follow(ms: Option<u64>) {
    CLOCK.set(ms.map(|ms| [Scripted::Followed(ms, tokio::time::Instant::now())].into()));
}

/// Removes scope `id`'s clock (the scope ended).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn clear(id: u64) {
    CLOCK.clear(id);
}
