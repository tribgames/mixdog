//! Holding a media job for its provider's limit. A refusal that names when it clears keeps the job and sends it
//! then; every job of the same lane and account waits behind a limit the lane already knows instead of meeting it
//! again. A held job is written down so a restart picks it up, and the record is gone before the job is sent.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use mixdog_rt::time::Instant;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use super::jobs::MediaFailure;
use super::upstream::ProviderWait;

/// How long after its first send a job may still be sent: the media tool waits this long for an image job and an
/// image lane gives one request as long, so a job is done within this hold and one send under its lane's own bound.
pub(super) const MAX_HOLD: Duration = Duration::from_secs(180);
const HELD_SUFFIX: &str = ".held.json";

struct Gate {
    /// Nothing is sent before it: the latest wait a refusal named.
    until: Option<Instant>,
    /// Requests of the lane and account the provider is answering now.
    in_flight: usize,
    /// A refusal met the gate since it was last idle: sends go one by one, each answer letting two more go.
    paced: bool,
    /// Sends the answers of a paced gate let through.
    released: usize,
    /// The refusal that holds the gate: the answer of a job that cannot wait for it.
    refusal: Option<MediaFailure>,
    /// Bumped whenever a request settles, so a waiter looks again; its receivers are the waiters.
    settled: watch::Sender<u64>,
}

impl Default for Gate {
    fn default() -> Self {
        Self { until: None, in_flight: 0, paced: false, released: 0, refusal: None, settled: watch::channel(0).0 }
    }
}

/// What a send waits for before it may go: a time, or an answer to a request in flight.
pub(super) enum Hold {
    Until(Instant),
    Settle,
}

/// A send the gate holds back, with the refusal that holds it.
pub(super) struct Held {
    pub hold: Hold,
    pub refusal: Option<MediaFailure>,
    /// Changes when a request of the gate settles; held while waiting so the gate counts the waiter.
    pub settled: watch::Receiver<u64>,
}

pub(super) fn gate_key(lane: &str, account: &str) -> String {
    format!("{lane}\n{account}")
}

/// One gate per lane and account.
#[derive(Default)]
pub(super) struct Gates(Mutex<HashMap<String, Gate>>);

impl Gates {
    /// Takes a send through the gate, or names what must pass first.
    pub(super) fn claim(&self, key: &str) -> Option<Held> {
        let mut gates = self.0.lock().unwrap();
        let gate = gates.entry(key.to_owned()).or_default();
        gate.until = gate.until.filter(|until| *until > Instant::now());
        let hold = match gate.until {
            Some(until) => Some(Hold::Until(until)),
            None if gate.paced && gate.in_flight > 0 && gate.released == 0 => Some(Hold::Settle),
            None => None,
        };
        if let Some(hold) = hold {
            return Some(Held { hold, refusal: gate.refusal.clone(), settled: gate.settled.subscribe() });
        }
        gate.released = gate.released.saturating_sub(1);
        gate.in_flight += 1;
        None
    }

    /// A claimed send was answered; `refused` is a refusal naming a wait. Answers whether another request of the
    /// gate is still in flight, the only thing an in-flight refusal can wait for.
    pub(super) fn answered(&self, key: &str, refused: Option<&MediaFailure>) -> bool {
        let mut gates = self.0.lock().unwrap();
        let gate = gates.entry(key.to_owned()).or_default();
        gate.in_flight = gate.in_flight.saturating_sub(1);
        match refused.and_then(|failure| failure.wait.map(|wait| (failure, wait))) {
            Some((failure, wait)) => {
                if let ProviderWait::For(wait) = wait
                    && let Some(until) = Instant::now().checked_add(wait)
                {
                    gate.until = Some(gate.until.map_or(until, |held| held.max(until)));
                }
                gate.paced = true;
                gate.refusal = Some(failure.clone());
            }
            None if gate.paced => gate.released += 2,
            None => {}
        }
        let idle = gate.in_flight == 0 && gate.settled.receiver_count() == 0 && gate.until.is_none_or(|until| until <= Instant::now());
        if idle && refused.is_none() {
            (gate.until, gate.paced, gate.released, gate.refusal) = (None, false, 0, None);
        }
        gate.settled.send_modify(|count| *count += 1);
        gate.in_flight > 0
    }

    /// A claimed send was not made: its place goes to the next waiter.
    pub(super) fn withdrawn(&self, key: &str) {
        let mut gates = self.0.lock().unwrap();
        let gate = gates.entry(key.to_owned()).or_default();
        gate.in_flight = gate.in_flight.saturating_sub(1);
        if gate.paced {
            gate.released += 1;
        }
        gate.settled.send_modify(|count| *count += 1);
    }

    /// Holds the gate until `until` for `refusal`, as a restored job's wait does.
    pub(super) fn hold_until(&self, key: &str, until: Instant, refusal: Option<MediaFailure>) {
        let mut gates = self.0.lock().unwrap();
        let gate = gates.entry(key.to_owned()).or_default();
        gate.until = Some(gate.until.map_or(until, |held| held.max(until)));
        gate.paced = true;
        gate.refusal = gate.refusal.take().or(refusal);
    }
}

/// A held job as written down: enough to start it again under its own id after a restart.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HeldJob {
    pub id: String,
    pub snapshot: Value,
    /// The start request as it came.
    pub input: Value,
    pub allow_record: bool,
    pub lane: String,
    pub account: String,
    /// When the wait ends (epoch ms); none: when a request in flight settles, which a restart has none of.
    pub until: Option<i64>,
    /// The last time the job may be sent (epoch ms): a restart keeps the time already spent.
    #[serde(default)]
    pub send_by: Option<i64>,
    /// The refusal that holds the job, its answer if the wait cannot end in time.
    #[serde(default)]
    pub refusal: Option<HeldRefusal>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HeldRefusal {
    pub message: String,
    pub code: Option<String>,
    pub resets_at: Option<String>,
}

impl HeldRefusal {
    pub(super) fn of(failure: &MediaFailure) -> Self {
        Self { message: failure.message.clone(), code: failure.code.clone(), resets_at: failure.resets_at.clone() }
    }

    pub(super) fn failure(&self) -> MediaFailure {
        let mut failure = MediaFailure::new(self.message.clone(), "");
        failure.code = self.code.clone();
        failure.resets_at = self.resets_at.clone();
        failure
    }
}

pub(super) fn held_path(media_dir: &Path, id: &str) -> PathBuf {
    media_dir.join("pending").join(format!("{id}{HELD_SUFFIX}"))
}

pub(super) fn write_held(media_dir: &Path, held: &HeldJob) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(held).map_err(std::io::Error::other)?;
    super::store::write_atomic(&held_path(media_dir, &held.id), &bytes, false)
}

/// Removes a held record; one already gone is removed.
#[allow(clippy::disallowed_methods, reason = "a durability-lane job, or a cancel that must not answer before the record is gone")]
pub(super) fn remove_held(media_dir: &Path, id: &str) -> std::io::Result<()> {
    match std::fs::remove_file(held_path(media_dir, id)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[allow(clippy::disallowed_methods, reason = "read once while the job table is built")]
pub(super) fn read_held(media_dir: &Path) -> Vec<HeldJob> {
    let Ok(entries) = std::fs::read_dir(media_dir.join("pending")) else { return Vec::new() };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(HELD_SUFFIX))
        .filter_map(|entry| std::fs::read(entry.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<HeldJob>(&bytes).ok())
        .collect()
}

/// How long until `at` (epoch ms) from `now` (epoch ms), as a time on this process's clock.
pub(super) fn instant_of(at: i64, now: i64) -> Instant {
    Instant::now() + Duration::from_millis(u64::try_from(at - now).unwrap_or(0))
}
