//! Loopback I/O awaited under a paused clock, for the tests that serve and dial a real socket with `start_paused`.

/// The wall time a held wait may take: it passes only on a real hang.
const WALL: std::time::Duration = std::time::Duration::from_secs(30);

/// Awaits loopback I/O with the paused clock held still. The kernel completes it on its own schedule (macOS hands loopback
/// packets to its network thread), and a paused runtime with nothing ready meanwhile jumps the clock to its next timer: a
/// keep-alive or header expiry, a connect timeout, or the caller's own deadline. A running blocking task keeps tokio from
/// auto-advancing; the deadline here is wall time.
#[allow(clippy::disallowed_methods, reason = "test setup: a live blocking task is tokio's one hold on a paused clock's auto-advance")]
pub(crate) async fn on_the_wire<T>(waiting_for: &str, future: impl std::future::Future<Output = T>) -> T {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let mut hold = tokio::task::spawn_blocking(move || held.recv_timeout(WALL));
    tokio::select! {
        biased;
        out = future => {
            drop(release);
            let _ = hold.await;
            out
        }
        _ = &mut hold => panic!("{waiting_for} did not arrive within {WALL:?} of wall time"),
    }
}
