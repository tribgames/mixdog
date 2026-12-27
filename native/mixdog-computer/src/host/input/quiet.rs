//! The wait action, which may end early once the window layer stays quiet
//! (Do-Wait, input-pointer.ps1:237-256; quiet-wait.ps1:12-61). A sample is
//! window metadata only: the window set in z-order, the foreground window and
//! each window's title, state and bounds.

use super::super::{Host, Res, sleep_ms};
use crate::obj;
use crate::protocol::{Obj, Req, round_half_even};
use serde_json::json;
use std::time::{Duration, Instant};

const SAMPLE_INTERVAL_MS: f64 = 200.0;
/// Consecutive unchanged comparisons that end the wait: 3 equal samples.
const EQUAL_RUN: u32 = 2;

/// The wait's own clock, so a test sees every deadline and can wake late.
trait Clock {
    fn elapsed_ms(&self) -> f64;
    /// Sleeps until the clock reads `until_ms` (Start-QuietSleep).
    fn sleep_until(&self, until_ms: f64);
}

struct Wall(Instant);

impl Clock for Wall {
    fn elapsed_ms(&self) -> f64 {
        self.0.elapsed().as_secs_f64() * 1000.0
    }
    fn sleep_until(&self, until_ms: f64) {
        let ms = until_ms - self.elapsed_ms();
        if ms > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(ms / 1000.0));
        }
    }
}

#[derive(Debug, PartialEq)]
struct Outcome {
    quiet: bool,
    waited_ms: i64,
}

/// Waits `seconds`, already checked to be 0..30. Only a wait that asks for it
/// ends once the window layer stops changing; any other is a fixed pause.
pub(super) fn wait(host: &Host, req: &Req, seconds: f64) -> Res<Obj> {
    if req.bool_true("quiet") && seconds > 0.0 {
        let outcome = until_quiet(seconds, &mut || sample(host), &Wall(Instant::now()))?;
        return Ok(obj! { "text" => report(&outcome, seconds).to_string() });
    }
    sleep_ms((seconds * 1000.0) as u64);
    Ok(obj! { "text" => format!("waited {seconds}s") })
}

/// Get-QuietSample.
fn sample(host: &Host) -> Res<String> {
    let rows: Vec<String> = host
        .desktop
        .windows()?
        .iter()
        .map(|w| format!("{}|{}|{}|{}|{}|{},{},{},{}", w.id(), w.title, w.focused, w.minimized, w.maximized, w.x, w.y, w.width, w.height))
        .collect();
    Ok(rows.join("\n"))
}

/// Wait-UntilQuiet. The requested time is a cap. A next sample only starts
/// when a full interval plus a sample's cost still fits before it, so every
/// compared pair is a full interval apart and no sample starts past the cap.
fn until_quiet(seconds: f64, sample: &mut dyn FnMut() -> Res<String>, clock: &dyn Clock) -> Res<Outcome> {
    let cap_ms = round_half_even(seconds * 1000.0) as f64;
    let mut previous: Option<String> = None;
    let mut equal_run = 0;
    loop {
        let started_ms = clock.elapsed_ms();
        let current = sample()?;
        let cost_ms = clock.elapsed_ms() - started_ms;
        if previous.as_deref() == Some(current.as_str()) {
            equal_run += 1;
            if equal_run >= EQUAL_RUN {
                return Ok(Outcome { quiet: true, waited_ms: round_half_even(clock.elapsed_ms()) });
            }
        } else {
            equal_run = 0;
        }
        previous = Some(current);
        // A shortened interval is no evidence of stability: when a full
        // interval and the next sample no longer fit, sleep out the cap.
        if cap_ms - clock.elapsed_ms() <= SAMPLE_INTERVAL_MS + cost_ms {
            break;
        }
        clock.sleep_until(clock.elapsed_ms() + SAMPLE_INTERVAL_MS);
        // A late wake must not start a sample the cap has no room for.
        if cap_ms - clock.elapsed_ms() <= cost_ms {
            break;
        }
    }
    clock.sleep_until(cap_ms);
    Ok(Outcome { quiet: false, waited_ms: round_half_even(clock.elapsed_ms()) })
}

/// Do-Wait's reply, which travels as the result's JSON text.
fn report(outcome: &Outcome, seconds: f64) -> serde_json::Value {
    let mut quiet_wait = obj! {
        "ended_early" => outcome.quiet,
        "waited_ms" => outcome.waited_ms,
        "requested_ms" => round_half_even(seconds * 1000.0),
    };
    if !outcome.quiet {
        quiet_wait.insert("reason".into(), json!("still_changing"));
    }
    // Seconds to two places, without trailing zeros.
    let waited = format!("{:.2}", outcome.waited_ms as f64 / 1000.0);
    let waited = waited.trim_end_matches('0').trim_end_matches('.');
    json!({
        "ok": true,
        "action": "wait",
        "message": format!("waited {waited}s"),
        "quiet_wait": quiet_wait,
    })
}
