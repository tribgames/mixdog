//! The exec's `installProcessSignalCleanup({ name: 'mixdog-exec', timeoutMs: 20_000, cleanup })` (`headless-exec.mjs`
//! `startHeadlessRuntime`, `process-shutdown.mjs`), on the terminal's [`SignalCleanup`]: SIGINT, SIGTERM and SIGHUP (on Windows
//! Ctrl+C and the console's close) reach the run as an [`Interrupt`], and the run alone ends the process, with 130, 143 or 129
//! once its startup settled and its one shutdown ran, both within [`SIGNAL_CLEANUP_BUDGET`] of the signal. A process still here
//! a second after that deadline is ended with the signal's code (`hardExitTimer`). Every later signal, and any once the run
//! retired the handlers at the end of its shutdown, takes its default action; Ctrl+Break keeps the system's handling, as Node's
//! exec does not listen to `SIGBREAK`.
//!
//! The routine stays registered until the process ends: on Windows removing a routine waits for the one running, and for the
//! console's close that one holds the process for the run.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::Instant;

use mixdog_term::guard::CleanupConfig;
use mixdog_term::guard::SignalCleanup;
use mixdog_term::guard::signal_exit_code;
use tokio::sync::oneshot;

use super::run::Interrupt;
use super::run::Signal;

/// How long past the run's deadline the process may still live (`Math.max(1000, timeoutMs + 1000)`).
const FORCED_EXIT_GRACE: Duration = Duration::from_secs(1);

/// Installs the handlers for the rest of the process.
pub fn install() -> Signal {
    let (signalled, signal) = oneshot::channel();
    let signalled = Mutex::new(Some(signalled));
    let mut config = CleanupConfig::new("mixdog-exec");
    // The hook only hands the signal on and bounds the process, on the signal's own thread: the run's own deadline is the
    // cleanup's.
    config.exit = false;
    config.ctrl_break = false;
    config.before_cleanup = Some(Arc::new(move |reason: &str| {
        let arrived = Interrupt { code: signal_exit_code(reason), at: Instant::now() };
        if let Some(signalled) = signalled.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = signalled.send(arrived);
        }
        // Never returns before the process ends: Windows ends it once the console close's routine returns.
        let forced = arrived.deadline() + FORCED_EXIT_GRACE;
        while let Some(left) = forced.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()) {
            std::thread::park_timeout(left);
        }
        std::process::exit(arrived.code);
    }));
    let handlers = SignalCleanup::install(config);
    Signal {
        // The hook holding the sender lives as long as the handlers, which `retire` holds.
        first: Box::pin(async move { signal.await.unwrap_or_else(|_| unreachable!("the hook that holds the sender is kept")) }),
        retire: Box::new(move || handlers.retire()),
    }
}
