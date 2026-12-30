//! Holding a media job for its provider's limit. A refusal that names when it clears keeps the job and sends it
//! then; every job of the same lane and account waits behind a limit the lane already knows instead of meeting it
//! again. A held job is written down so a restart picks it up, and the record is gone before the job is sent.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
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

impl Gate {
    /// No request in flight, no waiter and no wait still to run.
    fn quiet(&self, now: Instant) -> bool {
        self.in_flight == 0 && self.settled.receiver_count() == 0 && self.until.is_none_or(|until| until <= now)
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

/// The key of a [`LanePauses`] pause for a job `payer` (an account, with the space of it that pays on a line of its own)
/// pays for: the account's, whatever space pays. Dreamina does not say what it judges by, and choosing another space of a
/// refused account must not be a way around its refusal.
pub(super) fn pause_key(lane: &str, payer: &str) -> String {
    gate_key(lane, payer.split('\n').next().unwrap_or_default())
}

/// The lane a key of [`gate_key`] or [`pause_key`] names.
pub(super) fn key_lane(key: &str) -> &str {
    key.split('\n').next().unwrap_or_default()
}

/// One gate per lane and account while it holds something: the accounts are any a request names, so a gate that holds
/// nothing is dropped. A paced one stays until the send after its wait has its answer.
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
                // What other jobs fail with while it holds; the usage its request reported is that request's alone.
                gate.refusal = Some(MediaFailure { usage: None, ..failure.clone() });
            }
            None if gate.paced => gate.released += 2,
            None => {}
        }
        gate.settled.send_modify(|count| *count += 1);
        let others = gate.in_flight > 0;
        if refused.is_none() && gate.quiet(Instant::now()) {
            gates.remove(key);
        }
        others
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
        if !gate.paced && gate.quiet(Instant::now()) {
            gates.remove(key);
        }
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

/// How long a lane sends nothing after its provider refused a submission, then after each refusal in a row of the one
/// job sent to ask; the last for every further one.
const PAUSES: [Duration; 4] = [Duration::from_secs(5 * 60), Duration::from_secs(15 * 60), Duration::from_secs(30 * 60), Duration::from_secs(60 * 60)];
/// How long the next job waits to ask when the answer to the one before left open whether it runs: a query half a minute
/// after the submission settles that.
const UNCLEAR_WAIT: Duration = Duration::from_secs(60);
/// How long after a pause ended a refusal still belongs to its episode. Dreamina refused for 44 minutes in the one
/// episode seen (2026-12-30): an hour without a refusal is longer than that.
const EPISODE_GAP: Duration = Duration::from_secs(60 * 60);
const PAUSES_FILE: &str = "lane-pauses.json";

/// A lane whose provider refused a submission of an account: nothing of that account goes until `until`, then one job at a time until one is taken.
struct Pause {
    until: Instant,
    /// `until` in epoch ms.
    until_ms: i64,
    /// Its place in [`PAUSES`].
    step: usize,
    /// What the provider said.
    reason: String,
    /// The job sent after the pause, until its answer.
    asking: Option<String>,
    /// The job whose answer the lane waits out now. Its run may still turn out to be taken.
    answered: Option<String>,
}

impl Pause {
    /// Job `id` was answered: nothing goes for `wait`; `now` is the epoch ms.
    fn wait(&mut self, id: &str, wait: Duration, now: i64) {
        self.until = Instant::now() + wait;
        self.until_ms = now + i64::try_from(wait.as_millis()).unwrap_or(i64::MAX / 2);
        self.asking = None;
        self.answered = Some(id.to_owned());
    }

    /// Whether a refusal at `now` (epoch ms) is of another episode.
    fn past(&self, now: i64) -> bool {
        now.saturating_sub(self.until_ms) >= i64::try_from(EPISODE_GAP.as_millis()).unwrap_or(i64::MAX)
    }
}

/// A [`Pause`] as written down, so a restart does not cut it short.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PauseRecord {
    until: i64,
    step: usize,
    reason: String,
}

/// How many of its queued jobs a lane's free slots may take.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Admits {
    All,
    One,
    None,
}

/// What a submission waits for: the end of its lane's pause, or without one the answer to the job sent before it.
pub(in crate::media) struct LaneWait {
    pub until: Option<Instant>,
    pub changed: watch::Receiver<()>,
}

/// The lanes paused after a refusal that names no time it clears at, unlike the limits [`Gates`] waits out. Each `lane` its
/// functions take is a [`pause_key`].
pub(super) struct LanePauses {
    lanes: Mutex<HashMap<String, Pause>>,
    changed: watch::Sender<()>,
}

impl LanePauses {
    /// The pauses an earlier start wrote down.
    pub(super) fn read(media_dir: &Path, now: i64) -> Self {
        let kept = super::store::read_state(&media_dir.join(PAUSES_FILE), Value::is_object).ok().flatten();
        let records: HashMap<String, PauseRecord> = kept.and_then(|kept| serde_json::from_value(kept).ok()).unwrap_or_default();
        let lanes = records.into_iter().map(|(lane, record)| {
            let pause = Pause {
                until: instant_of(record.until, now),
                until_ms: record.until,
                step: record.step.min(PAUSES.len() - 1),
                reason: record.reason,
                asking: None,
                answered: None,
            };
            (lane, pause)
        });
        Self { lanes: Mutex::new(lanes.collect()), changed: watch::channel(()).0 }
    }

    /// Writes the pauses still on, for [`read`](Self::read).
    pub(super) fn write(&self, media_dir: &Path) -> std::io::Result<()> {
        let records: HashMap<String, PauseRecord> = self
            .lanes
            .lock()
            .unwrap()
            .iter()
            .map(|(lane, pause)| (lane.clone(), PauseRecord { until: pause.until_ms, step: pause.step, reason: pause.reason.clone() }))
            .collect();
        super::store::write_atomic(&media_dir.join(PAUSES_FILE), &serde_json::to_vec(&records).map_err(std::io::Error::other)?, false)
    }

    /// When each pause ends, by lane.
    pub(super) fn ends(&self) -> Vec<(String, Instant)> {
        self.lanes.lock().unwrap().iter().map(|(lane, pause)| (lane.clone(), pause.until)).collect()
    }

    /// Job `id`'s submission of `ago` was refused for `reason`; `now` is the epoch ms. Answers when the pause this starts
    /// ends: the first of an episode, or the next longer one when the job that asked was refused within [`EPISODE_GAP`] of
    /// the last pause. A refusal of any other
    /// job sent before the pause belongs to it and changes nothing.
    pub(super) fn refused(&self, lane: &str, id: &str, reason: &str, ago: Duration, now: i64) -> Option<Instant> {
        let mut lanes = self.lanes.lock().unwrap();
        let step = match lanes.get(lane) {
            None => 0,
            Some(pause) if pause.past(now) => 0,
            Some(pause) if pause.asking.as_deref() == Some(id) => (pause.step + 1).min(PAUSES.len() - 1),
            Some(_) => return None,
        };
        let left = PAUSES[step].saturating_sub(ago);
        let mut pause = Pause { until: Instant::now(), until_ms: now, step, reason: reason.to_owned(), asking: None, answered: None };
        pause.wait(id, left, now);
        let until = pause.until;
        lanes.insert(lane.to_owned(), pause);
        drop(lanes);
        self.changed.send_replace(());
        Some(until)
    }

    /// The job that asked, `id`, was answered with an error that leaves open whether it runs: the next one asks after
    /// [`UNCLEAR_WAIT`], the pause no longer than before. Answers when that is; none for a job the lane does not wait on.
    pub(super) fn unclear(&self, lane: &str, id: &str, now: i64) -> Option<Instant> {
        let mut lanes = self.lanes.lock().unwrap();
        let pause = lanes.get_mut(lane).filter(|pause| pause.asking.as_deref() == Some(id))?;
        pause.wait(id, UNCLEAR_WAIT, now);
        let until = pause.until;
        drop(lanes);
        self.changed.send_replace(());
        Some(until)
    }

    /// Job `id`'s submission was taken. Whether that ends the pause: only the job that asks, or the one whose answer the
    /// lane waits out, decides that.
    pub(super) fn taken(&self, lane: &str, id: &str) -> bool {
        let mut lanes = self.lanes.lock().unwrap();
        let decides = |pause: &Pause| [&pause.asking, &pause.answered].into_iter().any(|job| job.as_deref() == Some(id));
        if !lanes.get(lane).is_some_and(decides) {
            return false;
        }
        lanes.remove(lane);
        drop(lanes);
        self.changed.send_replace(());
        true
    }

    /// Job `id` submits nothing more for now: no lane waits on it. While a run of it is `open`, that may still turn out to
    /// be taken. Answers the lane it asked for.
    pub(super) fn ended(&self, id: &str, open: bool) -> Option<String> {
        let mut lanes = self.lanes.lock().unwrap();
        let mut asked = None;
        for (lane, pause) in lanes.iter_mut() {
            if pause.asking.as_deref() == Some(id) {
                pause.asking = None;
                asked = Some(lane.clone());
            }
            if !open && pause.answered.as_deref() == Some(id) {
                pause.answered = None;
            }
        }
        drop(lanes);
        if asked.is_some() {
            self.changed.send_replace(());
        }
        asked
    }

    /// Gives job `id` the lane's turn to submit, or names what it waits for.
    pub(super) fn claim(&self, lane: &str, id: &str) -> Option<LaneWait> {
        let mut lanes = self.lanes.lock().unwrap();
        let pause = lanes.get_mut(lane)?;
        let until = (Instant::now() < pause.until).then_some(pause.until);
        if until.is_none() && pause.asking.as_deref().is_none_or(|asking| asking == id) {
            pause.asking = Some(id.to_owned());
            return None;
        }
        Some(LaneWait { until, changed: self.changed.subscribe() })
    }

    pub(super) fn admits(&self, lane: &str) -> Admits {
        match self.lanes.lock().unwrap().get(lane) {
            None => Admits::All,
            Some(pause) if Instant::now() < pause.until || pause.asking.is_some() => Admits::None,
            Some(_) => Admits::One,
        }
    }

    /// Until when the lane sends nothing (epoch ms; none once it only waits on one job's answer), and what its provider
    /// said; `None` for a lane that sends as usual.
    pub(super) fn why(&self, lane: &str) -> Option<(Option<i64>, String)> {
        let lanes = self.lanes.lock().unwrap();
        let pause = lanes.get(lane)?;
        Some(((Instant::now() < pause.until).then_some(pause.until_ms), pause.reason.clone()))
    }
}

/// A held job as written down: enough to start it again under its own id after a restart.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HeldJob {
    pub id: String,
    pub snapshot: Value,
    pub input: RestartInput,
    pub allow_record: bool,
    pub lane: String,
    /// The gate the job waits behind: its payer, or in a record written before the payer was kept, its pinned account.
    pub account: String,
    /// Who pays, bound when the job was submitted: a restart sends it as that account whatever is selected then.
    #[serde(default)]
    pub payer: Option<String>,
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

/// The start request a held job starts again from, its pictures named by their vault ids. The clips the user picked
/// are the bytes the job sends, by their place in `mediaReferences`: the record carries each as base64, encoded only
/// while it is written, and a restored job decodes it back.
#[derive(Clone, Debug)]
pub(super) struct RestartInput {
    pub value: Arc<Value>,
    pub clips: Vec<(usize, Arc<[u8]>)>,
}

impl Serialize for RestartInput {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let Value::Object(entries) = &*self.value else { return self.value.serialize(serializer) };
        let mut map = serializer.serialize_map(Some(entries.len()))?;
        for (key, value) in entries {
            match value {
                Value::Array(listed) if key == "mediaReferences" => map.serialize_entry(key, &PickedClips { listed, clips: &self.clips })?,
                _ => map.serialize_entry(key, value)?,
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for RestartInput {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self { value: Arc::new(Value::deserialize(deserializer)?), clips: Vec::new() })
    }
}

/// A job's clips as its record lists them: a picked one as `{ base64, mime, name }`.
struct PickedClips<'a> {
    listed: &'a [Value],
    clips: &'a [(usize, Arc<[u8]>)],
}

impl Serialize for PickedClips<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        struct Encoded<'a>(&'a [u8]);
        impl Serialize for Encoded<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(&base64::display::Base64Display::new(self.0, &base64::engine::general_purpose::STANDARD))
            }
        }
        struct Picked<'a>(&'a Value, &'a [u8]);
        impl Serialize for Picked<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("base64", &Encoded(self.1))?;
                map.serialize_entry("mime", &self.0["mime"])?;
                map.serialize_entry("name", &self.0["name"])?;
                map.end()
            }
        }
        let mut seq = serializer.serialize_seq(Some(self.listed.len()))?;
        for (index, entry) in self.listed.iter().enumerate() {
            match self.clips.iter().find(|(at, _)| *at == index) {
                Some((_, bytes)) => seq.serialize_element(&Picked(entry, bytes))?,
                None => seq.serialize_element(entry)?,
            }
        }
        seq.end()
    }
}

pub(super) fn held_path(media_dir: &Path, id: &str) -> PathBuf {
    media_dir.join("pending").join(format!("{id}{HELD_SUFFIX}"))
}

pub(super) fn write_held(media_dir: &Path, held: &HeldJob) -> std::io::Result<()> {
    super::store::write_atomic_with(&held_path(media_dir, &held.id), false, |file| {
        let mut out = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut out, held).map_err(std::io::Error::other)?;
        std::io::Write::flush(&mut out)
    })
}

/// Removes a held record; one already gone is removed.
#[allow(clippy::disallowed_methods, reason = "a durability-lane job, or the cancel of a call that cannot wait for the lane")]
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The minutes a pause that ends at `until` still runs.
    fn minutes(until: Instant) -> u64 {
        (until - Instant::now()).as_secs() / 60
    }

    #[tokio::test(start_paused = true)]
    async fn a_lane_pauses_longer_each_time_the_job_sent_after_its_pause_is_refused_too() {
        let pauses = LanePauses::read(Path::new("nowhere"), 0);
        let refused = |id: &str| pauses.refused("lane", id, "no", Duration::ZERO, 0).map(minutes);
        assert!(pauses.claim("lane", "a").is_none() && pauses.admits("lane") == Admits::All);
        assert_eq!(refused("a"), Some(5));
        for longer in [15, 30, 60, 60] {
            assert_eq!(refused("b"), None, "one sent before the pause belongs to it");
            assert!(pauses.claim("lane", "a").is_some_and(|wait| wait.until.is_some()) && pauses.admits("lane") == Admits::None);
            mixdog_rt::time::sleep_until(pauses.ends()[0].1).await;
            assert!(pauses.admits("lane") == Admits::One);
            assert!(pauses.claim("lane", "a").is_none(), "one job goes");
            assert!(pauses.claim("lane", "b").is_some_and(|wait| wait.until.is_none()), "the others wait for its answer");
            assert!(!pauses.taken("lane", "b") && refused("b").is_none(), "only its answer counts");
            assert_eq!(refused("a"), Some(longer));
        }
        mixdog_rt::time::sleep_until(pauses.ends()[0].1).await;
        assert!(pauses.claim("lane", "a").is_none() && pauses.taken("lane", "a"));
        assert!(pauses.claim("lane", "b").is_none() && pauses.why("lane").is_none() && pauses.admits("lane") == Admits::All);
        assert_eq!(refused("c"), Some(5), "a job taken starts the steps again");
    }

    #[tokio::test(start_paused = true)]
    async fn an_unclear_answer_to_the_job_that_asks_adds_no_step() {
        let pauses = LanePauses::read(Path::new("nowhere"), 0);
        assert!(pauses.unclear("lane", "a", 0).is_none() && pauses.why("lane").is_none(), "it starts no pause");
        pauses.refused("lane", "a", "no", Duration::ZERO, 0);
        assert!(pauses.unclear("lane", "b", 0).is_none());
        mixdog_rt::time::sleep_until(pauses.ends()[0].1).await;
        assert!(pauses.claim("lane", "b").is_none());
        let until = pauses.unclear("lane", "b", 0).unwrap();
        assert_eq!(until - Instant::now(), UNCLEAR_WAIT);
        mixdog_rt::time::sleep_until(until).await;
        assert!(pauses.claim("lane", "c").is_none());
        assert_eq!(pauses.refused("lane", "c", "no", Duration::ZERO, 0).map(minutes), Some(15));
    }

    /// A refusal within an hour of the last pause makes the next one longer, across a restart too; a later one starts again.
    #[tokio::test(start_paused = true)]
    async fn a_refusal_long_after_the_last_pause_starts_again_at_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let minute = 60_000;
        for (at, steps) in [(5 * minute + 59 * minute, 15), (5 * minute + 60 * minute, 5)] {
            let pauses = LanePauses::read(Path::new("nowhere"), 0);
            pauses.refused("lane", "a", "no", Duration::ZERO, 0);
            pauses.write(dir.path()).unwrap();
            for pauses in [pauses, LanePauses::read(dir.path(), at)] {
                mixdog_rt::time::sleep_until(pauses.ends()[0].1).await;
                assert!(pauses.claim("lane", "b").is_none());
                assert_eq!(pauses.refused("lane", "b", "no", Duration::ZERO, at).map(minutes), Some(steps));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_pause_outlives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let pauses = LanePauses::read(dir.path(), 0);
        pauses.refused("lane", "a", "no", Duration::ZERO, 1_000);
        pauses.write(dir.path()).unwrap();
        let next = LanePauses::read(dir.path(), 1_000);
        assert_eq!(next.why("lane"), Some((Some(301_000), "no".to_owned())));
        assert!(next.admits("lane") == Admits::None);
    }

    #[test]
    fn a_gate_is_dropped_once_it_holds_nothing() {
        let gates = Gates::default();
        assert!(gates.claim("answered").is_none());
        gates.answered("answered", None);
        assert!(gates.claim("withdrawn").is_none());
        gates.withdrawn("withdrawn");
        assert!(gates.claim("sending").is_none());
        let kept: Vec<String> = gates.0.lock().unwrap().keys().cloned().collect();
        assert_eq!(kept, ["sending"]);
    }

    #[test]
    fn after_a_wait_ends_with_no_job_behind_it_one_send_probes_the_limit() {
        let gates = Gates::default();
        assert!(gates.claim("lane").is_none());
        let mut refusal = MediaFailure::new("limit", "MEDIA_RATE_LIMITED");
        refusal.wait = Some(ProviderWait::For(Duration::ZERO));
        gates.answered("lane", Some(&refusal));
        let held: Vec<bool> = (0..4).map(|_| gates.claim("lane").is_some()).collect();
        assert_eq!(held, [false, true, true, true], "the others wait for the probe's answer");
        gates.answered("lane", None);
        assert_eq!((gates.claim("lane").is_none(), gates.claim("lane").is_none()), (true, true), "its answer lets two more go");
    }
}
