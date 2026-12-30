//! Media generation jobs. Image lanes answer in one request, video lanes poll for minutes, so
//! both run as background jobs with a polled snapshot that outlives the window. The lane catalog
//! and adapters belong to the provider layer and sit behind [`MediaGenerator`]; every snapshot
//! change is also broadcast so the scoped `media:<jobId>` section feed can push it.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use indexmap::IndexMap;
use mixdog_rt::time::Instant;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::accounts;
use super::dreamina;
use super::edits::{self, EditRequest};
use super::hold::{self, Admits, Gates, Held, HeldJob, HeldRefusal, Hold, LanePauses, LaneWait, MAX_HOLD, RestartInput};
use super::ledger::{MediaUsageCall, MediaUsageLedger};
use super::renditions::StillRenditions;
use super::store::MediaStore;
use super::upstream::ProviderWait;
use super::variants;

mod records;
mod validation;

pub(super) use records::hide_batch_job;
use records::{PersistedJob, media_dir_of, mutate_persisted_jobs, read_persisted_jobs, remove_each, remove_pending_mask_file};
pub(super) use validation::{CHOICES, refusal_json};
use validation::{check_choices, check_clips, clips_of, references_of, validate_references};

/// Finished jobs stay readable so a slow poller still sees the terminal state.
const TERMINAL_TTL_MS: i64 = 10 * 60_000;
const MAX_PROMPT_CHARS: usize = 8_000;
/// Generations a lane [`lanes`](super::lanes) does not declare runs at once; every declared one states its own number.
const DEFAULT_MAX_ACTIVE_JOBS: usize = 4;
/// How long a job keeps one of its lane's slots: past a typical run, an image's (Dreamina's slowest seen 227s, one
/// image request 400s at most) or a video's or a sound's (other lanes poll a video for 900s). Past it the job goes on
/// without the slot, so this bounds only how long a run keeps the next one of its lane waiting.
const IMAGE_SLOT: Duration = Duration::from_secs(600);
const CLIP_SLOT: Duration = Duration::from_secs(1200);
pub(super) const MAX_REFERENCE_BYTES: usize = 12 * 1024 * 1024;
/// The pictures a video run takes when its model names no limit of its own.
pub(super) const DEFAULT_VIDEO_REFERENCES: usize = 7;
/// Per-phase timeout for `MediaJobs::price`'s `resolve` step (cold catalog load), matching
/// `dreamina::PRICE_BUDGET` (25s) so `resolve` + `Dreamina::price` totals at most 50s.
pub(super) const PRICE_RESOLVE_TIMEOUT: Duration = dreamina::PRICE_BUDGET;
pub use super::upstream::MAX_GENERATED_MEDIA_BYTES;

#[derive(Debug, Clone)]
pub struct MediaFailure {
    pub message: String,
    pub code: Option<String>,
    /// What the provider reported before the request failed: still billed.
    pub usage: Option<Box<Value>>,
    /// When a usage window reopens (ISO time), if the provider reported one.
    pub resets_at: Option<String>,
    /// Nothing was sent because of the reference images: every blocker, which the job's snapshot names one by one.
    pub refusal: Option<Box<mixdog_image_egress::NotSent>>,
    /// The provider refused for a limit that clears: when the same request can be sent again.
    pub wait: Option<ProviderWait>,
    /// The provider's last word on a charged run whose result is not saved: asking about it on brings nothing.
    pub definite: bool,
    /// `MEDIA_DISK_CRITICAL`: what the disk still has.
    pub free_bytes: Option<Box<u64>>,
}

impl MediaFailure {
    pub fn new(message: impl Into<String>, code: &str) -> Self {
        Self {
            message: message.into(),
            code: Some(code.to_owned()),
            usage: None,
            resets_at: None,
            refusal: None,
            wait: None,
            definite: false,
            free_bytes: None,
        }
    }

    pub(super) fn definite(self) -> Self {
        Self { definite: true, ..self }
    }
}

/// A video or audio clip a job works from: the video an edit or an extension reworks, or a clip a
/// generation follows. A studio asset is read from the store; a picked file arrives whole.
#[derive(Debug, Clone)]
pub struct MediaClip {
    /// `video` or `audio`.
    pub kind: &'static str,
    pub mime: String,
    pub name: String,
    pub bytes: Arc<[u8]>,
    /// The index entry of the studio asset it came from.
    pub asset: Option<Value>,
}

/// A validated request: the lane and model a generation will really use.
#[derive(Debug, Clone)]
pub struct ResolvedMedia {
    pub kind: String,
    pub lane: String,
    pub model: String,
    /// Maximum reference images the model accepts.
    pub max_references: usize,
    /// The model the request really names when it is not the listed one (the ChatGPT lane's orchestrator).
    pub request_model: Option<String>,
    /// The model's effective controls as the catalog lists them.
    pub controls: Value,
}

pub use super::references::Reference;

#[derive(Clone)]
pub struct GenerationRequest {
    pub resolved: ResolvedMedia,
    pub prompt: String,
    pub options: Value,
    pub references: Vec<Reference>,
    pub clips: Vec<MediaClip>,
    pub cancel: CancellationToken,
    /// The connected account the whole job runs as (`mixdog exec --account`); empty: the lane's own.
    pub account: String,
    pub session_id: String,
    pub source_type: String,
    /// Reports 0..1 or 0..100.
    pub progress: Arc<dyn Fn(f64) + Send + Sync>,
}

/// A generation to price before it runs, as its start request would ask for it.
pub struct PriceRequest {
    pub resolved: ResolvedMedia,
    /// Speech is priced by the words it reads.
    pub prompt: String,
    pub options: Value,
    pub references: Vec<Reference>,
    pub clips: Vec<MediaClip>,
}

/// One file a generation produced.
#[derive(Debug, Clone)]
pub struct MediaOutput {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub duration_seconds: Option<f64>,
    /// What the asset keeps beside the file: the search a grounded image followed, the lyrics of a song,
    /// the Dreamina sample a draft can be promoted from.
    pub meta: Map<String, Value>,
}

impl MediaOutput {
    pub fn new(bytes: Vec<u8>, mime: impl Into<String>, duration_seconds: Option<f64>) -> Self {
        Self { bytes, mime: mime.into(), duration_seconds, meta: Map::new() }
    }
}

#[derive(Debug, Clone)]
pub struct GeneratedMedia {
    /// Every result in the provider's order: several when the generation asked for a count.
    pub outputs: Vec<MediaOutput>,
    pub revised_prompt: Option<String>,
    /// Normalized provider-reported usage (`media::usage`), billed once the provider has answered.
    pub usage: Option<Value>,
    /// Credits the generation spent, on a lane that charges credits.
    pub credits: Option<i64>,
    /// What the whole result falls short of, said once: the job's warning. Without it the job takes its first result's.
    pub warning: Option<String>,
}

impl GeneratedMedia {
    pub fn single(bytes: Vec<u8>, mime: impl Into<String>, revised_prompt: Option<String>, duration_seconds: Option<f64>, usage: Option<Value>) -> Self {
        Self { outputs: vec![MediaOutput::new(bytes, mime, duration_seconds)], revised_prompt, usage, credits: None, warning: None }
    }
}

#[async_trait]
pub trait MediaGenerator: Send + Sync {
    /// Validates lane/kind/model (and credentials) before a job exists.
    async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure>;
    /// [`resolve`](Self::resolve) as a connected account of the lane's provider (the whole job runs as
    /// it: an account that cannot serve the call fails it, never another account). Generators without
    /// accounts keep this default.
    async fn resolve_for(&self, lane: &str, kind: &str, model: &str, account: &str) -> Result<ResolvedMedia, MediaFailure> {
        let _ = account;
        self.resolve(lane, kind, model).await
    }
    async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure>;
    /// Who pays for a job submitted now, read once at its submission and charged on its every send, across a wait and a
    /// restart: the pinned account, else the one the lane's provider has selected now (for Dreamina, the account and
    /// space chosen in Mixdog). Generators without accounts charge the account they are given.
    async fn payer(&self, lane: &str, account: &str) -> String {
        let _ = lane;
        account.to_owned()
    }
    /// Credits one generation of the request would cost; `None` for a lane that names no price before it runs.
    async fn price(&self, request: PriceRequest) -> Result<Option<i64>, MediaFailure> {
        let _ = request;
        Ok(None)
    }
    /// What a rework can be asked for on its source before it runs, read without charge (the languages a video
    /// translates into); `None` for anything else.
    async fn inspect(&self, request: PriceRequest) -> Result<Option<Value>, MediaFailure> {
        let _ = request;
        Ok(None)
    }
    /// The lane catalog (providers, models, controls) as the provider layer describes it.
    async fn lanes(&self) -> Value;
    /// [`lanes`](Self::lanes) bounded by an optional per-lane catalog wait budget.
    async fn lanes_with_budget(&self, budget: Option<Duration>) -> Value {
        let _ = budget;
        self.lanes().await
    }
}

/// Whom a generation is for: the pinned account, who pays for it, and the conversation it belongs to.
struct Who {
    /// As the job was asked for: empty when it was not pinned.
    account: String,
    /// Bound at submission ([`MediaGenerator::payer`]): every send and its usage row go to it.
    payer: String,
    session_id: String,
    source_type: String,
}

struct JobSubmissionHook {
    jobs: Arc<MediaJobs>,
    id: String,
    /// The [`hold::pause_key`] of its lane and who pays for it, kept here as its row may leave the table while it runs.
    pause_key: String,
    /// When its run is asked about for the last time.
    follow_until: Instant,
    /// How long ago its journaled run was submitted; zero for a job started now.
    ran_for: Duration,
    /// The job has ended as timed out and its run is asked about once.
    late: bool,
    /// Set once a run of the job gave no result in the time it had.
    timed_out: Arc<AtomicBool>,
    /// Set once asking on brings nothing of the runs a batch left open.
    settled: Arc<AtomicBool>,
}

impl dreamina::SubmissionHook for JobSubmissionHook {
    fn try_mark_submitted(&self) -> bool {
        let submitted = self.jobs.try_mark_submitted(&self.id);
        if submitted {
            // Its time runs from the charge, not from the steps before it.
            self.moved();
        }
        submitted
    }

    fn clear_submitted(&self) {
        self.jobs.clear_submitted(&self.id);
    }

    fn released(&self) -> bool {
        self.late || self.jobs.jobs.lock().unwrap().get(&self.id).is_some_and(|job| job.released)
    }

    fn follow_until(&self) -> Option<Instant> {
        Some(self.follow_until)
    }

    fn overdue_at(&self) -> Option<Instant> {
        self.jobs.jobs.lock().unwrap().get(&self.id).and_then(|job| job.overdue_at)
    }

    fn moved(&self) {
        if let Some(job) = self.jobs.jobs.lock().unwrap().get_mut(&self.id) {
            let limit = dreamina::run_limit(job.snapshot["kind"].as_str().unwrap_or_default());
            job.overdue_at = job.overdue_at.map(|at| at.max(Instant::now() + limit));
        }
    }

    fn timed_out(&self) {
        self.timed_out.store(true, Ordering::Relaxed);
    }

    fn settled(&self) {
        self.settled.store(true, Ordering::Relaxed);
    }

    fn asked_late(&self) -> bool {
        self.late
    }

    fn waits_for_sign_in(&self, reason: Option<&str>) {
        self.jobs.update(&self.id, |s| match reason {
            Some(reason) => {
                s.insert("waitingFor".into(), json!("signIn"));
                s.insert("waitReason".into(), json!(reason));
            }
            None => {
                s.shift_remove("waitingFor");
                s.shift_remove("waitReason");
            }
        });
    }

    fn refused(&self, reason: &str) {
        self.jobs.pause_lane(&self.pause_key, |lane, now| self.jobs.pauses.refused(lane, &self.id, reason, Duration::ZERO, now));
        self.jobs.release(&self.id);
    }

    fn refused_before(&self, reason: &str) {
        // A run of this session was told when it was answered.
        if !self.ran_for.is_zero() {
            self.jobs.pause_lane(&self.pause_key, |lane, now| self.jobs.pauses.refused(lane, &self.id, reason, self.ran_for, now));
        }
    }

    fn unclear(&self) {
        self.jobs.pause_lane(&self.pause_key, |lane, now| self.jobs.pauses.unclear(lane, &self.id, now));
    }

    fn taken(&self) {
        self.jobs.lane_took(&self.pause_key, &self.id);
    }

    fn lane_wait(&self) -> Option<LaneWait> {
        self.jobs.lane_wait(&self.pause_key, &self.id)
    }
}

/// Lets go of the lane a job asks for when its work ends, however that ends and whether or not its row is still there.
struct LaneTurn {
    jobs: Arc<MediaJobs>,
    id: String,
    /// A run of the job is still asked about late.
    open: bool,
}

impl Drop for LaneTurn {
    fn drop(&mut self) {
        // Without a runtime the core is stopping and no job is started.
        if let Some(key) = self.jobs.pauses.ended(&self.id, self.open)
            && tokio::runtime::Handle::try_current().is_ok()
        {
            self.jobs.serve(hold::key_lane(&key));
        }
    }
}

type CancelTarget = (Arc<Mutex<HeldRecord>>, CancellationToken);

/// Adds to `assets` what `earlier` collections of the same batch saved, each result once, and puts all of them in
/// source order. An earlier result's warning was about its own collection.
fn with_earlier(assets: &mut Vec<Value>, earlier: Vec<Value>) {
    for mut asset in earlier {
        if assets.iter().any(|saved| saved["id"] == asset["id"]) {
            continue;
        }
        if let Some(entry) = asset.as_object_mut() {
            entry.shift_remove("warning");
        }
        assets.push(asset);
    }
    assets.sort_by_key(|asset| (asset["sourceIndex"].as_u64(), asset["outputIndex"].as_u64()));
}

fn first_warning(assets: &[Value]) -> Option<String> {
    assets.iter().filter_map(|asset| asset["warning"].as_str()).find(|warning| !warning.is_empty()).map(str::to_owned)
}

fn strip_internal_options(options: &mut Value) {
    if let Some(map) = options.as_object_mut() {
        map.shift_remove(dreamina::JOB_ID_OPTION);
        map.shift_remove(dreamina::RESUME_OPTION);
        map.shift_remove(dreamina::PAYER_OPTION);
    }
}

/// The start request a held job starts again from after a restart: its pictures (none for an edit, which takes its own
/// from the asset) named by the vault ids they were validated under, and the clips the user picked by the bytes the job
/// sends, encoded only while its record is written.
fn restart_input(input: &Value, references: Option<&[Reference]>, clips: &[MediaClip]) -> RestartInput {
    let mut kept: Map<String, Value> = input
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| !matches!(key.as_str(), "references" | "mediaReferences"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if let Some(references) = references.filter(|references| !references.is_empty()) {
        kept.insert("references".into(), references.iter().map(Reference::to_json).collect());
    }
    let mut picked = Vec::new();
    if let Some(Value::Array(entries)) = input.get("mediaReferences") {
        let entries = entries
            .iter()
            .zip(clips)
            .enumerate()
            .map(|(index, (entry, clip))| {
                if clip.asset.is_some() {
                    return entry.clone();
                }
                picked.push((index, clip.bytes.clone()));
                json!({ "mime": clip.mime, "name": clip.name })
            })
            .collect();
        kept.insert("mediaReferences".into(), Value::Array(entries));
    }
    RestartInput { value: Arc::new(Value::Object(kept)), clips: picked }
}

/// What a job sends and how its result is finished: the request as it came, or an edit's run.
struct Work {
    /// What the model is asked: the request's prompt, or an edit's own instruction (the result keeps the request's).
    ask: String,
    options: Value,
    references: Vec<Reference>,
    finish: Option<edits::Finish>,
    /// What the saved result keeps of the edit that made it.
    meta: Map<String, Value>,
}

/// An edit's results as they are saved, each finished off the async workers.
async fn finished(store: &Arc<MediaStore>, media: GeneratedMedia, finish: edits::Finish) -> Result<GeneratedMedia, MediaFailure> {
    let GeneratedMedia { outputs, revised_prompt, usage, credits, warning } = media;
    let outputs = store
        .run(move |_| outputs.into_iter().map(|output| finish.apply(output)).collect::<Result<Vec<_>, _>>())
        .await
        .map_err(|_| MediaFailure::new("The edited picture could not be finished.", "MEDIA_EDIT_FAILED"))??;
    Ok(GeneratedMedia { outputs, revised_prompt, usage, credits, warning })
}

/// The snapshot is the only record of a failure and it is swept: keep the redacted reason.
fn log_failed(resolved: &ResolvedMedia, failure: &MediaFailure, message: &str) {
    mixdog_rt::node_console_error!(
        "[media] job failed lane={} model={} kind={} code={}: {}",
        resolved.lane,
        resolved.model,
        resolved.kind,
        failure.code.as_deref().unwrap_or("none"),
        message
    );
}

fn slot_time(kind: &str) -> Duration {
    if kind == "image" { IMAGE_SLOT } else { CLIP_SLOT }
}

/// Whether the job takes one of `lane`'s slots: it runs within its slot time, or is held for its provider's limit.
fn holds_slot(job: &Job, lane: &str) -> bool {
    job.launch.is_none()
        && !job.released
        && job.snapshot["lane"].as_str() == Some(lane)
        && matches!(job.snapshot["status"].as_str(), Some("running" | "queued"))
}

/// The job as it is read; one waiting for a slot also names the jobs holding its lane's slots and how many wait
/// before it, which change as jobs end.
fn in_line(jobs: &IndexMap<String, Job>, job: &Job) -> Value {
    if job.launch.is_none() {
        return job.snapshot.clone();
    }
    let lane = job.snapshot["lane"].as_str().unwrap_or_default();
    let behind: Vec<Value> = jobs.values().filter(|other| holds_slot(other, lane)).map(|other| other.snapshot["id"].clone()).collect();
    let ahead = jobs.values().take_while(|other| !std::ptr::eq(*other, job)).filter(|other| other.launch.is_some() && other.snapshot["lane"] == lane).count();
    waiting_in_line(job, &behind, ahead)
}

/// Every job as [`in_line`] reads it, in the table's order, from one pass over the table.
fn all_in_line(jobs: &IndexMap<String, Job>) -> Vec<Value> {
    let mut holders: std::collections::HashMap<&str, Vec<Value>> = std::collections::HashMap::new();
    let mut queued: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut ahead = Vec::with_capacity(jobs.len());
    for job in jobs.values() {
        let lane = job.snapshot["lane"].as_str().unwrap_or_default();
        if holds_slot(job, lane) {
            holders.entry(lane).or_default().push(job.snapshot["id"].clone());
        }
        ahead.push(job.launch.is_some().then(|| {
            let waiting = queued.entry(lane).or_default();
            *waiting += 1;
            *waiting - 1
        }));
    }
    jobs.values()
        .zip(ahead)
        .map(|(job, ahead)| match ahead {
            Some(ahead) => {
                let behind = holders.get(job.snapshot["lane"].as_str().unwrap_or_default()).map_or(&[][..], Vec::as_slice);
                waiting_in_line(job, behind, ahead)
            }
            None => job.snapshot.clone(),
        })
        .collect()
}

fn waiting_in_line(job: &Job, behind: &[Value], ahead: usize) -> Value {
    let mut snapshot = job.snapshot.clone();
    if snapshot.get("waitingFor").is_none() {
        snapshot["waitingFor"] = json!("laneSlot");
    }
    snapshot["waitingBehind"] = json!(behind);
    snapshot["queuedAhead"] = json!(ahead);
    snapshot
}

const WAITING_KEYS: [&str; 3] = ["waitingFor", "waitUntil", "waitReason"];

/// Says on the snapshot `s` that the job waits for its provider's limit `until` a time (epoch ms), or for the answer to
/// a request in flight, and why.
fn say_waiting(s: &mut Map<String, Value>, until: Option<i64>, reason: Option<&str>) {
    s.insert("waitingFor".into(), json!(if until.is_some() { "providerLimit" } else { "providerInFlight" }));
    let at = until.and_then(chrono::DateTime::from_timestamp_millis).map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    s.insert("waitUntil".into(), json!(at));
    if let Some(reason) = reason {
        s.insert("waitReason".into(), json!(mixdog_js::slice_utf16(&dreamina::redact_cli_text(reason), dreamina::MAX_ERROR_CHARS)));
    }
}

fn unsay_waiting(s: &mut Map<String, Value>) {
    for key in WAITING_KEYS {
        s.shift_remove(key);
    }
}

/// Whether a job already at work waits in it for its lane's pause to end.
fn waits_out_pause(job: &Job) -> bool {
    job.launch.is_none() && job.overdue_at.is_some() && job.snapshot["status"] == "queued"
}

/// Whether the job is on its way to submit a run that the pause of `key` holds back.
fn to_submit(job: &Job, key: &str) -> bool {
    job.launch.is_none()
        && job.pause_key == key
        && (job.snapshot["status"] == "queued" || (job.snapshot["status"] == "running" && job.snapshot["submitted"] != true))
}

/// A job's whole generation, held while the job waits for a slot.
type Launch = Pin<Box<dyn Future<Output = ()> + Send>>;

struct Job {
    snapshot: Value,
    cancel: CancellationToken,
    /// Set exactly while the job is queued.
    launch: Option<Launch>,
    /// Past its slot time, refused, or a charged run collected after a restart: it goes on without one of its lane's slots.
    released: bool,
    /// When it ends as timed out; none where it runs on no Dreamina run.
    overdue_at: Option<Instant>,
    /// It has ended with a charged run still open, which is asked about late.
    collecting: bool,
    /// The held record a cancel is closing: a restored job that starts meanwhile takes it as its own.
    closing: Option<Arc<Mutex<HeldRecord>>>,
    /// The [`hold::pause_key`] of its lane and who pays for it.
    pause_key: String,
}

impl Job {
    fn new(snapshot: Value, cancel: CancellationToken, launch: Option<Launch>) -> Self {
        let pause_key = hold::pause_key(snapshot["lane"].as_str().unwrap_or_default(), "");
        Self { snapshot, cancel, launch, released: false, overdue_at: None, collecting: false, closing: None, pause_key }
    }
}

/// What starts a job held for its provider's limit again after a restart, kept until it is sent for the last time.
struct Restartable {
    input: RestartInput,
    allow_record: bool,
    /// The last time the job may be sent, from its first send; a restored job keeps its own.
    send_by: Option<Instant>,
    /// The refusal a restored job was held for.
    refusal: Option<MediaFailure>,
    /// Its held record, written and removed under this lock so that a cancel never misses one being written.
    record: Arc<Mutex<HeldRecord>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HeldRecord {
    Absent,
    Written,
    /// Canceled: nothing is written for the job again.
    Closed,
}

/// Closes a job's held record so nothing is written or sent for it again, then cancels the job; a cancel answers only
/// after this, so a restart right after it finds no record. Err: the record stays and the job runs on.
fn close_record(media_dir: &Path, id: &str, state: &Mutex<HeldRecord>, cancel: &CancellationToken) -> std::io::Result<()> {
    let mut state = state.lock().unwrap();
    hold::remove_held(media_dir, id)?;
    *state = HeldRecord::Closed;
    // Under the record's lock: a send that finds the record closed finds the job canceled.
    cancel.cancel();
    Ok(())
}

/// A held job started again under its own id after a restart.
struct Restored {
    id: String,
    started_at: i64,
    send_by: Option<Instant>,
    refusal: Option<MediaFailure>,
    /// Who pays, as bound when the job was submitted; none in a record written before it was kept.
    payer: Option<String>,
}

/// What the `mediaJobs` section follows: a job's snapshot changed, or the job left the table (its
/// terminal TTL passed and a start or a list swept it, as in Node), after which `getMediaJob`
/// answers null for it.
#[derive(Debug, Clone, PartialEq)]
pub enum JobEvent {
    Changed(Value),
    Swept(String),
}

pub struct MediaJobs {
    store: Arc<MediaStore>,
    generator: Arc<dyn MediaGenerator>,
    /// In the order the jobs were started, which is the order a lane's queue is served in.
    jobs: Mutex<IndexMap<String, Job>>,
    updates: broadcast::Sender<JobEvent>,
    /// What every lane runs at once when the caller gave a number, instead of each lane's own; always per lane: each
    /// provider limits its own requests, so one lane's line never holds up another.
    max_active: Option<usize>,
    /// When set, each saved asset's tile rendition is built in the background.
    renditions: Option<StillRenditions>,
    /// One ledger row per generation; none: nothing is recorded.
    ledger: Option<Arc<dyn MediaUsageLedger>>,
    /// Per lane and account: the provider limit its jobs wait behind.
    gates: Gates,
    /// Per lane and account: what sends nothing for a while after a refusal.
    pauses: LanePauses,
    /// Per job of a lane that can hold it: what starts it again.
    restartable: Mutex<std::collections::HashMap<String, Restartable>>,
}

impl MediaJobs {
    pub fn new(store: Arc<MediaStore>, generator: Arc<dyn MediaGenerator>, max_active: Option<usize>) -> Arc<Self> {
        Self::build(store, generator, max_active, None, None)
    }

    /// [`new`](Self::new) that also warms the tile rendition of every asset it saves.
    pub fn with_renditions(store: Arc<MediaStore>, generator: Arc<dyn MediaGenerator>, max_active: Option<usize>, renditions: StillRenditions) -> Arc<Self> {
        Self::build(store, generator, max_active, Some(renditions), None)
    }

    /// [with_renditions](Self::with_renditions) that also bills every generation to ledger.
    pub fn with_ledger(
        store: Arc<MediaStore>,
        generator: Arc<dyn MediaGenerator>,
        max_active: Option<usize>,
        renditions: Option<StillRenditions>,
        ledger: Arc<dyn MediaUsageLedger>,
    ) -> Arc<Self> {
        Self::build(store, generator, max_active, renditions, Some(ledger))
    }

    fn build(
        store: Arc<MediaStore>,
        generator: Arc<dyn MediaGenerator>,
        max_active: Option<usize>,
        renditions: Option<StillRenditions>,
        ledger: Option<Arc<dyn MediaUsageLedger>>,
    ) -> Arc<Self> {
        let dir = media_dir_of(&store);
        let now = (store.marks().now)();
        let persisted = read_persisted_jobs(&dir);
        let journal = if persisted.is_empty() { Ok(std::collections::HashMap::new()) } else { dreamina::read_journal(&dir) };
        let mut initial_jobs = IndexMap::new();
        let mut to_resume = Vec::new();
        let mut overdue = Vec::new();
        let mut stale_jobs = Vec::new();
        let mut saved_submissions = Vec::new();
        for record in persisted {
            let expected =
                record.expected_count.or_else(|| record.options.get("count").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok())).unwrap_or(1).max(1);
            let run = match &journal {
                Ok(runs) => runs.get(&record.id).cloned().map(|run| run.map_err(|unreadable| unreadable.why)),
                Err(error) => Some(Err(format!("Mixdog's record of charged Dreamina runs could not be read ({error})"))),
            };
            // A batch saved in part counts as saved only once none of its runs is open; a run that cannot be read
            // may be one still open.
            let open = match &run {
                Some(Ok(sub)) => sub.kind == "batch" && dreamina::unresolved(sub),
                Some(Err(_)) => true,
                None => false,
            };
            let already_saved = !open && store.assets_of_job(&record.id).is_ok_and(|assets| assets.len() >= expected);
            if already_saved {
                stale_jobs.push(record.id.clone());
                saved_submissions.push(record.id);
                continue;
            }
            let Some(run) = run else {
                // Crashed before submission reached Dreamina: nothing was charged.
                stale_jobs.push(record.id);
                continue;
            };
            let cancel = CancellationToken::new();
            let mut snapshot = record.snapshot("running");
            match run {
                // Collected at once, never in line and without a lane slot: a charged run is only followed, a cancel cannot
                // take it back, and its queries take their turn among those of all runs followed.
                Ok(submission) => {
                    let ran_for = Duration::from_millis(u64::try_from(now - record.started_at).unwrap_or(0));
                    // One handed over has its answer: only its pictures are left to fetch. One answered with an error
                    // is asked about first: it may be a refusal, not a run without a result.
                    let late = submission.handover.is_none() && submission.said.is_none() && ran_for >= dreamina::run_limit(&record.kind);
                    if late {
                        let failure = dreamina::post_submit_failure(&submission, dreamina::timed_out());
                        snapshot["status"] = json!("failed");
                        snapshot["error"] = json!(failure.message);
                        snapshot["errorCode"] = json!(failure.code);
                        snapshot["endedAt"] = json!(now);
                    }
                    let mut job = Job::new(snapshot, cancel.clone(), None);
                    job.released = true;
                    job.collecting = late;
                    initial_jobs.insert(record.id.clone(), job);
                    if late {
                        overdue.push((record.id, cancel));
                    } else {
                        to_resume.push((record, submission, cancel));
                    }
                }
                // Neither resumed nor taken for a run never charged: the job and its record stay for the next start.
                Err(why) => {
                    let message = format!("Mixdog cannot collect this charged Dreamina run: {why}. It is kept and tried again at the next start.");
                    snapshot["status"] = json!("failed");
                    snapshot["error"] = json!(mixdog_js::slice_utf16(&message, dreamina::MAX_ERROR_CHARS));
                    snapshot["errorCode"] = json!("MEDIA_STORAGE_ERROR");
                    snapshot["endedAt"] = json!(now);
                    initial_jobs.insert(record.id.clone(), Job::new(snapshot, cancel, None));
                }
            }
        }
        // A held job was never sent since its record was written: it starts again, once.
        let held_jobs = hold::read_held(&dir);
        for held in &held_jobs {
            let mut snapshot = held.snapshot.clone();
            snapshot["recovered"] = json!(true);
            initial_jobs.insert(held.id.clone(), Job::new(snapshot, CancellationToken::new(), None));
        }
        let pauses = LanePauses::read(&dir, now);
        let this = Arc::new(Self {
            store,
            generator,
            jobs: Mutex::new(initial_jobs),
            updates: broadcast::channel(256).0,
            max_active: max_active.filter(|n| *n > 0),
            renditions,
            ledger,
            gates: Gates::default(),
            pauses,
            restartable: Mutex::default(),
        });
        for held in &held_jobs {
            if let Some(until) = held.until {
                let refusal = held.refusal.as_ref().map(hold::HeldRefusal::failure);
                this.gates.hold_until(&hold::gate_key(&held.lane, &held.account), hold::instant_of(until, now), refusal);
            }
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            for held in held_jobs {
                let jobs = this.clone();
                handle.spawn(async move { jobs.restore_held(held).await });
            }
            if !stale_jobs.is_empty() || !saved_submissions.is_empty() {
                let store = this.store.clone();
                handle.spawn(async move {
                    let _ = store
                        .run(move |store| {
                            let dir = media_dir_of(store);
                            if !stale_jobs.is_empty() {
                                let _ = mutate_persisted_jobs(&dir, |map| remove_each(map, &stale_jobs));
                                for id in &stale_jobs {
                                    remove_pending_mask_file(&dir, id);
                                }
                            }
                            if !saved_submissions.is_empty() {
                                let _ = dreamina::mutate_submissions(&dir, |map| remove_each(map, &saved_submissions));
                            }
                        })
                        .await;
                });
            }
            for (record, submission, cancel) in to_resume {
                let jobs = this.clone();
                handle.spawn(async move {
                    let id = record.id.clone();
                    if jobs.clone().resume(record, submission, cancel.clone(), false).await {
                        jobs.collect_late(id, cancel, dreamina::FOLLOW_PAUSE_MOST).await;
                    }
                });
            }
            for (id, cancel) in overdue {
                handle.spawn(this.clone().collect_late(id, cancel, Duration::ZERO));
            }
            for (key, until) in this.pauses.ends() {
                this.serve_at(hold::key_lane(&key).to_owned(), until);
            }
        }
        this
    }

    /// Every snapshot change and every job that left the table, for the `mediaJobs` section.
    pub fn subscribe(&self) -> broadcast::Receiver<JobEvent> {
        self.updates.subscribe()
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut Map<String, Value>)) {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(job) = jobs.get_mut(id) else { return };
        change(job.snapshot.as_object_mut().expect("snapshot is an object"));
        let _ = self.updates.send(JobEvent::Changed(job.snapshot.clone()));
    }

    /// Drops the finished jobs past their TTL in one pass and tells the section; the table is the caller's guard.
    fn sweep(&self, jobs: &mut IndexMap<String, Job>) {
        let now = (self.store.marks().now)();
        let mut gone = Vec::new();
        jobs.retain(|id, job| {
            let expired = job.snapshot["endedAt"].as_i64().is_some_and(|ended| now - ended > TERMINAL_TTL_MS);
            if expired {
                gone.push(id.clone());
            }
            !expired
        });
        for id in gone {
            let _ = self.updates.send(JobEvent::Swept(id));
        }
    }

    /// What one generation of a start request would cost, its references checked as a start checks them:
    /// `{ credits }`, null when the lane names no price before it runs; a Dreamina translation also answers
    /// `translation: { languages, maxLanguages, maxSourceSeconds? }` for its video.
    ///
    /// Bounded in two sequential phases: `PRICE_RESOLVE_TIMEOUT` (25s, cold catalog) followed by
    /// `dreamina::PRICE_BUDGET` (25s, provider quote), for a 50s core maximum.
    pub async fn price(&self, input: &Value) -> Result<Value, MediaFailure> {
        let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
        let resolved = match mixdog_rt::time::timeout(PRICE_RESOLVE_TIMEOUT, self.generator.resolve(text("lane"), text("kind"), text("model"))).await {
            Ok(resolved) => resolved?,
            Err(_) => return Err(MediaFailure::new("The provider took too long to check the price.", dreamina::MEDIA_PRICE_TIMEOUT)),
        };
        let mut references = references_of(input.get("references"), resolved.max_references)?;
        validate_references(&mut references).await?;
        let mut options = input.get("options").filter(|o| o.is_object()).cloned().unwrap_or_else(|| json!({}));
        strip_internal_options(&mut options);
        let clips = clips_of(&self.store, input.get("mediaReferences")).await?;
        check_clips(&clips, &resolved, &options)?;
        let prompt = mixdog_js::js_trim(text("prompt")).to_owned();
        if resolved.lane == dreamina::DREAMINA_LANE && resolved.model == dreamina::EDIT_TRANSLATE {
            // A translation names no price before it runs; what it can be asked for is read from its source.
            let translation = self.generator.inspect(PriceRequest { resolved, prompt, options, references, clips }).await?;
            return Ok(json!({ "credits": null, "translation": translation }));
        }
        let credits =
            match mixdog_rt::time::timeout(dreamina::PRICE_BUDGET, self.generator.price(PriceRequest { resolved, prompt, options, references, clips })).await {
                Ok(Ok(credits)) => credits,
                Ok(Err(failure)) if failure.code.as_deref() == Some(dreamina::MEDIA_PRICE_DEFERRED) => None,
                Ok(Err(failure)) => return Err(failure),
                Err(_) => return Err(MediaFailure::new("The provider took too long to check the price.", dreamina::MEDIA_PRICE_TIMEOUT)),
            };
        Ok(json!({ "credits": credits }))
    }

    /// Validates and starts one Studio generation; returns the initial snapshot at once.
    pub async fn start(self: &Arc<Self>, input: &Value) -> Result<Value, MediaFailure> {
        self.start_inner(input, true, None).await
    }

    /// Validates and starts one generation for the agent `media` tool; attended generations update
    /// the per-kind last-used model (`defaults.json`), while unattended runs pass `recordLastUsed: false`.
    pub async fn start_for_tool(self: &Arc<Self>, input: &Value) -> Result<Value, MediaFailure> {
        let allow_record = input.get("recordLastUsed").and_then(Value::as_bool).unwrap_or(true);
        self.start_inner(input, allow_record, None).await
    }

    async fn start_inner(self: &Arc<Self>, input: &Value, allow_record: bool, restored: Option<Restored>) -> Result<Value, MediaFailure> {
        let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
        let prompt = mixdog_js::js_trim(text("prompt")).to_owned();
        if prompt.is_empty() {
            return Err(MediaFailure::new("prompt is required", "MEDIA_PROMPT_REQUIRED"));
        }
        if mixdog_js::utf16_len(&prompt) > MAX_PROMPT_CHARS {
            return Err(MediaFailure::new(format!("prompt is too long (maximum {MAX_PROMPT_CHARS} characters)"), "MEDIA_PROMPT_TOO_LONG"));
        }
        // A restored job was already sent, or paid for: its result is still taken in.
        if restored.is_none()
            && let Some(free) = self
                .store
                .run(|store| mixdog_fsio::space::critically_low(&mixdog_fsio::Unlaned, &media_dir_of(store)))
                .await
                .map_err(|e| MediaFailure::new(e.to_string(), "MEDIA_STORAGE_ERROR"))?
        {
            return Err(MediaFailure { free_bytes: Some(Box::new(free)), ..MediaFailure::new(mixdog_fsio::space::critical_text(free), "MEDIA_DISK_CRITICAL") });
        }
        let account = mixdog_js::js_trim(text("account")).to_owned();
        let (session_id, source_type) = (text("sessionId").to_owned(), text("sourceType").to_owned());
        let edit = EditRequest::from_json(input.get("edit"))?;
        let kind = if edit.is_some() { "image" } else { text("kind") };
        // Bound first, before the catalog is read, and used by every step after: a selection changed meanwhile is not
        // the payer. A restored job runs as the payer it was submitted for, whatever is selected now.
        let payer = match restored.as_ref().and_then(|restored| restored.payer.clone()) {
            Some(payer) => payer,
            // Written before the payer was kept: an unpinned job of an account pool cannot know whom it was for.
            None if restored.is_some() && account.is_empty() && !accounts::media_lane_account_provider(text("lane")).is_empty() => {
                return Err(MediaFailure::new(
                    "This job waited for its provider's limit when Mixdog closed, and the account it was started with was not recorded, so it was not sent to another one. Start it again.",
                    "MEDIA_LANE_UNAUTHENTICATED",
                ));
            }
            None => self.generator.payer(text("lane"), &account).await,
        };
        let resolved = self.generator.resolve_for(text("lane"), kind, text("model"), &payer).await?;
        let (resolved, work) = match &edit {
            Some(edit) => self.edit_work(edit, resolved, &prompt, &payer).await?,
            None => {
                let mut references = references_of(input.get("references"), resolved.max_references)?;
                validate_references(&mut references).await?;
                let mut options = input.get("options").filter(|o| o.is_object()).cloned().unwrap_or_else(|| json!({}));
                strip_internal_options(&mut options);
                (resolved, Work { ask: prompt.clone(), options, references, finish: None, meta: Map::new() })
            }
        };
        let clips = clips_of(&self.store, input.get("mediaReferences")).await?;
        check_clips(&clips, &resolved, &work.options)?;
        // An edit's options come from the model's own controls, checked by `edits::offers`.
        if edit.is_none() {
            check_choices(&resolved, &work.options)?;
        }
        let board_id = mixdog_js::slice_utf16(text("boardId"), 64);
        // A restored job keeps its id, its start, and the cancel its placeholder may already have had.
        let (id, cancel, started_at) = match &restored {
            Some(restored) => {
                let cancel = self.jobs.lock().unwrap().get(&restored.id).map(|job| job.cancel.clone()).unwrap_or_default();
                (restored.id.clone(), cancel, restored.started_at)
            }
            None => ((self.store.marks().id)(), CancellationToken::new(), (self.store.marks().now)()),
        };
        let mut snapshot = json!({
            "id": id, "status": "running", "kind": resolved.kind, "lane": resolved.lane, "model": resolved.model,
            "prompt": prompt, "options": work.options, "boardId": board_id, "progress": 0,
            "assetId": null, "error": null, "errorCode": null, "startedAt": started_at, "endedAt": null,
        });
        if restored.is_some() {
            snapshot["recovered"] = json!(true);
        }
        if resolved.lane != dreamina::DREAMINA_LANE {
            let (send_by, refusal) = restored.as_ref().map_or((None, None), |restored| (restored.send_by, restored.refusal.clone()));
            let input = restart_input(input, edit.is_none().then_some(work.references.as_slice()), &clips);
            // Under the table's lock, which a cancel takes while it reserves a restored job's record.
            let jobs = self.jobs.lock().unwrap();
            let closing = restored.as_ref().and_then(|restored| jobs.get(&restored.id)).and_then(|job| job.closing.clone());
            let mut restartable = self.restartable.lock().unwrap();
            let record = closing.unwrap_or_else(|| {
                Arc::new(Mutex::new(match &restored {
                    _ if cancel.is_cancelled() => HeldRecord::Closed,
                    Some(_) => HeldRecord::Written,
                    None => HeldRecord::Absent,
                }))
            });
            restartable.insert(id.clone(), Restartable { input, allow_record, send_by, refusal, record });
        }
        let edit_name = edit.as_ref().map(|e| e.id.name().to_owned());
        let area_mask = edit.as_ref().filter(|e| e.id == edits::EditId::Area).map(|e| e.mask.clone());
        if let Some(name) = &edit_name {
            snapshot["edit"] = json!(name);
        }
        let lane = resolved.lane.clone();
        let pause_key = hold::pause_key(&lane, &payer);
        let launch: Launch = {
            let (this, id, cancel) = (self.clone(), id.clone(), cancel.clone());
            let who = Who { account, payer, session_id, source_type };
            // Studio edits, Dreamina reworks, and unattended runs never update last-used.
            let record_last_used = allow_record && edit.is_none() && !(resolved.lane == dreamina::DREAMINA_LANE && dreamina::is_edit(&resolved.model));
            Box::pin(async move {
                this.run(id, resolved, prompt, (work, clips), board_id, who, edit_name, area_mask, record_last_used, cancel).await;
            })
        };
        let ready = {
            // Counting the lane's running jobs, inserting, and broadcasting are one critical section so
            // updates always publish in table-mutation order (a stale `queued` never follows `running`).
            let mut jobs = self.jobs.lock().unwrap();
            self.sweep(&mut jobs);
            // A job held for its provider's limit keeps its slot. One that waits for the lane is served before a later one
            // of its account.
            let waiting = jobs.iter().any(|(other, job)| *other != id && job.launch.is_some() && job.pause_key == pause_key);
            let (free, sends) = self.room(&jobs, &pause_key, &id);
            let queued = waiting || free.min(sends) == 0;
            if queued {
                snapshot["status"] = json!("queued");
                snapshot["startedAt"] = Value::Null;
                if let Some((until, reason)) = self.lane_reason(&pause_key) {
                    say_waiting(snapshot.as_object_mut().expect("snapshot is an object"), until, Some(&reason));
                }
            }
            let (ready, waiting) = if queued { (None, Some(launch)) } else { (Some(launch), None) };
            jobs.insert(id.clone(), Job { pause_key, ..Job::new(snapshot.clone(), cancel, waiting) });
            let _ = self.updates.send(JobEvent::Changed(snapshot));
            (ready, in_line(&jobs, &jobs[&id]))
        };
        let (ready, snapshot) = ready;
        // Hand a job with a slot to its worker before any further await, so dropping the start cannot strand it;
        // a queued one is handed over by the job that frees its slot.
        if let Some(launch) = ready {
            tokio::spawn(launch);
        }
        Ok(snapshot)
    }

    /// Settles a job and gives its lane's freed slot to the job queued there first.
    fn finish(&self, id: &str, change: impl FnOnce(&mut Map<String, Value>)) {
        self.finish_job(id, |job| change(job.snapshot.as_object_mut().expect("snapshot is an object")));
    }

    /// [`finish`](Self::finish) deciding from the whole job, under the same lock as the snapshot it writes.
    fn finish_job(&self, id: &str, change: impl FnOnce(&mut Job)) {
        let ready = {
            let mut jobs = self.jobs.lock().unwrap();
            let Some(job) = jobs.get_mut(id) else { return };
            unsay_waiting(job.snapshot.as_object_mut().expect("snapshot is an object"));
            change(job);
            let settled = job.snapshot.clone();
            let _ = self.updates.send(JobEvent::Changed(settled.clone()));
            self.admit(&mut jobs, &settled["lane"])
        };
        for launch in ready {
            tokio::spawn(launch);
        }
    }

    /// The job goes on without its lane's slot, which the next job in line takes.
    fn release(&self, id: &str) {
        let ready = {
            let mut jobs = self.jobs.lock().unwrap();
            let Some(job) = jobs.get_mut(id).filter(|job| !job.released) else { return };
            job.released = true;
            let lane = job.snapshot["lane"].clone();
            self.admit(&mut jobs, &lane)
        };
        for launch in ready {
            tokio::spawn(launch);
        }
    }

    /// The generations `lane` runs at once; a start beyond them waits in line for a slot of that lane.
    fn at_once(&self, lane: &str) -> usize {
        self.max_active.or_else(|| super::lanes::lane_at_once(lane)).unwrap_or(DEFAULT_MAX_ACTIVE_JOBS)
    }

    /// The slots of the lane of `key`, a [`hold::pause_key`], that a job of it besides `id` finds free now, and how many jobs
    /// may take one: after a refusal none while the pause lasts, then one to ask with, unless a job already on its way
    /// asks. A job that waits out the pause of another account keeps its slot from that account's jobs only.
    fn room(&self, jobs: &IndexMap<String, Job>, key: &str, id: &str) -> (usize, usize) {
        let lane = hold::key_lane(key);
        let others = || jobs.iter().filter(|(other, _)| *other != id).map(|(_, job)| job);
        let taken = others().filter(|job| holds_slot(job, lane) && (job.pause_key == key || !waits_out_pause(job))).count();
        let sends = match self.pauses.admits(key) {
            Admits::All => usize::MAX,
            Admits::One if !others().any(|job| to_submit(job, key)) => 1,
            Admits::One | Admits::None => 0,
        };
        (self.at_once(lane).saturating_sub(taken), sends)
    }

    /// The jobs in line for `lane` that a free slot now takes, in the order they were started, each marked running; the
    /// others say what they wait for.
    fn admit(&self, jobs: &mut IndexMap<String, Job>, lane: &Value) -> Vec<Launch> {
        let lane = lane.as_str().unwrap_or_default();
        let mut lines = std::collections::HashMap::new();
        for job in jobs.values().filter(|job| job.launch.is_some() && job.snapshot["lane"] == lane) {
            if !lines.contains_key(&job.pause_key) {
                lines.insert(job.pause_key.clone(), (self.room(jobs, &job.pause_key, ""), self.lane_reason(&job.pause_key)));
            }
        }
        let mut ready = Vec::new();
        for job in jobs.values_mut().filter(|job| job.launch.is_some() && job.snapshot["lane"] == lane) {
            let Some(((free, sends), why)) = lines.get_mut(&job.pause_key) else { continue };
            let s = job.snapshot.as_object_mut().expect("snapshot is an object");
            if ready.len() < *free && *sends > 0 {
                unsay_waiting(s);
                s.insert("status".into(), json!("running"));
                s.insert("startedAt".into(), json!((self.store.marks().now)()));
                ready.extend(job.launch.take());
                *sends -= 1;
            } else {
                let said = WAITING_KEYS.map(|key| s.get(key).cloned());
                match why {
                    Some((until, reason)) => say_waiting(s, *until, Some(reason)),
                    None => unsay_waiting(s),
                }
                if said == WAITING_KEYS.map(|key| s.get(key).cloned()) {
                    continue;
                }
            }
            let _ = self.updates.send(JobEvent::Changed(job.snapshot.clone()));
        }
        ready
    }

    /// [`admit`](Self::admit) for a lane whose pause changed, handing what it admits to its worker.
    fn serve(&self, lane: &str) {
        let ready = self.admit(&mut self.jobs.lock().unwrap(), &json!(lane));
        for launch in ready {
            tokio::spawn(launch);
        }
    }

    /// Until when (epoch ms) and why the jobs the pause of `key` holds back wait.
    fn lane_reason(&self, key: &str) -> Option<(Option<i64>, String)> {
        let (until, said) = self.pauses.why(key)?;
        let next =
            if until.is_some() { "After the wait it sends one job to see whether that has cleared" } else { "One job now asks whether that has cleared" };
        let reason = format!(
            "Dreamina refused a generation: {}. Mixdog sends no more meanwhile. {next}; the others follow once Dreamina takes it.",
            said.trim_end_matches('.')
        );
        Some((until, reason))
    }

    /// A submission of a job of `key`, a [`hold::pause_key`], was not taken: what `pause` makes of that now (epoch ms), its
    /// queue is told and served once the wait ends.
    fn pause_lane(self: &Arc<Self>, key: &str, pause: impl FnOnce(&str, i64) -> Option<Instant>) {
        let Some(until) = pause(key, (self.store.marks().now)()) else { return };
        let lane = hold::key_lane(key);
        self.serve(lane);
        self.keep_pauses();
        self.serve_at(lane.to_owned(), until);
    }

    /// Serves `lane` once its pause is over.
    fn serve_at(self: &Arc<Self>, lane: String, until: Instant) {
        let this = self.clone();
        tokio::spawn(async move {
            mixdog_rt::time::sleep_until(until).await;
            this.serve(&lane);
        });
    }

    /// Dreamina took the submission of job `id` of `key`: a lane that waited for that goes on as usual.
    fn lane_took(self: &Arc<Self>, key: &str, id: &str) {
        if self.pauses.taken(key, id) {
            self.serve(hold::key_lane(key));
            self.keep_pauses();
        }
    }

    /// Writes the lanes' pauses as they are once it runs, so the last of several writes holds the latest.
    fn keep_pauses(self: &Arc<Self>) {
        let this = self.clone();
        tokio::spawn(async move {
            let jobs = this.clone();
            let written = this.store.run(move |store| jobs.pauses.write(&media_dir_of(store))).await;
            if let Err(error) = written.map_err(|e| e.to_string()).and_then(|w| w.map_err(|e| e.to_string())) {
                mixdog_rt::node_console_error!("[media] a lane's pause is not kept across a restart: {error}");
            }
        });
    }

    /// What job `id` of `key` waits for before it may submit, which its snapshot says; `None` once it may.
    fn lane_wait(&self, key: &str, id: &str) -> Option<LaneWait> {
        let mut jobs = self.jobs.lock().unwrap();
        let wait = self.pauses.claim(key, id);
        let Some(job) = jobs.get_mut(id) else { return wait };
        let s = job.snapshot.as_object_mut().expect("snapshot is an object");
        match self.lane_reason(key).filter(|_| wait.is_some()) {
            Some((until, reason)) => {
                s.insert("status".into(), json!("queued"));
                say_waiting(s, until, Some(&reason));
            }
            None if s["status"] == "queued" => {
                s.insert("status".into(), json!("running"));
                unsay_waiting(s);
                // The time a run of it has starts now, not before the wait.
                let limit = dreamina::run_limit(s["kind"].as_str().unwrap_or_default());
                job.overdue_at = job.overdue_at.map(|at| at.max(Instant::now() + limit));
            }
            None => return wait,
        }
        let _ = self.updates.send(JobEvent::Changed(job.snapshot.clone()));
        wait
    }

    fn waits_for_lane(&self, id: &str) -> bool {
        self.jobs.lock().unwrap().get(id).is_some_and(waits_out_pause)
    }

    /// What an edit sends and how its result is finished: a Dreamina rework of the picture, or a
    /// generation from it with the edit's own instruction.
    async fn edit_work(&self, edit: &EditRequest, resolved: ResolvedMedia, prompt: &str, account: &str) -> Result<(ResolvedMedia, Work), MediaFailure> {
        if !edits::offers(&edits::offered(&resolved.lane, &resolved.controls), edit) {
            return Err(MediaFailure::new(format!("{} does not make that edit.", resolved.model), "MEDIA_OPTION_UNSUPPORTED"));
        }
        let asset_id = edit.asset_id.clone();
        let source = self
            .store
            .run(move |store| store.read_original(&asset_id, MAX_GENERATED_MEDIA_BYTES as u64))
            .await
            .and_then(|read| read)
            .map_err(|e| MediaFailure::new(e.to_string(), e.code()))?;
        let Some((_, bytes)) = source.filter(|(entry, _)| entry["kind"] == "image") else {
            return Err(MediaFailure::new("The picture to edit is no longer in Studio.", "MEDIA_ASSET_NOT_FOUND"));
        };
        let mut meta = Map::new();
        meta.insert("edit".into(), edit.meta());
        let encode = |picture: &[u8]| Reference::base64(base64::engine::general_purpose::STANDARD.encode(picture));
        if let Some((model, options)) = edits::dreamina_rework(&resolved.lane, edit) {
            let resolved = self.generator.resolve_for(&resolved.lane, "image", model, account).await?;
            let mut references = vec![encode(&bytes)];
            validate_references(&mut references).await?;
            return Ok((resolved, Work { ask: prompt.to_owned(), options, references, finish: None, meta }));
        }
        let (asked, controls, max_pictures) = (edit.clone(), resolved.controls.clone(), resolved.max_references);
        let prepared = self
            .store
            .run(move |_| edits::prepare(&asked, &controls, max_pictures, &bytes))
            .await
            .map_err(|_| MediaFailure::new("The picture could not be prepared for the edit.", "MEDIA_EDIT_FAILED"))??;
        let mut references: Vec<Reference> = prepared.pictures.iter().map(|picture| encode(picture)).collect();
        validate_references(&mut references).await?;
        Ok((resolved, Work { ask: prepared.prompt, options: prepared.options, references, finish: Some(prepared.finish), meta }))
    }

    fn try_mark_submitted(&self, id: &str) -> bool {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(job) = jobs.get_mut(id) else {
            return false;
        };
        if job.cancel.is_cancelled() {
            return false;
        }
        job.snapshot.as_object_mut().expect("snapshot is an object").insert("submitted".into(), json!(true));
        let _ = self.updates.send(JobEvent::Changed(job.snapshot.clone()));
        true
    }

    fn clear_submitted(&self, id: &str) {
        self.update(id, |s| {
            s.shift_remove("submitted");
        });
    }

    fn fail_before_run(&self, id: &str, resolved: &ResolvedMedia, failure: MediaFailure) {
        self.finish(id, |s| self.failed(s, resolved, &failure));
    }

    /// Settles the snapshot `s` as failed before its run with `failure`, and logs why.
    fn failed(&self, s: &mut Map<String, Value>, resolved: &ResolvedMedia, failure: &MediaFailure) {
        s.insert("endedAt".into(), json!((self.store.marks().now)()));
        s.insert("status".into(), json!("failed"));
        let redacted = dreamina::redact_cli_text(&failure.message);
        let message = mixdog_js::slice_utf16(&redacted, dreamina::MAX_ERROR_CHARS);
        s.insert("error".into(), json!(message));
        s.insert("errorCode".into(), json!(failure.code));
        log_failed(resolved, failure, &message);
    }

    /// Settles the snapshot `s` as canceled.
    fn canceled(&self, s: &mut Map<String, Value>) {
        unsay_waiting(s);
        s.insert("status".into(), json!("canceled"));
        s.insert("error".into(), json!("canceled"));
        s.insert("errorCode".into(), json!("MEDIA_CANCELED"));
        s.insert("endedAt".into(), json!((self.store.marks().now)()));
    }

    /// What earlier collections of the job already saved, by the output index each result takes; a `single` result
    /// takes the first one saved.
    async fn saved_outputs(&self, id: &str, single: bool) -> Result<std::collections::HashMap<usize, Value>, MediaFailure> {
        let job_id = id.to_owned();
        let saved =
            self.store.run(move |store| store.assets_of_job(&job_id)).await.and_then(|res| res).map_err(|e| MediaFailure::new(e.to_string(), e.code()))?;
        if single {
            return Ok(saved.into_iter().next().map(|first| (0, first)).into_iter().collect());
        }
        Ok(saved
            .into_iter()
            .filter_map(|asset| Some((asset.get("outputIndex").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok())?, asset)))
            .collect())
    }

    /// Saves one result as a studio asset and warms its tile rendition.
    async fn save_output(
        &self,
        resolved: &ResolvedMedia,
        prompt: &str,
        options: &Value,
        mime: String,
        bytes: Vec<u8>,
        meta: Map<String, Value>,
    ) -> Result<Value, MediaFailure> {
        let (resolved, prompt, options) = (resolved.clone(), prompt.to_owned(), options.clone());
        let asset = self
            .store
            .run(move |store| store.save_asset(&resolved.kind, &resolved.lane, &resolved.model, &prompt, options, &mime, &bytes, meta))
            .await
            .and_then(|saved| saved)
            .map_err(|e| MediaFailure::new(e.to_string(), e.code()))?;
        // A sound has no picture to tile.
        if let Some(renditions) = self.renditions.as_ref().filter(|_| asset["kind"] != "audio") {
            variants::prewarm(self.store.clone(), renditions.clone(), asset["id"].as_str().unwrap_or_default().to_owned(), asset["kind"] == "video");
        }
        Ok(asset)
    }

    /// How a recovered edit's result is finished, prepared again from its source picture; none when the edit or the
    /// picture cannot be read back.
    async fn recovered_finish(&self, edit: &Value, mask: Option<Vec<u8>>, resolved: &ResolvedMedia) -> Option<edits::Finish> {
        let edit = EditRequest::from_persisted(edit, mask).ok()?;
        let asset_id = edit.asset_id.clone();
        let source = self.store.run(move |store| store.read_original(&asset_id, MAX_GENERATED_MEDIA_BYTES as u64)).await.ok().and_then(Result::ok).flatten();
        let (_, bytes) = source.filter(|(entry, _)| entry["kind"] == "image")?;
        let (controls, max_pictures) = (resolved.controls.clone(), resolved.max_references);
        self.store.run(move |_| edits::prepare(&edit, &controls, max_pictures, &bytes)).await.ok().and_then(Result::ok).map(|prepared| prepared.finish)
    }

    /// Picks up a persisted Dreamina submission after restart and finishes it through the normal save/settle path; `late`,
    /// a run whose job has ended as timed out is only asked about once. Whether it is still to be asked about late.
    async fn resume(self: Arc<Self>, mut record: PersistedJob, submission: dreamina::DreaminaSubmission, cancel: CancellationToken, late: bool) -> bool {
        let late = late.then(|| record.snapshot("failed"));
        if record.payer.is_empty() {
            record.payer = self.generator.payer(&record.lane, &record.account).await;
        }
        if let Some(job) = self.jobs.lock().unwrap().get_mut(&record.id) {
            job.pause_key = hold::pause_key(&record.lane, &record.payer);
        }
        let resolved = ResolvedMedia {
            kind: record.kind,
            lane: record.lane,
            model: record.model,
            max_references: record.max_references,
            request_model: record.request_model,
            controls: record.controls,
        };
        let mut finish = None;
        if !cancel.is_cancelled()
            && let Some(edit) = record.edit_meta.get("edit").cloned()
        {
            let recovery = match edit["id"].as_str() {
                Some("expand") => Some((None, edits::RECOVERY_EXPAND_UNBLENDED_WARNING)),
                Some("area") => Some((self.read_pending_mask(&record.id).await, edits::RECOVERY_AREA_UNBLENDED_WARNING)),
                _ => None,
            };
            if let Some((mask, warning)) = recovery {
                finish = self.recovered_finish(&edit, mask, &resolved).await;
                if finish.is_none() {
                    record.edit_meta.insert("warning".into(), json!(warning));
                }
            }
        }
        // A charged run is collected where it was charged, whoever pays for new runs now; a cutout it still owes is charged
        // only to who paid for it.
        let who = Who { payer: record.payer, account: record.account, session_id: record.session_id, source_type: record.source_type };
        let record_last_used = record.record_last_used
            && record.edit_name.is_none()
            && !record.edit_meta.contains_key("edit")
            && !(resolved.lane == dreamina::DREAMINA_LANE && dreamina::is_edit(&resolved.model));
        let work = Work { ask: record.prompt.clone(), options: record.options, references: Vec::new(), finish, meta: record.edit_meta };
        // Its run is followed until RUN_RETENTION after its first start, not after this one.
        let ran_for = Duration::from_millis(u64::try_from((self.store.marks().now)() - record.started_at).unwrap_or(0));
        self.run_inner(
            record.id,
            resolved,
            record.prompt,
            (work, Vec::new()),
            (record.reference_count, record.clip_count),
            record.board_id,
            who,
            record_last_used,
            Some(submission),
            ran_for,
            late,
            cancel,
        )
        .await
    }

    #[allow(clippy::too_many_arguments, reason = "one job's whole input")]
    async fn run(
        self: Arc<Self>,
        id: String,
        resolved: ResolvedMedia,
        prompt: String,
        (work, clips): (Work, Vec<MediaClip>),
        board_id: String,
        who: Who,
        edit_name: Option<String>,
        area_mask: Option<Vec<u8>>,
        record_last_used: bool,
        cancel: CancellationToken,
    ) {
        let reference_count = if work.meta.contains_key("edit") { 0 } else { work.references.len() };
        let clip_count = clips.len();
        if resolved.lane == dreamina::DREAMINA_LANE {
            if let Some(mask) = area_mask
                && let Err(failure) = self.persist_area_mask(&id, mask).await
            {
                self.fail_before_run(&id, &resolved, failure);
                return;
            }
            let started_at = self.get(&id).and_then(|s| s["startedAt"].as_i64()).unwrap_or_else(|| (self.store.marks().now)());
            let expected_count = work.options.get("count").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()).filter(|n| *n > 0);
            if let Err(failure) = self
                .persist_job(PersistedJob {
                    id: id.clone(),
                    kind: resolved.kind.clone(),
                    lane: resolved.lane.clone(),
                    model: resolved.model.clone(),
                    max_references: resolved.max_references,
                    request_model: resolved.request_model.clone(),
                    controls: resolved.controls.clone(),
                    prompt: prompt.clone(),
                    options: work.options.clone(),
                    board_id: board_id.clone(),
                    account: who.account.clone(),
                    payer: who.payer.clone(),
                    session_id: who.session_id.clone(),
                    source_type: who.source_type.clone(),
                    edit_meta: work.meta.clone(),
                    edit_name,
                    reference_count,
                    clip_count,
                    expected_count,
                    record_last_used,
                    started_at,
                })
                .await
            {
                self.remove_pending_mask(&id).await;
                self.fail_before_run(&id, &resolved, failure);
                return;
            }
        }
        let owed = self
            .clone()
            .run_inner(
                id.clone(),
                resolved,
                prompt,
                (work, clips),
                (reference_count, clip_count),
                board_id,
                who,
                record_last_used,
                None,
                Duration::ZERO,
                None,
                cancel.clone(),
            )
            .await;
        if owed {
            self.collect_late(id, cancel, dreamina::FOLLOW_PAUSE_MOST).await;
        }
    }

    /// `late`: the job ended as timed out and its run is asked about once more, the row to bring back if its result came.
    /// Whether a charged run of the job is still to be asked about late.
    #[allow(clippy::too_many_arguments, reason = "one job's whole input")]
    async fn run_inner(
        self: Arc<Self>,
        id: String,
        resolved: ResolvedMedia,
        prompt: String,
        (work, clips): (Work, Vec<MediaClip>),
        (reference_count, clip_count): (usize, usize),
        board_id: String,
        who: Who,
        record_last_used: bool,
        resume: Option<dreamina::DreaminaSubmission>,
        ran_for: Duration,
        late: Option<Value>,
        cancel: CancellationToken,
    ) -> bool {
        let Work { ask, options, references, finish, meta: edit_meta } = work;
        let tracked = resolved.lane == dreamina::DREAMINA_LANE || resume.is_some();
        // Time fails no job of another lane: past its slot time the job only gives up its slot. A lane's own limits end its
        // work that is not charged. A charged run that gives no result in the time its job has ends the job as timed out;
        // the run is asked about on until it is asked about for the last time.
        let release_at = Instant::now() + slot_time(&resolved.kind).saturating_sub(ran_for);
        let now = Instant::now();
        let follow_until = now + dreamina::RUN_RETENTION.saturating_sub(ran_for);
        if tracked
            && late.is_none()
            && let Some(job) = self.jobs.lock().unwrap().get_mut(&id)
        {
            job.overdue_at = Some(now + dreamina::run_limit(&resolved.kind).saturating_sub(ran_for));
        }
        let mut gen_options = options.clone();
        if tracked && let Some(map) = gen_options.as_object_mut() {
            map.insert(dreamina::JOB_ID_OPTION.into(), json!(id));
            if let Some(sub) = &resume {
                map.insert(dreamina::RESUME_OPTION.into(), serde_json::to_value(sub).unwrap_or(Value::Null));
            }
            if !who.payer.is_empty() {
                map.insert(dreamina::PAYER_OPTION.into(), json!(who.payer));
            }
        }
        let (timed_out, settled) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let mut turn = LaneTurn { jobs: self.clone(), id: id.clone(), open: false };
        let _submitted_guard = tracked.then(|| {
            let hook = JobSubmissionHook {
                jobs: self.clone(),
                id: id.clone(),
                pause_key: hold::pause_key(&resolved.lane, &who.payer),
                follow_until,
                ran_for,
                late: late.is_some(),
                timed_out: timed_out.clone(),
                settled: settled.clone(),
            };
            dreamina::register_submitted_hook(&id, Arc::new(hook))
        });
        let progress = {
            let (this, id, late) = (self.clone(), id.clone(), late.is_some());
            Arc::new(move |value: f64| {
                if late || !value.is_finite() {
                    return;
                }
                // Lanes report a 0-1 fraction or a percentage; the rail never walks backwards.
                let next = (if value > 1.0 { value } else { value * 100.0 }).clamp(0.0, 100.0).round() as i64;
                this.update(&id, |s| {
                    if next > s["progress"].as_i64().unwrap_or(0) {
                        s.insert("progress".into(), json!(next));
                    }
                });
            })
        };
        let result = if cancel.is_cancelled() {
            if let Some(sub) = &resume {
                Err(dreamina::already_submitted_at(sub))
            } else if self.get(&id).and_then(|s| s.get("submitted").and_then(Value::as_bool)).unwrap_or(false) {
                Err(dreamina::already_submitted())
            } else {
                Err(MediaFailure::new("canceled", "MEDIA_CANCELED"))
            }
        } else {
            let request = GenerationRequest {
                resolved: resolved.clone(),
                prompt: ask,
                options: gen_options,
                references,
                clips,
                cancel: cancel.clone(),
                account: who.payer.clone(),
                session_id: who.session_id.clone(),
                source_type: who.source_type.clone(),
                progress,
            };
            // A Dreamina run owns its inputs, which it gives up once it is submitted; a held send keeps them to send again.
            let generation = async {
                if tracked {
                    self.generator.generate(request).await
                } else {
                    self.send_held(&id, &resolved.lane, &who.payer, || request.clone(), &cancel).await
                }
            };
            tokio::pin!(generation);
            let mut release_at = release_at;
            loop {
                tokio::select! {
                    biased;
                    result = &mut generation => break result,
                    () = mixdog_rt::time::sleep_until(release_at) => {
                        // A job waiting for its paused lane keeps its slot: its run is still to come.
                        if self.waits_for_lane(&id) {
                            release_at = Instant::now() + slot_time(&resolved.kind);
                            continue;
                        }
                        self.release(&id);
                        break generation.await;
                    }
                }
            }
        };
        if !tracked {
            self.release_restartable(&id).await;
        }
        // Billed once the provider returned a result, whatever happens to the bytes next; a failure is
        // recorded only when the provider reported usage for it.
        match &result {
            Ok(media) => self.bill(&resolved, media.usage.as_ref(), true, &who).await,
            Err(failure) if failure.usage.is_some() => self.bill(&resolved, failure.usage.as_deref(), false, &who).await,
            Err(_) => {}
        }
        let mut save_stage_failed = false;
        let result = match (result, finish) {
            (Ok(media), Some(finish)) => {
                let done = finished(&self.store, media, finish).await;
                if done.is_err() {
                    save_stage_failed = true;
                }
                done
            }
            (result, _) => result,
        };
        let mut revised_if_changed: Option<String> = None;
        let mut whole_warning: Option<String> = None;
        enum RunOutcome {
            Saved(Vec<Value>),
            Failed { failure: MediaFailure, saved: Vec<Value> },
        }
        let mut outcome = match result {
            Err(failure) => RunOutcome::Failed { failure, saved: Vec::new() },
            Ok(media) if media.outputs.is_empty() || media.outputs.iter().any(|out| out.bytes.is_empty() || out.bytes.len() > MAX_GENERATED_MEDIA_BYTES) => {
                save_stage_failed = true;
                RunOutcome::Failed { failure: MediaFailure::new("generated media exceeds the media size limit", "MEDIA_RESULT_TOO_LARGE"), saved: Vec::new() }
            }
            Ok(media) => {
                whole_warning = media.warning.clone().filter(|warning| !warning.is_empty());
                let mut meta = edit_meta;
                meta.insert("jobId".into(), json!(id));
                if reference_count > 0 {
                    meta.insert("referenceCount".into(), json!(reference_count));
                }
                if clip_count > 0 {
                    meta.insert("clipCount".into(), json!(clip_count));
                }
                if !board_id.is_empty() {
                    meta.insert("boardId".into(), json!(board_id));
                }
                if let Some(p) = media.revised_prompt.filter(|p| !p.is_empty()) {
                    let trimmed = mixdog_js::js_trim(&p);
                    if !trimmed.is_empty() && trimmed != prompt.as_str() {
                        revised_if_changed = Some(trimmed.to_owned());
                    }
                    meta.insert("revisedPrompt".into(), json!(p));
                }
                // Each result carries its share, so a bundle's results add up to what the generation spent.
                if let Some(credits) = media.credits {
                    meta.insert("credits".into(), mixdog_js::json_number(credits as f64 / media.outputs.len() as f64));
                }
                let bundle = media.outputs.len();
                // Results that name their own place (a batch collected over several recoveries) are matched by it.
                let placed = |output: &MediaOutput| output.meta.get("outputIndex").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
                let keyed = media.outputs.iter().any(|output| placed(output).is_some());
                let earlier = if tracked {
                    match self.update_persisted_expected_count(&id, bundle).await {
                        Ok(()) => self.saved_outputs(&id, bundle == 1 && !keyed).await,
                        Err(error) => Err(error),
                    }
                } else {
                    Ok(std::collections::HashMap::new())
                };
                let mut assets = Vec::with_capacity(bundle);
                let (mut existing_by_index, mut failure) = match earlier {
                    Ok(saved) => (saved, None),
                    Err(error) => {
                        save_stage_failed = true;
                        (std::collections::HashMap::new(), Some(error))
                    }
                };
                if failure.is_none() {
                    for (index, output) in media.outputs.into_iter().enumerate() {
                        if let Some(existing) = existing_by_index.remove(&placed(&output).unwrap_or(index)) {
                            assets.push(existing);
                            continue;
                        }
                        let mut meta = meta.clone();
                        if bundle > 1 {
                            meta.insert("outputIndex".into(), json!(index));
                        }
                        if let Some(d) = output.duration_seconds.filter(|d| *d > 0.0) {
                            meta.insert("durationSeconds".into(), mixdog_js::json_number(d));
                        }
                        meta.extend(output.meta);
                        match self.save_output(&resolved, &prompt, &options, output.mime, output.bytes, meta).await {
                            Ok(asset) => {
                                mixdog_rt::uses::note("media");
                                assets.push(asset);
                            }
                            Err(error) => {
                                save_stage_failed = true;
                                failure.get_or_insert(error);
                            }
                        }
                    }
                }
                match failure {
                    None => RunOutcome::Saved(assets),
                    Some(failure) => RunOutcome::Failed { failure, saved: assets },
                }
            }
        };
        // A recovered batch collects only the runs still open: its job also reports what the collections before saved.
        if resume.as_ref().is_some_and(|sub| sub.kind == "batch") {
            let job_id = id.clone();
            if let Ok(Ok(earlier)) = self.store.run(move |store| store.assets_of_job(&job_id)).await {
                let (RunOutcome::Saved(assets) | RunOutcome::Failed { saved: assets, .. }) = &mut outcome;
                with_earlier(assets, earlier);
            }
        }
        // Its nodes come off the canvas once the job has settled: a deletion keeps neither its slot nor its answer.
        let mut discard_saved = false;
        // A charged run of the job is not saved yet, or may not be.
        let mut open = false;
        if tracked {
            match &mut outcome {
                RunOutcome::Saved(_) => {
                    // A batch with runs still open keeps its job, so a restart collects them.
                    if dreamina::finalize_saved(&id).await {
                        self.clear_persisted_job_record(&id).await;
                    } else {
                        open = true;
                    }
                    discard_saved = true;
                }
                RunOutcome::Failed { failure, .. } => {
                    dreamina::drop_pending_cleanup(&id);
                    match self.read_submission(&id).await {
                        Ok(existing_sub) => {
                            if save_stage_failed {
                                if let Some(sub) = &existing_sub {
                                    failure.message = dreamina::append_submission_location(sub, std::mem::take(&mut failure.message));
                                }
                            } else if existing_sub.as_ref().is_some_and(dreamina::unresolved) {
                                // Charged and not saved: a cancel stops only the waiting, and a recovery that could not
                                // reach the result, found it unfinished or left it to the user asks again at the next start.
                                open = true;
                            } else {
                                self.clear_persisted_job(&id).await;
                            }
                        }
                        Err(_) => {
                            // Journal read failed transiently: keep persisted recovery records intact rather than clearing a paid job.
                            open = !save_stage_failed;
                        }
                    }
                }
            }
        }
        let settled = settled.load(Ordering::Relaxed) || matches!(&outcome, RunOutcome::Failed { failure, .. } if failure.definite);
        let owed = open && !settled && !cancel.is_cancelled() && Instant::now() < follow_until && (late.is_some() || timed_out.load(Ordering::Relaxed));
        turn.open = owed;
        if let (Some(_), true, RunOutcome::Failed { failure, .. }) = (&late, owed, &outcome) {
            // Still open: the job's row stays as it ended, saying what the run waits for.
            if matches!(failure.code.as_deref(), Some(dreamina::MEDIA_TIMEOUT | "MEDIA_LANE_UNAUTHENTICATED")) {
                self.say_failed(&id, failure);
            }
            return true;
        }
        if let Some(batch) = resume.as_ref().filter(|sub| sub.kind == "batch") {
            // What a batch handed over stays its result when nothing comes of a run collected later: the job says why.
            if batch.items.iter().any(|item| item.collected)
                && let RunOutcome::Failed { failure, saved } = &mut outcome
                && !saved.is_empty()
            {
                whole_warning = Some(mixdog_js::slice_utf16(&dreamina::redact_cli_text(&failure.message), dreamina::MAX_ERROR_CHARS));
                outcome = RunOutcome::Saved(std::mem::take(saved));
            }
            if let RunOutcome::Saved(assets) = &outcome {
                let warning = whole_warning.clone().or_else(|| first_warning(assets));
                let (job, bearer) = (id.clone(), assets[0]["id"].as_str().unwrap_or_default().to_owned());
                let _ = self.store.run(move |store| store.set_job_warning(&job, &bearer, warning.as_deref())).await;
            }
        }
        if record_last_used && late.is_none() && matches!(outcome, RunOutcome::Saved(_)) {
            let selection = json!({"kind": resolved.kind, "lane": resolved.lane, "model": resolved.model, "account": who.account});
            let _ = self.store.run(move |store| store.set_default(&selection)).await;
        }
        if let Some(row) = late.filter(|_| matches!(outcome, RunOutcome::Saved(_)) || !cancel.is_cancelled()) {
            // Its row may have left the table since it ended.
            self.jobs.lock().unwrap().entry(id.clone()).or_insert_with(|| Job::new(row, cancel.clone(), None));
        }
        // Before the job settles: that serves the lane.
        drop(turn);
        self.finish_job(&id, |job| {
            job.collecting = owed;
            let s = job.snapshot.as_object_mut().expect("snapshot is an object");
            if owed {
                // The core brings it back: a pane opened meanwhile shows it and takes its late result.
                s.insert("recovered".into(), json!(true));
            }
            s.insert("endedAt".into(), json!((self.store.marks().now)()));
            let record_saved = |s: &mut Map<String, Value>, assets: &[Value]| {
                s.insert("assetId".into(), assets[0]["id"].clone());
                s.insert("assetIds".into(), Value::Array(assets.iter().map(|asset| asset["id"].clone()).collect()));
                if let Some(revised) = &revised_if_changed {
                    s.insert("revisedPrompt".into(), json!(revised));
                }
                match whole_warning.clone().or_else(|| first_warning(assets)) {
                    Some(warning) => s.insert("warning".into(), json!(warning)),
                    None => s.shift_remove("warning"),
                };
            };
            match outcome {
                RunOutcome::Saved(assets) => {
                    record_saved(s, &assets);
                    s.insert("progress".into(), json!(100));
                    s.insert("status".into(), json!("done"));
                    // A result that came late replaces the failure.
                    s.insert("error".into(), Value::Null);
                    s.insert("errorCode".into(), Value::Null);
                }
                RunOutcome::Failed { failure, saved } => {
                    if !saved.is_empty() {
                        record_saved(s, &saved);
                    }
                    let already_submitted =
                        failure.code.as_deref() == Some(dreamina::MEDIA_ALREADY_SUBMITTED) || s.get("submitted").and_then(Value::as_bool).unwrap_or(false);
                    let canceled = !already_submitted && (cancel.is_cancelled() || failure.code.as_deref() == Some("MEDIA_CANCELED"));
                    s.insert("status".into(), json!(if canceled { "canceled" } else { "failed" }));
                    let redacted = dreamina::redact_cli_text(&failure.message);
                    let message = if canceled { "canceled".to_owned() } else { mixdog_js::slice_utf16(&redacted, dreamina::MAX_ERROR_CHARS) };
                    s.insert("error".into(), json!(message));
                    s.insert("errorCode".into(), json!(failure.code));
                    if let Some(resets_at) = failure.resets_at.as_deref().filter(|r| !r.is_empty()) {
                        s.insert("resetsAt".into(), json!(resets_at));
                    }
                    if let Some(refusal) = &failure.refusal {
                        s.insert("imageRefusal".into(), refusal_json(refusal));
                    }
                    if !canceled {
                        log_failed(&resolved, &failure, &message);
                    }
                }
            }
        });
        if discard_saved {
            dreamina::discard_saved(&id).await;
        }
        owed
    }

    /// Asks about the run of a job that ended as timed out, after `pause` and then at the low rate of every charged run,
    /// until it is saved, has failed, is let go of or is past the time Dreamina keeps it.
    async fn collect_late(self: Arc<Self>, id: String, cancel: CancellationToken, mut pause: Duration) {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.say_failed(&id, &dreamina::already_submitted());
                    break;
                }
                () = mixdog_rt::time::sleep(pause) => {}
            }
            pause = dreamina::FOLLOW_PAUSE_MOST;
            match self.read_open_run(&id).await {
                Ok(Some((record, submission))) => {
                    if !self.clone().resume(record, submission, cancel.clone(), true).await {
                        break;
                    }
                }
                Ok(None) => break,
                // Unread for now: the run stays recorded and is asked about next time.
                Err(_) => {}
            }
        }
        self.pauses.ended(&id, false);
        if let Some(job) = self.jobs.lock().unwrap().get_mut(&id) {
            job.collecting = false;
        }
    }

    /// Gives a job that ended failed another reason for it.
    fn say_failed(&self, id: &str, failure: &MediaFailure) {
        self.update(id, |s| {
            if s["status"] == "failed" {
                let redacted = dreamina::redact_cli_text(&failure.message);
                s.insert("error".into(), json!(mixdog_js::slice_utf16(&redacted, dreamina::MAX_ERROR_CHARS)));
                s.insert("errorCode".into(), json!(failure.code));
            }
        });
    }

    /// Sends a generation through its lane and account's gate. A refusal naming a wait that ends by the job's last
    /// time to send keeps the job and sends it again then; any other answer is the job's. So is a refusal that
    /// reports usage: the provider may bill it, and sending it again would repeat that.
    async fn send_held(
        &self,
        id: &str,
        lane: &str,
        account: &str,
        request: impl Fn() -> GenerationRequest,
        cancel: &CancellationToken,
    ) -> Result<GeneratedMedia, MediaFailure> {
        let key = hold::gate_key(lane, account);
        let (send_by, mut refusal) = match self.restartable.lock().unwrap().get_mut(id) {
            Some(entry) => (*entry.send_by.get_or_insert_with(|| Instant::now() + MAX_HOLD), entry.refusal.take()),
            None => (Instant::now() + MAX_HOLD, None),
        };
        let canceled = || MediaFailure::new("canceled", "MEDIA_CANCELED");
        let not_cleared = || MediaFailure::new(format!("{lane}: the provider's limit did not clear in time"), "MEDIA_RATE_LIMITED");
        loop {
            let mut waited = false;
            while let Some(Held { hold, refusal: holding, mut settled }) = self.gates.claim(&key) {
                let reason = refusal.clone().or(holding);
                let answer = || reason.clone().unwrap_or_else(not_cleared);
                let now = Instant::now();
                let wait = match hold {
                    Hold::Until(at) if at >= send_by => return Err(answer()),
                    Hold::Until(at) => Some(at.saturating_duration_since(now)),
                    Hold::Settle if now >= send_by => return Err(answer()),
                    Hold::Settle => None,
                };
                self.mark_held(id, lane, account, wait, reason.as_ref(), send_by).await;
                waited = true;
                let until = wait.map_or(send_by, |wait| now + wait);
                tokio::select! {
                    () = cancel.cancelled() => return Err(canceled()),
                    _ = settled.changed(), if wait.is_none() => {}
                    () = mixdog_rt::time::sleep_until(until) => {}
                }
            }
            // A restored job may come back past its last time to send: it is not sent.
            if Instant::now() >= send_by {
                self.gates.withdrawn(&key);
                return Err(refusal.unwrap_or_else(not_cleared));
            }
            if let Err(failure) = self.forget_held(id).await {
                self.gates.withdrawn(&key);
                return Err(failure);
            }
            if cancel.is_cancelled() {
                self.gates.withdrawn(&key);
                return Err(canceled());
            }
            if waited {
                self.update(id, |s| {
                    s.insert("status".into(), json!("running"));
                    unsay_waiting(s);
                });
            }
            let result = self.generator.generate(request()).await;
            let refused = match &result {
                Err(failure) if failure.wait.is_some() && !cancel.is_cancelled() => Some(failure),
                _ => None,
            };
            let waitable = refused.is_some();
            let others_in_flight = self.gates.answered(&key, refused);
            let now = Instant::now();
            let clears_in_time = |wait: Option<ProviderWait>| match wait {
                Some(ProviderWait::For(wait)) => now.checked_add(wait).is_some_and(|at| at <= send_by),
                Some(ProviderWait::InFlight) => others_in_flight && now < send_by,
                None => false,
            };
            match result {
                Err(failure) if waitable && failure.usage.is_none() && clears_in_time(failure.wait) => refusal = Some(failure),
                result => return result,
            }
        }
    }

    /// The job waits for its provider's limit: its snapshot says so and until when, and its record is written so a
    /// restart sends it once.
    async fn mark_held(&self, id: &str, lane: &str, account: &str, wait: Option<Duration>, refusal: Option<&MediaFailure>, send_by: Instant) {
        let now = (self.store.marks().now)();
        let after = |wait: Duration| now + i64::try_from(wait.as_millis()).unwrap_or(i64::MAX / 2);
        let until = wait.map(after);
        self.update(id, |s| {
            s.insert("status".into(), json!("queued"));
            say_waiting(s, until, refusal.map(|failure| failure.message.as_str()));
        });
        let Some(snapshot) = self.get(id) else { return };
        let (record, state) = {
            let restartable = self.restartable.lock().unwrap();
            let Some(entry) = restartable.get(id) else { return };
            let record = HeldJob {
                id: id.to_owned(),
                snapshot,
                input: entry.input.clone(),
                allow_record: entry.allow_record,
                lane: lane.to_owned(),
                account: account.to_owned(),
                payer: Some(account.to_owned()),
                until,
                send_by: Some(after(send_by.saturating_duration_since(Instant::now()))),
                refusal: refusal.map(HeldRefusal::of),
            };
            (record, entry.record.clone())
        };
        let written = self
            .store
            .run(move |store| {
                let mut state = state.lock().unwrap();
                if *state != HeldRecord::Closed {
                    hold::write_held(&media_dir_of(store), &record)?;
                    *state = HeldRecord::Written;
                }
                Ok::<_, std::io::Error>(())
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|w| w.map_err(|e| e.to_string()));
        if let Err(error) = written {
            mixdog_rt::node_console_error!("[media] held job {id} is not kept across a restart: {error}");
        }
    }

    /// Removes the job's held record before it is sent or once it settles; a record that stays fails the send.
    async fn forget_held(&self, id: &str) -> Result<(), MediaFailure> {
        let Some(state) = self.restartable.lock().unwrap().get(id).map(|entry| entry.record.clone()) else { return Ok(()) };
        if *state.lock().unwrap() != HeldRecord::Written {
            return Ok(());
        }
        let id = id.to_owned();
        self.store
            .run(move |store| {
                let mut state = state.lock().unwrap();
                if *state == HeldRecord::Written {
                    hold::remove_held(&media_dir_of(store), &id)?;
                    *state = HeldRecord::Absent;
                }
                Ok::<_, std::io::Error>(())
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            .map_err(|e| MediaFailure::new(format!("Could not clear the held job's restart record before sending it: {e}"), "MEDIA_STORAGE_ERROR"))
    }

    async fn release_restartable(&self, id: &str) {
        if let Err(failure) = self.forget_held(id).await {
            mixdog_rt::node_console_error!("[media] held job {id}: {}", failure.message);
        }
        self.restartable.lock().unwrap().remove(id);
    }

    /// Closes the job's held record on the durability lane; see [`close_record`].
    async fn close_held(&self, id: &str, state: Arc<Mutex<HeldRecord>>, cancel: CancellationToken) -> std::io::Result<()> {
        let id = id.to_owned();
        self.store.run(move |store| close_record(&media_dir_of(store), &id, &state, &cancel)).await.map_err(|error| std::io::Error::other(error.to_string()))?
    }

    /// Starts a held job again under its own id after a restart; one that can no longer start fails, and one canceled
    /// while it was being started again ends canceled.
    async fn restore_held(self: Arc<Self>, held: HeldJob) {
        let now = (self.store.marks().now)();
        let started_at = held.snapshot["startedAt"].as_i64().unwrap_or(now);
        let restored = Restored {
            id: held.id.clone(),
            started_at,
            send_by: held.send_by.map(|at| hold::instant_of(at, now)),
            refusal: held.refusal.as_ref().map(HeldRefusal::failure),
            payer: held.payer.clone(),
        };
        if let Err(failure) = self.start_inner(&held.input.value, held.allow_record, Some(restored)).await {
            let id = held.id.clone();
            let _ = self.store.run(move |store| hold::remove_held(&media_dir_of(store), &id)).await;
            let text = |key: &str| held.snapshot[key].as_str().unwrap_or_default().to_owned();
            let resolved =
                ResolvedMedia { kind: text("kind"), lane: text("lane"), model: text("model"), max_references: 0, request_model: None, controls: Value::Null };
            // Decided where it is written: only a cancel whose record is removed has cancelled the token, so a cancel
            // still reserved, or one whose removal failed, leaves the job to fail as restoration alone would.
            self.finish_job(&held.id, |job| {
                let canceled = job.cancel.is_cancelled();
                let s = job.snapshot.as_object_mut().expect("snapshot is an object");
                if canceled {
                    self.canceled(s);
                } else {
                    self.failed(s, &resolved, &failure);
                }
            });
        }
    }

    /// The generation's ledger row and, where a chat model ran the hosted image tool, that model's own: each is
    /// priced at its own rates. A failure (`made` is false) has no picture row unless the engine reported usage.
    async fn bill(&self, resolved: &ResolvedMedia, usage: Option<&Value>, made: bool, who: &Who) {
        let Some(ledger) = &self.ledger else { return };
        let mut own = usage.cloned();
        let chat = own.as_mut().and_then(Value::as_object_mut).and_then(|fields| fields.shift_remove("chat"));
        let own = own.filter(|usage| chat.is_none() || usage.as_object().is_some_and(|fields| !fields.is_empty()));
        let picture = (made || own.is_some()).then_some((resolved.model.as_str(), own.as_ref()));
        let words = chat.as_ref().map(|chat| (resolved.request_model.as_deref().unwrap_or(&resolved.model), Some(chat)));
        for (model, usage) in picture.into_iter().chain(words) {
            ledger
                .record(MediaUsageCall { lane: &resolved.lane, model, usage, session_id: &who.session_id, source_type: &who.source_type, account: &who.payer })
                .await;
        }
    }

    pub async fn lanes(&self) -> Value {
        self.lanes_with_budget(None).await
    }

    pub async fn lanes_with_budget(&self, budget: Option<Duration>) -> Value {
        self.generator.lanes_with_budget(budget).await
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        let jobs = self.jobs.lock().unwrap();
        jobs.get(id).map(|j| in_line(&jobs, j))
    }

    /// The latest started first; a queued job has no start time, so the table's order decides.
    pub fn list(&self) -> Vec<Value> {
        let mut jobs = self.jobs.lock().unwrap();
        self.sweep(&mut jobs);
        let mut listed = all_in_line(&jobs);
        listed.reverse();
        listed
    }

    pub async fn cancel(&self, id: &str) -> Value {
        let closing = match self.reserve_cancel(id) {
            Ok(closing) => closing,
            Err(answer) => return answer,
        };
        let closed = match &closing {
            Some((state, cancel)) => self.close_held(id, state.clone(), cancel.clone()).await,
            None => Ok(()),
        };
        self.settle_cancel(id, closing.is_some(), closed)
    }

    /// [`cancel`](Self::cancel) for a caller that cannot wait (a dropped call): the held record is closed on its own
    /// thread, so the cancel holds before control returns.
    pub fn cancel_now(&self, id: &str) -> Value {
        let closing = match self.reserve_cancel(id) {
            Ok(closing) => closing,
            Err(answer) => return answer,
        };
        let closed = match &closing {
            Some((state, cancel)) => close_record(&media_dir_of(&self.store), id, state, cancel),
            None => Ok(()),
        };
        self.settle_cancel(id, closing.is_some(), closed)
    }

    /// Reserves a cancel under the table's lock: the held record an open job of a lane that holds jobs must close,
    /// which is closed without the lock, so no read or settle waits on the disk. Err: the answer for an unknown job.
    fn reserve_cancel(&self, id: &str) -> Result<Option<CancelTarget>, Value> {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(job) = jobs.get_mut(id) else { return Err(json!({"id": id, "canceled": false})) };
        let open = matches!(job.snapshot["status"].as_str(), Some("queued" | "running"));
        Ok((open && job.snapshot["lane"] != dreamina::DREAMINA_LANE).then(|| {
            // A restored job not started yet has no entry but has its record.
            let state = self.restartable.lock().unwrap().get(id).map(|entry| entry.record.clone());
            let state = state.or_else(|| job.closing.clone()).unwrap_or_else(|| Arc::new(Mutex::new(HeldRecord::Written)));
            job.closing = Some(state.clone());
            (state, job.cancel.clone())
        }))
    }

    /// Settles a cancel under the table's lock once its record is closed (`closed`, when it had one to close). A record
    /// that could not be removed leaves the job running and the cancel unmade, so no job reported canceled comes back
    /// after a restart.
    fn settle_cancel(&self, id: &str, reserved: bool, closed: std::io::Result<()>) -> Value {
        if let Err(error) = closed {
            if let Some(job) = self.jobs.lock().unwrap().get_mut(id) {
                job.closing = None;
            }
            return json!({"id": id, "canceled": false, "error": format!("the job's restart record could not be removed: {error}")});
        }
        self.settled_cancel(id, reserved)
    }

    fn settled_cancel(&self, id: &str, reserved: bool) -> Value {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(job) = jobs.get_mut(id) else { return json!({"id": id, "canceled": false}) };
        // The job woke to the canceled token and settled before this: it is this cancel's.
        if reserved && job.snapshot["status"] == "canceled" {
            return json!({"id": id, "canceled": true});
        }
        if job.launch.take().is_some() {
            // A queued job never ran: it leaves the line settled.
            self.canceled(job.snapshot.as_object_mut().expect("snapshot is an object"));
            let _ = self.updates.send(JobEvent::Changed(job.snapshot.clone()));
            self.restartable.lock().unwrap().remove(id);
            return json!({"id": id, "canceled": true});
        }
        // Its run is asked about late: the cancel ends that, and the run goes on as any charged one.
        if job.collecting {
            job.cancel.cancel();
            return json!({"id": id, "canceled": false, "alreadySubmitted": true});
        }
        // A job held for its provider's limit is queued but already has its worker: the cancel reaches it there.
        let running = job.snapshot["status"] == "running" || (job.snapshot["status"] == "queued" && job.snapshot.get("waitingFor").is_some());
        let submitted = job.snapshot.get("submitted").and_then(Value::as_bool).unwrap_or(false);
        let already_submitted_err = job.snapshot.get("errorCode").and_then(Value::as_str) == Some(dreamina::MEDIA_ALREADY_SUBMITTED);
        if running {
            job.cancel.cancel();
            if submitted || already_submitted_err {
                return json!({"id": id, "canceled": false, "alreadySubmitted": true});
            }
        } else if already_submitted_err {
            return json!({"id": id, "canceled": false, "alreadySubmitted": true});
        }
        json!({"id": id, "canceled": running})
    }
}

#[cfg(test)]
#[path = "jobs_tests.rs"]
mod tests;
