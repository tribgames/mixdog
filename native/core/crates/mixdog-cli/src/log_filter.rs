//! The core's log on its stderr, and what it leaves out of the WebRTC stack's lines.
//!
//! The stack (`webrtc`, `rtc` and the `rtc-*` crates under it) logs through `log`, in its own words: socket and
//! peer addresses, candidate lines, and the reason text a TURN server sends. None of that belongs in the daemon
//! log, and no part of such a line can be kept safely: the bridge hands over the formatted text, not its
//! arguments. So the stack's records stay out, whatever their level, and the record of a direct attempt is the
//! `direct-closed` line `mixdog-remote` writes itself.
//!
//! One switch of Mixdog's own lets them through for a developer: [`SWITCH`] set to anything but nothing. `RUST_LOG`
//! then decides their levels as it does every other record's; by itself it never opens the stack, whatever it
//! says about the stack's crates.

use std::fmt::Debug;
use std::io::Write;

use tracing::field::Field;
use tracing::field::Visit;
use tracing_log::NormalizeEvent;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::Directive;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::Context;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Set and not empty: the stack's records are logged. Named and read as `MIXDOG_DEBUG_SESSION_LOG` is.
pub(crate) const SWITCH: &str = "MIXDOG_DEBUG_WEBRTC_LOG";
const DRIVER: &str = "webrtc::peer_connection::driver";
const REFUSED_WRITE: &str = "Failed to write packet to ";

/// Whether a target (a module path) is inside the WebRTC stack: the crate is `webrtc`, `rtc` or an `rtc_*` one.
fn in_stack(target: &str) -> bool {
    let root = target.split("::").next().unwrap_or(target);
    root == "webrtc" || root == "rtc" || root.starts_with("rtc_")
}

/// Makes the core's stderr the process's log, filtered as the environment says.
pub(crate) fn install() {
    let asked_for = std::env::var_os(SWITCH).is_some_and(|value| !value.is_empty());
    subscriber(filters(&std::env::var("RUST_LOG").unwrap_or_default(), asked_for), std::io::stderr).init();
}

fn subscriber<W>((levels, webrtc_stack): (EnvFilter, WebRtcStack), writer: W) -> impl tracing::Subscriber + Send + Sync
where
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    tracing_subscriber::registry().with(levels).with(webrtc_stack).with(tracing_subscriber::fmt::layer().with_writer(writer))
}

/// `directives` is the value of `RUST_LOG` (empty when unset), read as `EnvFilter::from_default_env` reads it.
fn filters(directives: &str, asked_for: bool) -> (EnvFilter, WebRtcStack) {
    // `EnvFilter` reports a directive it cannot read with `eprintln!`, which ends the process when stderr takes no line.
    let readable: Vec<&str> = directives
        .split(',')
        .filter(|directive| !directive.is_empty())
        .filter(|directive| match directive.parse::<Directive>() {
            Ok(_) => true,
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "ignoring `{directive}`: {error}");
                false
            }
        })
        .collect();
    (EnvFilter::new(readable.join(",")), WebRtcStack { asked_for })
}

/// Keeps the stack's records out of the log. The stack logs through `log`, whose records the bridge turns into
/// events of target `log`: the record's own target is in the normalized metadata.
struct WebRtcStack {
    /// [`SWITCH`] is on: its records pass, except the driver's line for one datagram a socket
    /// refused. ICE checks every local interface against every candidate, and an interface that cannot reach one
    /// (a virtual adapter without a route out) has each check refused: one such line per packet for the life of
    /// an attempt.
    asked_for: bool,
}

impl<S: tracing::Subscriber> Layer<S> for WebRtcStack {
    fn event_enabled(&self, event: &tracing::Event<'_>, _: Context<'_, S>) -> bool {
        let normalized = event.normalized_metadata();
        let target = normalized.as_ref().map_or_else(|| event.metadata().target(), |metadata| metadata.target());
        if !in_stack(target) {
            return true;
        }
        if !self.asked_for {
            return false;
        }
        if target != DRIVER {
            return true;
        }
        let mut refused = RefusedWrite(false);
        event.record(&mut refused);
        !refused.0
    }
}

struct RefusedWrite(bool);

impl Visit for RefusedWrite {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}").starts_with(REFUSED_WRITE);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    use super::*;

    static REFUSED: AtomicBool = AtomicBool::new(false);

    struct FullDisk;

    impl std::io::Write for FullDisk {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            REFUSED.store(true, Ordering::SeqCst);
            Err(std::io::ErrorKind::StorageFull.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Set in the child process that logs: its `RUST_LOG`.
    const CHILD: &str = "MIXDOG_TEST_FULL_DISK_LOG";

    /// A full disk refuses the log's own write and every other write to stderr alike. The harness's capture never refuses
    /// one, so the core's log runs in a child whose stderr is a pipe with its reader gone.
    #[test]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the test runs itself in a process whose stderr refuses every write")]
    fn a_line_a_full_disk_refuses_is_dropped_and_the_process_goes_on() {
        if let Ok(directives) = std::env::var(CHILD) {
            assert!(writeln!(std::io::stderr(), "probe").is_err(), "stderr takes a line");
            subscriber(filters(&directives, false), || FullDisk).init();
            tracing::error!("a line the disk has no room for");
            assert!(REFUSED.load(Ordering::SeqCst), "the line never reached the writer");
            return;
        }
        let ended = ["warn", "warn,webrtc=typo"].map(|directives| {
            let (reader, stderr) = std::io::pipe().unwrap();
            drop(reader);
            let ran = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "log_filter::tests::a_line_a_full_disk_refuses_is_dropped_and_the_process_goes_on", "--nocapture"])
                .env(CHILD, directives)
                .stderr(stderr)
                .output()
                .unwrap();
            (directives, ran.status.success(), String::from_utf8_lossy(&ran.stdout).into_owned())
        });
        assert!(ended.iter().all(|(_, went_on, said)| *went_on && said.contains("1 passed")), "{ended:#?}");
    }
}
