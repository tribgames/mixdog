//! Media generation jobs. Image lanes answer in one request, video lanes poll for minutes, so
//! both run as background jobs with a polled snapshot that outlives the window. The lane catalog
//! and adapters belong to the provider layer and sit behind [`MediaGenerator`]; every snapshot
//! change is also broadcast so the scoped `media:<jobId>` section feed can push it.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use indexmap::IndexMap;
use mixdog_rt::time::Instant;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::accounts;
use super::dreamina;
use super::edits::{self, EditRequest};
use super::hold::{self, Gates, Held, HeldJob, HeldRefusal, Hold, MAX_HOLD, RestartInput};
use super::ledger::{MediaUsageCall, MediaUsageLedger};
use super::renditions::StillRenditions;
use super::store::MediaStore;
use super::upstream::ProviderWait;
use super::variants;

/// Finished jobs stay readable so a slow poller still sees the terminal state.
const TERMINAL_TTL_MS: i64 = 10 * 60_000;
const MAX_PROMPT_CHARS: usize = 8_000;
/// Generations one lane runs at once; a start beyond it waits in line for a slot of that lane.
const DEFAULT_MAX_ACTIVE_JOBS: usize = 4;
/// How long a job keeps one of its lane's slots: past a typical run, an image's (Dreamina's slowest seen 227s, one
/// image request 400s at most) or a video's or a sound's (other lanes poll a video for 900s). Past it the job goes on
/// without the slot, so this bounds only how long a run keeps the next one of its lane waiting.
const IMAGE_SLOT: Duration = Duration::from_secs(600);
const CLIP_SLOT: Duration = Duration::from_secs(1200);
const JOBS_FILE: &str = "jobs.json";
const PENDING_DIR: &str = "pending";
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
}

impl MediaFailure {
    pub fn new(message: impl Into<String>, code: &str) -> Self {
        Self { message: message.into(), code: Some(code.to_owned()), usage: None, resets_at: None, refusal: None, wait: None }
    }
}

/// The job's reference list: absent (or null) is none; anything else must be a list of `{ base64 | ref, name? }` the model can take.
/// Every malformed entry and every entry past `max` is a blocker, all named at once, and the job does not start.
fn references_of(value: Option<&Value>, max: usize) -> Result<Vec<Reference>, MediaFailure> {
    use mixdog_image_egress::{NotSent, Reason, Refusal};
    let entries = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => {
            return Err(MediaFailure::new("Nothing was sent. The reference images must be given as a list. Fix it and try again.", "MEDIA_REFERENCE_INVALID"));
        }
    };
    let mut references = Vec::new();
    let mut blockers = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        match Reference::from_json(entry) {
            Some(reference) => {
                if index >= max {
                    blockers.push(Refusal::new(super::references::reference_origin(index, &reference), Reason::OverCount { limit: max as u32 }));
                }
                references.push(reference);
            }
            None => {
                let name = entry.get("name").and_then(Value::as_str).unwrap_or_default();
                blockers.push(Refusal::new(
                    super::references::reference_origin(index, &Reference { name: name.to_owned(), ..Reference::base64("") }),
                    Reason::MalformedDataUrl,
                ));
            }
        }
    }
    if blockers.is_empty() {
        return Ok(references);
    }
    let not_sent = NotSent::new(blockers);
    let code =
        if not_sent.blockers.iter().all(|b| matches!(b.reason, Reason::OverCount { .. })) { "MEDIA_TOO_MANY_REFERENCES" } else { "MEDIA_REFERENCE_INVALID" };
    let mut failure = MediaFailure::new(not_sent.message(), code);
    failure.refusal = Some(Box::new(not_sent));
    Err(failure)
}

/// The blockers of a refused job as its snapshot carries them (`imageRefusal`): each reference by its place in the job's list and
/// its name, with the sentence that says what is wrong and what to do.
pub(super) fn refusal_json(not_sent: &mixdog_image_egress::NotSent) -> Value {
    let blockers: Vec<Value> = not_sent
        .blockers
        .iter()
        .map(|blocker| json!({ "reference": blocker.origin.part_path[0], "name": blocker.origin.display_name, "message": blocker.message() }))
        .collect();
    json!({ "blockers": blockers, "message": not_sent.message() })
}

async fn validate_references(references: &mut [Reference]) -> Result<(), MediaFailure> {
    use super::references::{ReferenceSource, reference_origin};
    use mixdog_core_api::domain::image_supply::{SupplyError, data_url_payload, installed};
    use mixdog_image_egress::{NotSent, Outcome, Reason, Refusal};

    let unavailable =
        |why: &str| MediaFailure::new(format!("Nothing was sent. The reference images could not be checked ({why})."), "MEDIA_REFERENCE_UNAVAILABLE");
    let mut blockers = Vec::new();
    for (index, reference) in references.iter_mut().enumerate() {
        let source = match &reference.source {
            ReferenceSource::Base64(data) => {
                let payload = if data.starts_with("data:") { data_url_payload(data) } else { Some(data.as_str()) };
                match payload {
                    None | Some("") => Err(Reason::MalformedDataUrl),
                    Some(payload) if payload.len() > MAX_REFERENCE_BYTES.div_ceil(3) * 4 => Err(Reason::TooLarge),
                    Some(payload) => Ok((payload, false)),
                }
            }
            ReferenceSource::Stored(digest) => Ok((digest.as_str(), true)),
        };
        let (data, stored) = match source {
            Ok(source) => source,
            Err(reason) => {
                blockers.push(Refusal::new(reference_origin(index, reference), reason));
                continue;
            }
        };
        let supply = installed().ok_or_else(|| unavailable("image storage is not available"))?;
        let manifest = if stored { supply.stored(data).await } else { supply.inline(data).await };
        let reason = match manifest {
            Ok(manifest) if manifest.encoded_len > MAX_REFERENCE_BYTES as u64 => Reason::TooLarge,
            Ok(manifest) => match manifest.outcome {
                Outcome::Accepted { .. } => {
                    // Keep the validated vault identity so egress does not re-import the inline payload.
                    reference.source = ReferenceSource::Stored(manifest.original);
                    continue;
                }
                Outcome::Refused { text } => Reason::ImportRefused(text),
            },
            Err(SupplyError::Missing) => Reason::Missing,
            Err(SupplyError::Corrupt) => Reason::Corrupt,
            Err(SupplyError::NotAnImage(_)) => Reason::MalformedDataUrl,
            Err(SupplyError::Unavailable(why)) => return Err(unavailable(&why)),
        };
        blockers.push(Refusal::new(reference_origin(index, reference), reason));
    }
    if blockers.is_empty() {
        return Ok(());
    }
    let refusal = NotSent::new(blockers);
    let mut failure = MediaFailure::new(refusal.message(), "MEDIA_REFERENCE_INVALID");
    failure.refusal = Some(Box::new(refusal));
    Err(failure)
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

fn clip_kind(mime: &str) -> Option<&'static str> {
    let mime = mime.to_ascii_lowercase();
    if mime.starts_with("video/") {
        Some("video")
    } else if mime.starts_with("audio/") {
        Some("audio")
    } else {
        None
    }
}

/// The job's clips: absent (or null) is none; anything else is a list of `{ assetId }` (a video or an
/// audio clip of the studio) or `{ base64, mime, name? }` (a picked file). The first entry that cannot
/// be used refuses the job, by its place in the list.
async fn clips_of(store: &Arc<MediaStore>, value: Option<&Value>) -> Result<Vec<MediaClip>, MediaFailure> {
    let entries = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err(MediaFailure::new("Nothing was sent. The clips must be given as a list. Fix it and try again.", "MEDIA_REFERENCE_INVALID")),
    };
    let refused = |index: usize, why: &str| MediaFailure::new(format!("Nothing was sent. Clip {} {why}", index + 1), "MEDIA_REFERENCE_INVALID");
    let mut clips = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        let name = text("name").unwrap_or_default().to_owned();
        if let Some(id) = text("assetId") {
            let owned = id.to_owned();
            let read =
                store.run(move |store| store.read_original(&owned, MAX_GENERATED_MEDIA_BYTES as u64)).await.and_then(|read| read).map_err(
                    |error| match error {
                        super::store::MediaError::TooLarge => refused(index, "is larger than a studio file can be."),
                        other => MediaFailure::new(format!("Nothing was sent. Clip {} could not be read: {other}", index + 1), "MEDIA_REFERENCE_UNAVAILABLE"),
                    },
                )?;
            let Some((asset, bytes)) = read else { return Err(refused(index, "is no longer in the studio.")) };
            let mime = asset["mime"].as_str().unwrap_or_default().to_owned();
            let kind = match (asset["kind"].as_str(), clip_kind(&mime)) {
                (Some("video"), Some("video")) => "video",
                (Some("audio"), Some("audio")) => "audio",
                _ => return Err(refused(index, "is not a video or an audio clip.")),
            };
            let name = if name.is_empty() { asset["id"].as_str().unwrap_or_default().to_owned() } else { name };
            clips.push(MediaClip { kind, mime, name, bytes: bytes.into(), asset: Some(asset) });
            continue;
        }
        let (Some(data), Some(mime)) = (text("base64"), text("mime")) else { return Err(refused(index, "names neither a studio file nor a picked one.")) };
        let Some(kind) = clip_kind(mime) else { return Err(refused(index, "is not a video or an audio file.")) };
        if data.len() > MAX_GENERATED_MEDIA_BYTES.div_ceil(3) * 4 {
            return Err(refused(index, "is larger than a studio file can be."));
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| refused(index, "could not be read."))?;
        clips.push(MediaClip { kind, mime: mime.to_ascii_lowercase(), name, bytes: bytes.into(), asset: None });
    }
    Ok(clips)
}

/// Each choice an option names: its key, and the control listing the values the model takes.
pub(super) const CHOICES: [(&str, &str); 11] = [
    ("aspectRatio", "aspectRatio"),
    ("resolution", "resolution"),
    ("size", "size"),
    ("quality", "quality"),
    ("background", "background"),
    ("thinking", "thinking"),
    ("audio", "audio"),
    ("format", "format"),
    ("search", "search"),
    ("referenceMode", "referenceModes"),
    ("videoOperation", "videoOperations"),
];

/// Refuses a choice the model's controls do not list, whichever way the run was started: the lane would be sent a
/// setting the model does not take. A Dreamina rework is in no catalog and takes its own settings, checked where it
/// runs; `auto` is no choice, every lane leaves it to the model.
fn check_choices(resolved: &ResolvedMedia, options: &Value) -> Result<(), MediaFailure> {
    if resolved.lane == dreamina::DREAMINA_LANE && dreamina::is_edit(&resolved.model) {
        return Ok(());
    }
    for (key, control) in CHOICES {
        let Some(value) =
            options.get(key).filter(|value| !value.is_null()).map(mixdog_js::value_to_string).filter(|value| !value.is_empty() && value != "auto")
        else {
            continue;
        };
        if !resolved.controls[control].as_array().is_some_and(|listed| listed.iter().any(|entry| entry.as_str() == Some(value.as_str()))) {
            return Err(MediaFailure::new(format!("{} does not take {key} \"{value}\".", resolved.model), "MEDIA_OPTION_UNSUPPORTED"));
        }
    }
    Ok(())
}

/// Whether the model takes the job's clips: an edit or an extension reworks exactly one video, and any
/// other generation takes at most the videos and audio clips its controls name.
fn check_clips(clips: &[MediaClip], resolved: &ResolvedMedia, options: &Value) -> Result<(), MediaFailure> {
    let count = |kind: &str| clips.iter().filter(|clip| clip.kind == kind).count();
    let (videos, audios) = (count("video"), count("audio"));
    let controls = &resolved.controls;
    if let Some(operation) = options.get("videoOperation").and_then(Value::as_str).filter(|operation| !operation.is_empty()) {
        let offered = controls["videoOperations"].as_array().is_some_and(|operations| operations.iter().any(|offered| offered == operation));
        if !offered {
            return Err(MediaFailure::new(format!("{} cannot {operation} a video.", resolved.model), "MEDIA_OPTION_UNSUPPORTED"));
        }
        if videos != 1 || audios != 0 {
            return Err(MediaFailure::new(format!("A video {operation} works from exactly one video."), "MEDIA_TOO_MANY_REFERENCES"));
        }
        return Ok(());
    }
    let limit = |key: &str| controls[key].as_u64().unwrap_or(0) as usize;
    for (given, most, what) in [(videos, limit("maxVideoReferences"), "video"), (audios, limit("maxAudioReferences"), "audio clip")] {
        if given > most {
            let message = if most == 0 {
                format!("{} takes no {what} references; remove them and try again.", resolved.model)
            } else {
                format!("{} takes at most {most} {what} references; {given} were given.", resolved.model)
            };
            return Err(MediaFailure::new(message, "MEDIA_TOO_MANY_REFERENCES"));
        }
    }
    Ok(())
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

/// A job persisted before the field existed does not say who started it: it records nothing.
fn default_record_last_used() -> bool {
    false
}

/// Persisted metadata for an in-flight Dreamina job so a paid submission can be picked up after restart.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedJob {
    #[serde(alias = "batchJobId")]
    id: String,
    kind: String,
    lane: String,
    model: String,
    #[serde(default)]
    max_references: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_model: Option<String>,
    #[serde(default)]
    controls: Value,
    prompt: String,
    options: Value,
    #[serde(default)]
    board_id: String,
    #[serde(default)]
    account: String,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    source_type: String,
    #[serde(default)]
    edit_meta: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edit_name: Option<String>,
    #[serde(default)]
    reference_count: usize,
    #[serde(default)]
    clip_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_count: Option<usize>,
    #[serde(default = "default_record_last_used")]
    record_last_used: bool,
    started_at: i64,
}

fn media_dir_of(store: &MediaStore) -> PathBuf {
    store.renditions_dir().parent().unwrap_or(Path::new(".")).to_path_buf()
}

fn jobs_file(media_dir: &Path) -> PathBuf {
    media_dir.join(JOBS_FILE)
}

fn pending_mask_path(media_dir: &Path, id: &str) -> PathBuf {
    media_dir.join(PENDING_DIR).join(format!("{id}.png"))
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn read_pending_mask_file(media_dir: &Path, id: &str) -> Option<Vec<u8>> {
    std::fs::read(pending_mask_path(media_dir, id)).ok().filter(|bytes| !bytes.is_empty())
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn remove_pending_mask_file(media_dir: &Path, id: &str) {
    let _ = std::fs::remove_file(pending_mask_path(media_dir, id));
}

struct JobSubmissionHook {
    jobs: Arc<MediaJobs>,
    id: String,
}

impl dreamina::SubmissionHook for JobSubmissionHook {
    fn try_mark_submitted(&self) -> bool {
        self.jobs.try_mark_submitted(&self.id)
    }

    fn clear_submitted(&self) {
        self.jobs.clear_submitted(&self.id);
    }

    fn released(&self) -> bool {
        self.jobs.jobs.lock().unwrap().get(&self.id).is_some_and(|job| job.released)
    }

    fn follow_until(&self) -> Option<Instant> {
        self.jobs.jobs.lock().unwrap().get(&self.id).and_then(|job| job.follow_until)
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
}

fn lock_jobs_file(file: &Path) -> std::io::Result<mixdog_statefile::LockHold> {
    let (sent, taken) = std::sync::mpsc::channel();
    let hold = mixdog_statefile::hold_lock_one_deadline(&mixdog_statefile::lock_path(file), &mixdog_statefile::LockOpts::default(), move |outcome| {
        let _ = sent.send(outcome);
    });
    match taken.recv() {
        Ok(Ok(())) => Ok(hold),
        Ok(Err(mixdog_statefile::LockError::Io(error))) => Err(error),
        Ok(Err(busy)) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, busy.to_string())),
        Err(_) => Err(std::io::Error::other("the lock thread ended without an answer")),
    }
}

fn read_persisted_jobs(media_dir: &Path) -> Vec<PersistedJob> {
    let path = jobs_file(media_dir);
    let Ok(Some(Value::Object(map))) = super::store::read_state(&path, Value::is_object) else {
        return Vec::new();
    };
    map.into_values().filter_map(|value| serde_json::from_value::<PersistedJob>(value).ok()).collect()
}

/// Moves the id of job `id`'s record under `batchJobId`, before its batch is first journaled and so before any run of it
/// is charged. Releases before batches require `id` and pass over a record without it, leaving it and its journal entry
/// alone: they would otherwise follow only the batch's first run and drop the records of the others.
pub(super) fn hide_batch_job(media_dir: &Path, id: &str) -> std::io::Result<()> {
    mutate_persisted_jobs(media_dir, |map| {
        let Some(Value::Object(entry)) = map.get_mut(id) else { return false };
        let Some(job_id) = entry.shift_remove("id") else { return false };
        entry.insert("batchJobId".into(), job_id);
        true
    })
}

fn mutate_persisted_jobs(media_dir: &Path, change: impl FnOnce(&mut Map<String, Value>) -> bool) -> std::io::Result<()> {
    let path = jobs_file(media_dir);
    let _hold = lock_jobs_file(&path)?;
    let mut map = match super::store::read_state(&path, Value::is_object) {
        Ok(Some(Value::Object(map))) => map,
        Ok(_) => Map::new(),
        Err(error) => return Err(std::io::Error::other(error.to_string())),
    };
    if !change(&mut map) {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&Value::Object(map)).map_err(std::io::Error::other)?;
    super::store::write_atomic(&path, &bytes, true)
}

/// Adds to `assets` what `earlier` collections of the same batch saved, each result once, and puts all of them in
/// source order. An earlier result's warning was about its own collection.
fn with_earlier(assets: &mut Vec<Value>, earlier: Vec<Value>) {
    for mut asset in earlier {
        if assets.iter().any(|saved| saved["id"] == asset["id"]) {
            continue;
        }
        if let Some(entry) = asset.as_object_mut() {
            entry.remove("warning");
        }
        assets.push(asset);
    }
    assets.sort_by_key(|asset| (asset["sourceIndex"].as_u64(), asset["outputIndex"].as_u64()));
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
    snapshot["waitingFor"] = json!("laneSlot");
    snapshot["waitingBehind"] = json!(behind);
    snapshot["queuedAhead"] = json!(ahead);
    snapshot
}

/// A job's whole generation, held while the job waits for a slot.
type Launch = Pin<Box<dyn Future<Output = ()> + Send>>;

struct Job {
    snapshot: Value,
    cancel: CancellationToken,
    /// Set exactly while the job is queued.
    launch: Option<Launch>,
    /// Past its slot time, or a charged run collected after a restart: it goes on without one of its lane's slots.
    released: bool,
    /// When its charged run is asked about for the last time; none where it runs on no Dreamina run.
    follow_until: Option<Instant>,
    /// The held record a cancel is closing: a restored job that starts meanwhile takes it as its own.
    closing: Option<Arc<Mutex<HeldRecord>>>,
}

impl Job {
    fn new(snapshot: Value, cancel: CancellationToken, launch: Option<Launch>) -> Self {
        Self { snapshot, cancel, launch, released: false, follow_until: None, closing: None }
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
    /// Per lane: each provider limits its own requests, so one lane's line never holds up another.
    max_active: usize,
    /// When set, each saved asset's tile rendition is built in the background.
    renditions: Option<StillRenditions>,
    /// One ledger row per generation; none: nothing is recorded.
    ledger: Option<Arc<dyn MediaUsageLedger>>,
    /// Per lane and account: the provider limit its jobs wait behind.
    gates: Gates,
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
            let mut snapshot = json!({
                "id": record.id, "status": "running", "kind": record.kind, "lane": record.lane, "model": record.model,
                "prompt": record.prompt, "options": record.options, "boardId": record.board_id, "progress": 0,
                "assetId": null, "error": null, "errorCode": null, "startedAt": record.started_at, "endedAt": null,
                "recovered": true, "submitted": true,
            });
            if let Some(edit_name) = &record.edit_name {
                snapshot["edit"] = json!(edit_name);
            }
            match run {
                // Collected at once, never in line and without a lane slot: a charged run is only followed, a cancel cannot
                // take it back, and its queries take their turn among the other runs followed so.
                Ok(submission) => {
                    let mut job = Job::new(snapshot, cancel.clone(), None);
                    job.released = true;
                    initial_jobs.insert(record.id.clone(), job);
                    to_resume.push((record, submission, cancel));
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
        let this = Arc::new(Self {
            store,
            generator,
            jobs: Mutex::new(initial_jobs),
            updates: broadcast::channel(256).0,
            max_active: max_active.filter(|n| *n > 0).unwrap_or(DEFAULT_MAX_ACTIVE_JOBS),
            renditions,
            ledger,
            gates: Gates::default(),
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
                                let _ = mutate_persisted_jobs(&dir, |map| {
                                    let mut changed = false;
                                    for id in &stale_jobs {
                                        changed |= map.shift_remove(id).is_some();
                                    }
                                    changed
                                });
                                for id in &stale_jobs {
                                    remove_pending_mask_file(&dir, id);
                                }
                            }
                            if !saved_submissions.is_empty() {
                                let _ = dreamina::mutate_submissions(&dir, |map| {
                                    let mut changed = false;
                                    for id in &saved_submissions {
                                        changed |= map.shift_remove(id).is_some();
                                    }
                                    changed
                                });
                            }
                        })
                        .await;
                });
            }
            for (record, submission, cancel) in to_resume {
                let jobs = this.clone();
                handle.spawn(async move {
                    jobs.resume(record, submission, cancel).await;
                });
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
            // A job held for its provider's limit keeps its slot.
            let running = jobs.iter().filter(|(other, j)| **other != id && holds_slot(j, &lane)).count();
            let queued = running >= self.max_active;
            if queued {
                snapshot["status"] = json!("queued");
                snapshot["startedAt"] = Value::Null;
            }
            let (ready, waiting) = if queued { (None, Some(launch)) } else { (Some(launch), None) };
            jobs.insert(id.clone(), Job::new(snapshot.clone(), cancel, waiting));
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

    /// The jobs in line for `lane` that a free slot now takes, in the order they were started, each marked running.
    fn admit(&self, jobs: &mut IndexMap<String, Job>, lane: &Value) -> Vec<Launch> {
        let lane = lane.as_str().unwrap_or_default();
        let mut free = self.max_active.saturating_sub(jobs.values().filter(|job| holds_slot(job, lane)).count());
        let mut ready = Vec::new();
        for job in jobs.values_mut().filter(|job| job.snapshot["lane"] == lane) {
            if free == 0 {
                break;
            }
            let Some(launch) = job.launch.take() else { continue };
            job.snapshot["status"] = json!("running");
            job.snapshot["startedAt"] = json!((self.store.marks().now)());
            let _ = self.updates.send(JobEvent::Changed(job.snapshot.clone()));
            ready.push(launch);
            free -= 1;
        }
        ready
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

    async fn persist_area_mask(&self, id: &str, mask: Vec<u8>) -> Result<(), MediaFailure> {
        let id = id.to_owned();
        self.store
            .run(move |store| {
                let path = pending_mask_path(&media_dir_of(store), &id);
                super::store::write_atomic(&path, &mask, false)
            })
            .await
            .map_err(|e| MediaFailure::new(format!("Could not save area edit mask before running: {e}"), e.code()))?
            .map_err(|e| MediaFailure::new(format!("Could not save area edit mask before running: {e}"), "MEDIA_STORAGE_ERROR"))
    }

    async fn remove_pending_mask(&self, id: &str) {
        let id = id.to_owned();
        let _ = self.store.run(move |store| remove_pending_mask_file(&media_dir_of(store), &id)).await;
    }

    async fn read_pending_mask(&self, id: &str) -> Option<Vec<u8>> {
        let id = id.to_owned();
        self.store.run(move |store| read_pending_mask_file(&media_dir_of(store), &id)).await.ok().flatten()
    }

    async fn persist_job(&self, record: PersistedJob) -> Result<(), MediaFailure> {
        self.store
            .run(move |store| {
                let dir = media_dir_of(store);
                let id = record.id.clone();
                let value = serde_json::to_value(&record).map_err(|e| std::io::Error::other(e.to_string()))?;
                mutate_persisted_jobs(&dir, |map| {
                    map.insert(id, value);
                    true
                })
            })
            .await
            .map_err(|e| MediaFailure::new(format!("Could not save job recovery state before running: {e}"), e.code()))?
            .map_err(|e| MediaFailure::new(format!("Could not save job recovery state before running: {e}"), "MEDIA_STORAGE_ERROR"))
    }

    async fn update_persisted_expected_count(&self, id: &str, expected: usize) -> Result<(), MediaFailure> {
        let id = id.to_owned();
        self.store
            .run(move |store| {
                let dir = media_dir_of(store);
                mutate_persisted_jobs(&dir, |map| {
                    let Some(Value::Object(entry)) = map.get_mut(&id) else {
                        return false;
                    };
                    if entry.get("expectedCount").and_then(Value::as_u64) == Some(expected as u64) {
                        return false;
                    }
                    entry.insert("expectedCount".into(), json!(expected));
                    true
                })
            })
            .await
            .map_err(|e| MediaFailure::new(format!("Could not update job recovery count before saving: {e}"), e.code()))?
            .map_err(|e| MediaFailure::new(format!("Could not update job recovery count before saving: {e}"), "MEDIA_STORAGE_ERROR"))
    }

    /// The job's journaled run, `None` when it has none; an error when its record or the journal cannot be read.
    async fn read_submission(&self, id: &str) -> Result<Option<dreamina::DreaminaSubmission>, String> {
        let id = id.to_owned();
        self.store
            .run(move |store| dreamina::read_journal(&media_dir_of(store)).and_then(|mut map| map.remove(&id).transpose().map_err(|unreadable| unreadable.why)))
            .await
            .map_err(|e| e.to_string())?
    }

    async fn clear_persisted_job(&self, id: &str) {
        let id = id.to_owned();
        let _ = self
            .store
            .run(move |store| {
                let dir = media_dir_of(store);
                let _ = mutate_persisted_jobs(&dir, |map| map.shift_remove(&id).is_some());
                let _ = dreamina::mutate_submissions(&dir, |map| map.shift_remove(&id).is_some());
                remove_pending_mask_file(&dir, &id);
            })
            .await;
    }

    async fn clear_persisted_job_record(&self, id: &str) {
        let id = id.to_owned();
        let _ = self
            .store
            .run(move |store| {
                let dir = media_dir_of(store);
                let _ = mutate_persisted_jobs(&dir, |map| map.shift_remove(&id).is_some());
                remove_pending_mask_file(&dir, &id);
            })
            .await;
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
        mixdog_rt::node_console_error!(
            "[media] job failed lane={} model={} kind={} code={}: {}",
            resolved.lane,
            resolved.model,
            resolved.kind,
            failure.code.as_deref().unwrap_or("none"),
            message
        );
    }

    /// Picks up a persisted Dreamina submission after restart and finishes it through the normal save/settle path.
    async fn resume(self: Arc<Self>, mut record: PersistedJob, submission: dreamina::DreaminaSubmission, cancel: CancellationToken) {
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
            && let Some(edit_val) = record.edit_meta.get("edit").cloned()
        {
            match edit_val["id"].as_str() {
                Some("expand") => {
                    let prepared = if let Ok(edit_req) = EditRequest::from_persisted(&edit_val, None) {
                        let asset_id = edit_req.asset_id.clone();
                        let source = self
                            .store
                            .run(move |store| store.read_original(&asset_id, MAX_GENERATED_MEDIA_BYTES as u64))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .flatten();
                        if let Some((_, bytes)) = source.filter(|(entry, _)| entry["kind"] == "image") {
                            let (controls, max_pictures) = (resolved.controls.clone(), resolved.max_references);
                            self.store
                                .run(move |_| edits::prepare(&edit_req, &controls, max_pictures, &bytes))
                                .await
                                .ok()
                                .and_then(Result::ok)
                                .map(|p| p.finish)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(rebuilt) = prepared {
                        finish = Some(rebuilt);
                    } else {
                        record.edit_meta.insert("warning".into(), json!(edits::RECOVERY_EXPAND_UNBLENDED_WARNING));
                    }
                }
                Some("area") => {
                    let mask = self.read_pending_mask(&record.id).await;
                    let prepared = if let Ok(edit_req) = EditRequest::from_persisted(&edit_val, mask) {
                        let asset_id = edit_req.asset_id.clone();
                        let source = self
                            .store
                            .run(move |store| store.read_original(&asset_id, MAX_GENERATED_MEDIA_BYTES as u64))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .flatten();
                        if let Some((_, bytes)) = source.filter(|(entry, _)| entry["kind"] == "image") {
                            let (controls, max_pictures) = (resolved.controls.clone(), resolved.max_references);
                            self.store
                                .run(move |_| edits::prepare(&edit_req, &controls, max_pictures, &bytes))
                                .await
                                .ok()
                                .and_then(Result::ok)
                                .map(|p| p.finish)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(rebuilt) = prepared {
                        finish = Some(rebuilt);
                    } else {
                        record.edit_meta.insert("warning".into(), json!(edits::RECOVERY_AREA_UNBLENDED_WARNING));
                    }
                }
                _ => {}
            }
        }
        // A charged run is collected where it was charged, whoever pays for new runs now.
        let who = Who { payer: record.account.clone(), account: record.account, session_id: record.session_id, source_type: record.source_type };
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
            cancel,
        )
        .await;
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
        self.run_inner(id, resolved, prompt, (work, clips), (reference_count, clip_count), board_id, who, record_last_used, None, Duration::ZERO, cancel).await;
    }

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
        cancel: CancellationToken,
    ) {
        let Work { ask, options, references, finish, meta: edit_meta } = work;
        let tracked = resolved.lane == dreamina::DREAMINA_LANE || resume.is_some();
        // Time fails no job: past its slot time the job only gives up its slot. A lane's own limits end its work that is
        // not charged, and a charged run is followed until it is asked about for the last time.
        let release_at = Instant::now() + slot_time(&resolved.kind).saturating_sub(ran_for);
        if tracked && let Some(job) = self.jobs.lock().unwrap().get_mut(&id) {
            job.follow_until = Some(Instant::now() + dreamina::RUN_RETENTION.saturating_sub(ran_for));
        }
        let mut gen_options = options.clone();
        if tracked && let Some(map) = gen_options.as_object_mut() {
            map.insert(dreamina::JOB_ID_OPTION.into(), json!(id));
            match &resume {
                Some(sub) => {
                    map.insert(dreamina::RESUME_OPTION.into(), serde_json::to_value(sub).unwrap_or(Value::Null));
                }
                None if !who.payer.is_empty() => {
                    map.insert(dreamina::PAYER_OPTION.into(), json!(who.payer));
                }
                None => {}
            }
        }
        let _submitted_guard = tracked.then(|| dreamina::register_submitted_hook(&id, Arc::new(JobSubmissionHook { jobs: self.clone(), id: id.clone() })));
        let progress = {
            let (this, id) = (self.clone(), id.clone());
            Arc::new(move |value: f64| {
                if !value.is_finite() {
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
            tokio::select! {
                biased;
                result = &mut generation => result,
                () = mixdog_rt::time::sleep_until(release_at) => {
                    self.release(&id);
                    generation.await
                }
            }
        };
        if !tracked {
            self.release_restartable(&id).await;
        }
        // Billed once the provider returned a result, whatever happens to the bytes next; a failure is
        // recorded only when the provider reported usage for it.
        match &result {
            Ok(media) => self.bill(&resolved, media.usage.as_ref(), &who).await,
            Err(failure) if failure.usage.is_some() => self.bill(&resolved, failure.usage.as_deref(), &who).await,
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
        let described = (resolved.lane.clone(), resolved.model.clone(), resolved.kind.clone());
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
                let mut existing_by_index = std::collections::HashMap::new();
                let mut assets = Vec::with_capacity(bundle);
                let mut failure = None;
                if tracked {
                    if let Err(error) = self.update_persisted_expected_count(&id, bundle).await {
                        save_stage_failed = true;
                        failure = Some(error);
                    } else {
                        let job_id = id.clone();
                        match self
                            .store
                            .run(move |store| store.assets_of_job(&job_id))
                            .await
                            .and_then(|res| res)
                            .map_err(|e| MediaFailure::new(e.to_string(), e.code()))
                        {
                            Ok(existing_assets) => {
                                if bundle == 1 && !keyed {
                                    if let Some(first) = existing_assets.into_iter().next() {
                                        existing_by_index.insert(0usize, first);
                                    }
                                } else {
                                    for asset in existing_assets {
                                        if let Some(idx) = asset.get("outputIndex").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()) {
                                            existing_by_index.insert(idx, asset);
                                        }
                                    }
                                }
                            }
                            Err(error) => {
                                save_stage_failed = true;
                                failure = Some(error);
                            }
                        }
                    }
                }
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
                        let (resolved, prompt, options) = (resolved.clone(), prompt.clone(), options.clone());
                        let saved = self
                            .store
                            .run(move |store| {
                                store.save_asset(&resolved.kind, &resolved.lane, &resolved.model, &prompt, options, &output.mime, &output.bytes, meta)
                            })
                            .await
                            .and_then(|saved| saved)
                            .map_err(|e| MediaFailure::new(e.to_string(), e.code()));
                        match saved {
                            Ok(asset) => {
                                // A sound has no picture to tile.
                                if let Some(renditions) = self.renditions.as_ref().filter(|_| asset["kind"] != "audio") {
                                    variants::prewarm(
                                        self.store.clone(),
                                        renditions.clone(),
                                        asset["id"].as_str().unwrap_or_default().to_owned(),
                                        asset["kind"] == "video",
                                    );
                                }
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
        if tracked {
            match &mut outcome {
                RunOutcome::Saved(_) => {
                    // A batch with runs still open keeps its job, so a restart collects them.
                    if dreamina::finalize_saved(&id).await {
                        self.clear_persisted_job_record(&id).await;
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
                            } else {
                                self.clear_persisted_job(&id).await;
                            }
                        }
                        Err(_) => {
                            // Journal read failed transiently: keep persisted recovery records intact rather than clearing a paid job.
                        }
                    }
                }
            }
        }
        if record_last_used && matches!(outcome, RunOutcome::Saved(_)) {
            let selection = json!({"kind": resolved.kind, "lane": resolved.lane, "model": resolved.model, "account": who.account});
            let _ = self.store.run(move |store| store.set_default(&selection)).await;
        }
        self.finish(&id, |s| {
            s.insert("endedAt".into(), json!((self.store.marks().now)()));
            let record_saved = |s: &mut Map<String, Value>, assets: &[Value]| {
                s.insert("assetId".into(), assets[0]["id"].clone());
                s.insert("assetIds".into(), Value::Array(assets.iter().map(|asset| asset["id"].clone()).collect()));
                if let Some(revised) = &revised_if_changed {
                    s.insert("revisedPrompt".into(), json!(revised));
                }
                let first = || assets.iter().filter_map(|asset| asset.get("warning").and_then(Value::as_str)).find(|w| !w.is_empty()).map(str::to_owned);
                if let Some(warning) = whole_warning.clone().or_else(first) {
                    s.insert("warning".into(), json!(warning));
                }
            };
            match outcome {
                RunOutcome::Saved(assets) => {
                    record_saved(s, &assets);
                    s.insert("progress".into(), json!(100));
                    s.insert("status".into(), json!("done"));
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
                        // The snapshot is the only record of a failure and it is swept: keep the redacted reason.
                        mixdog_rt::node_console_error!(
                            "[media] job failed lane={} model={} kind={} code={}: {}",
                            described.0,
                            described.1,
                            described.2,
                            failure.code.as_deref().unwrap_or("none"),
                            message
                        );
                    }
                }
            }
        });
        if discard_saved {
            dreamina::discard_saved(&id).await;
        }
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
                    for key in ["waitingFor", "waitUntil", "waitReason"] {
                        s.shift_remove(key);
                    }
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
            s.insert("waitingFor".into(), json!(if until.is_some() { "providerLimit" } else { "providerInFlight" }));
            let at = until.and_then(chrono::DateTime::from_timestamp_millis).map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
            s.insert("waitUntil".into(), json!(at));
            if let Some(failure) = refusal {
                let message = mixdog_js::slice_utf16(&dreamina::redact_cli_text(&failure.message), dreamina::MAX_ERROR_CHARS);
                s.insert("waitReason".into(), json!(message));
            }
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
                    s.insert("status".into(), json!("canceled"));
                    s.insert("error".into(), json!("canceled"));
                    s.insert("errorCode".into(), json!("MEDIA_CANCELED"));
                    s.insert("endedAt".into(), json!((self.store.marks().now)()));
                } else {
                    self.failed(s, &resolved, &failure);
                }
            });
        }
    }

    /// One ledger row for the generation (`record` in `jobs.mjs`): the ChatGPT lane bills the
    /// orchestrator model that ran the hosted tool, not the "auto" image route.
    async fn bill(&self, resolved: &ResolvedMedia, usage: Option<&Value>, who: &Who) {
        let Some(ledger) = &self.ledger else { return };
        let pricing_model = if resolved.lane == "openai-oauth" { resolved.request_model.as_deref() } else { None };
        ledger
            .record(MediaUsageCall {
                lane: &resolved.lane,
                model: &resolved.model,
                pricing_model,
                usage,
                session_id: &who.session_id,
                source_type: &who.source_type,
                account: &who.payer,
            })
            .await;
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
    fn reserve_cancel(&self, id: &str) -> Result<Option<(Arc<Mutex<HeldRecord>>, CancellationToken)>, Value> {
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
            let s = job.snapshot.as_object_mut().expect("snapshot is an object");
            s.insert("status".into(), json!("canceled"));
            s.insert("error".into(), json!("canceled"));
            s.insert("errorCode".into(), json!("MEDIA_CANCELED"));
            s.insert("endedAt".into(), json!((self.store.marks().now)()));
            let _ = self.updates.send(JobEvent::Changed(job.snapshot.clone()));
            self.restartable.lock().unwrap().remove(id);
            return json!({"id": id, "canceled": true});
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
mod tests {
    use std::time::Duration;

    use super::*;
    use mixdog_image_egress::Reason;

    #[test]
    fn every_malformed_or_excess_reference_is_named_and_a_non_list_is_refused() {
        let good = json!({"base64": "AAAA", "name": "a.png"});
        let list = json!([good, {"name": "b.png"}, good, {"url": "https://x"}]);
        let failure = references_of(Some(&list), 1).unwrap_err();
        let named: Vec<(u32, Reason)> = failure.refusal.as_ref().unwrap().blockers.iter().map(|b| (b.origin.part_path[0], b.reason.clone())).collect();
        assert_eq!(named, [(1, Reason::MalformedDataUrl), (2, Reason::OverCount { limit: 1 }), (3, Reason::MalformedDataUrl)]);
        assert!(failure.message.contains("`b.png`") && failure.message.contains("image 4"), "{}", failure.message);
        assert_eq!(failure.code.as_deref(), Some("MEDIA_REFERENCE_INVALID"));
        assert_eq!(references_of(Some(&json!([good, good])), 1).unwrap_err().code.as_deref(), Some("MEDIA_TOO_MANY_REFERENCES"));
        assert_eq!(references_of(Some(&json!({"base64": "AAAA"})), 4).unwrap_err().code.as_deref(), Some("MEDIA_REFERENCE_INVALID"), "one object, not a list");
        assert!(references_of(None, 4).unwrap().is_empty());
        assert_eq!(references_of(Some(&json!([good])), 1).unwrap().len(), 1);
    }

    struct Fake {
        gate: tokio::sync::Semaphore,
        fail: bool,
    }

    #[async_trait]
    impl MediaGenerator for Fake {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 1, request_model: None, controls: Value::Null })
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
        async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            (request.progress)(0.5);
            (request.progress)(0.2);
            tokio::select! {
                _ = request.cancel.cancelled() => Err(MediaFailure::new("aborted", "MEDIA_CANCELED")),
                _ = self.gate.acquire() => if self.fail {
                    Err(MediaFailure::new("upstream said no", "UPSTREAM"))
                } else {
                    Ok(GeneratedMedia::single(b"png".to_vec(), "image/png", None, None, None))
                },
            }
        }
    }

    fn jobs(fail: bool, max: usize) -> (tempfile::TempDir, Arc<MediaStore>, Arc<MediaJobs>, Arc<Fake>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let fake = Arc::new(Fake { gate: tokio::sync::Semaphore::new(0), fail });
        let jobs = MediaJobs::new(store.clone(), fake.clone(), Some(max));
        (dir, store, jobs, fake)
    }

    async fn settled(jobs: &MediaJobs, id: &str) -> Value {
        loop {
            let s = jobs.get(id).unwrap();
            if s["status"] != "running" && s["status"] != "queued" {
                return s;
            }
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn request() -> Value {
        json!({"lane": "gemini", "kind": "image", "model": "m", "prompt": " draw ", "boardId": ""})
    }

    #[tokio::test]
    async fn malformed_and_oversized_images_are_refused_before_registering_a_job() {
        let (_d, _s, jobs, _fake) = jobs(false, 4);
        for (data, reason) in
            [("data:image/png,".to_owned(), Reason::MalformedDataUrl), ("A".repeat(MAX_REFERENCE_BYTES.div_ceil(3) * 4 + 4), Reason::TooLarge)]
        {
            let mut input = request();
            input["references"] = json!([{"base64": data, "name": "source.png"}]);
            let mut updates = jobs.subscribe();
            let error = jobs.start(&input).await.unwrap_err();
            assert_eq!(error.refusal.unwrap().blockers[0].reason, reason);
            assert!(jobs.list().is_empty());
            assert!(matches!(updates.try_recv(), Err(broadcast::error::TryRecvError::Empty)));
        }
    }

    #[tokio::test]
    async fn a_registered_job_is_returned_without_waiting_for_storage() {
        let (_d, _s, jobs, _fake) = jobs(false, 4);
        let input = request();
        let mut updates = jobs.subscribe();
        let started = tokio::select! {
            biased;
            result = jobs.start(&input) => result.unwrap(),
            () = std::future::ready(()) => panic!("start yielded after registering the job"),
        };
        let id = started["id"].as_str().unwrap();
        assert_eq!(updates.try_recv().unwrap(), JobEvent::Changed(started.clone()));
        assert_eq!(jobs.cancel(id).await["canceled"], true);
    }

    #[tokio::test]
    async fn a_job_progresses_monotonically_and_stores_its_asset() {
        let (_d, store, jobs, fake) = jobs(false, 4);
        let start = jobs.start(&request()).await.unwrap();
        assert_eq!(start["status"], "running");
        let id = start["id"].as_str().unwrap().to_owned();
        fake.gate.add_permits(1);
        let done = settled(&jobs, &id).await;
        assert_eq!(done["status"], "done");
        assert_eq!(done["progress"], 100);
        assert_eq!(store.list_assets(None, None, None, "").unwrap()["assets"][0]["id"], done["assetId"]);
        assert_eq!(store.get_default(Some(&json!("image"))), json!({ "kind": "image", "lane": "gemini", "model": "m" }));
        assert_eq!(store.get_pins()["image"], Value::Null, "a generation must not create a Settings pin");
    }

    #[tokio::test]
    async fn failures_and_cancels_are_distinct_terminal_states() {
        let (_d, store, jobs, fake) = jobs(true, 4);
        store.set_default(&json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2" })).unwrap();
        let id = jobs.start(&request()).await.unwrap()["id"].as_str().unwrap().to_owned();
        fake.gate.add_permits(1);
        let failed = settled(&jobs, &id).await;
        assert_eq!((failed["status"].as_str(), failed["errorCode"].as_str()), (Some("failed"), Some("UPSTREAM")));
        assert_eq!(store.get_default(Some(&json!("image")))["lane"], "openai-oauth", "a failed generation must not record last-used");

        let id = jobs.start(&request()).await.unwrap()["id"].as_str().unwrap().to_owned();
        assert_eq!(jobs.cancel(&id).await["canceled"], true);
        let canceled = settled(&jobs, &id).await;
        assert_eq!((canceled["status"].as_str(), canceled["error"].as_str()), (Some("canceled"), Some("canceled")));
        assert_eq!(store.get_default(Some(&json!("image")))["lane"], "openai-oauth", "a canceled generation must not record last-used");
        assert_eq!(jobs.cancel(&id).await["canceled"], false);
        assert_eq!(jobs.cancel("unknown").await["canceled"], false);
    }

    #[tokio::test]
    async fn a_full_lane_queues_its_starts_in_order_while_another_lane_runs() {
        let (_d, store, jobs, fake) = jobs(false, 1);
        let mut other_lane = request();
        other_lane["lane"] = json!("xai");
        let mut started = Vec::new();
        for input in [request(), request(), request(), request(), other_lane] {
            started.push(jobs.start(&input).await.unwrap());
        }
        let status: Vec<&str> = started.iter().map(|s| s["status"].as_str().unwrap()).collect();
        assert_eq!(status, ["running", "queued", "queued", "queued", "running"]);
        assert_eq!(started[1]["startedAt"], Value::Null);
        let ids: Vec<String> = started.iter().map(|s| s["id"].as_str().unwrap().to_owned()).collect();

        assert_eq!(jobs.cancel(&ids[3]).await["canceled"], true);
        let left = jobs.get(&ids[3]).unwrap();
        assert_eq!((left["status"].as_str(), left["errorCode"].as_str()), (Some("canceled"), Some("MEDIA_CANCELED")));

        fake.gate.add_permits(1);
        let mut ended = Vec::new();
        for id in [&ids[0], &ids[1], &ids[2], &ids[4]] {
            ended.push(settled(&jobs, id).await);
        }
        assert!(ended.iter().all(|s| s["status"] == "done"), "{ended:?}");
        assert!(ended[1]["startedAt"].as_i64() >= ended[0]["endedAt"].as_i64(), "the second waits for the first: {ended:?}");
        assert!(ended[2]["startedAt"].as_i64() >= ended[1]["endedAt"].as_i64(), "the third waits for the second: {ended:?}");
        assert_eq!(store.list_assets(None, None, None, "").unwrap()["assets"].as_array().unwrap().len(), 4, "the canceled one never ran");
        assert_eq!(jobs.get(&ids[3]).unwrap()["status"], "canceled");
    }

    #[tokio::test]
    async fn a_blank_prompt_registers_no_job() {
        let (_d, _s, jobs, _fake) = jobs(false, 1);
        let mut blank = request();
        blank["prompt"] = json!("  ");
        assert_eq!(jobs.start(&blank).await.unwrap_err().code.as_deref(), Some("MEDIA_PROMPT_REQUIRED"));
        assert!(jobs.list().is_empty());
    }

    /// A generator that answers as scripted at once, and what it was asked.
    struct Scripted {
        outcome: Result<GeneratedMedia, MediaFailure>,
        request_model: Option<String>,
        asked: Mutex<Vec<(String, String, String, String)>>,
    }

    #[async_trait]
    impl MediaGenerator for Scripted {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia {
                kind: kind.into(),
                lane: lane.into(),
                model: model.into(),
                max_references: 1,
                request_model: self.request_model.clone(),
                controls: Value::Null,
            })
        }
        async fn resolve_for(&self, lane: &str, kind: &str, model: &str, account: &str) -> Result<ResolvedMedia, MediaFailure> {
            self.asked.lock().unwrap().push(("resolve".into(), account.into(), String::new(), String::new()));
            self.resolve(lane, kind, model).await
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
        async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            self.asked.lock().unwrap().push(("generate".into(), request.account, request.session_id, request.source_type));
            self.outcome.clone()
        }
    }

    /// (lane, model, pricing model, usage, session, source, account) of every row billed.
    type Billed = (String, String, Option<String>, Option<Value>, String, String, String);

    #[derive(Default)]
    struct Rows(Mutex<Vec<Billed>>);

    #[async_trait]
    impl MediaUsageLedger for Rows {
        async fn record(&self, call: MediaUsageCall<'_>) {
            self.0.lock().unwrap().push((
                call.lane.into(),
                call.model.into(),
                call.pricing_model.map(str::to_owned),
                call.usage.cloned(),
                call.session_id.into(),
                call.source_type.into(),
                call.account.into(),
            ));
        }
    }

    fn billed_jobs(
        outcome: Result<GeneratedMedia, MediaFailure>,
        request_model: Option<&str>,
    ) -> (tempfile::TempDir, Arc<MediaJobs>, Arc<Scripted>, Arc<Rows>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let generator = Arc::new(Scripted { outcome, request_model: request_model.map(str::to_owned), asked: Mutex::new(Vec::new()) });
        let rows = Arc::new(Rows::default());
        let jobs = MediaJobs::with_ledger(store, generator.clone(), Some(4), None, rows.clone());
        (dir, jobs, generator, rows)
    }

    fn image(usage: Option<Value>) -> GeneratedMedia {
        GeneratedMedia::single(b"png".to_vec(), "image/png", None, None, usage)
    }

    #[tokio::test]
    async fn every_result_of_a_bundle_is_kept_with_its_share_of_the_credits() {
        let mut bundle = image(None);
        bundle.outputs.push(MediaOutput::new(b"second".to_vec(), "image/png", None));
        bundle.credits = Some(12);
        let (_d, jobs, _g, _rows) = billed_jobs(Ok(bundle), None);
        let id = jobs.start(&request()).await.unwrap()["id"].as_str().unwrap().to_owned();
        let done = settled(&jobs, &id).await;
        assert_eq!(done["status"], "done");
        let ids = done["assetIds"].as_array().unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(done["assetId"], ids[0]);
        let listed = jobs.store.list_assets(None, None, None, "").unwrap()["assets"].as_array().unwrap().clone();
        for asset_id in ids {
            let asset = listed.iter().find(|asset| asset["id"] == *asset_id).unwrap();
            assert_eq!((asset["jobId"].as_str(), asset["credits"].as_f64()), (Some(id.as_str()), Some(6.0)));
        }
        let order: Vec<_> = ids.iter().map(|asset_id| listed.iter().find(|asset| asset["id"] == *asset_id).unwrap()["outputIndex"].clone()).collect();
        assert_eq!(order, vec![json!(0), json!(1)]);
    }

    #[tokio::test]
    async fn a_generation_is_billed_once_with_who_it_was_for() {
        let usage = json!({"inputTokens": 3, "outputTokens": 9});
        let (_d, jobs, generator, rows) = billed_jobs(Ok(image(Some(usage.clone()))), None);
        let mut input = request();
        input["sessionId"] = json!("sess-1");
        input["sourceType"] = json!("lead");
        input["account"] = json!(" work ");
        let id = jobs.start(&input).await.unwrap()["id"].as_str().unwrap().to_owned();
        assert_eq!(settled(&jobs, &id).await["status"], "done");
        assert_eq!(*rows.0.lock().unwrap(), vec![("gemini".into(), "m".into(), None, Some(usage), "sess-1".into(), "lead".into(), "work".into())]);
        // The account the job is pinned to reaches both the catalog check and the adapter, trimmed.
        assert_eq!(
            *generator.asked.lock().unwrap(),
            vec![
                ("resolve".to_owned(), "work".to_owned(), String::new(), String::new()),
                ("generate".to_owned(), "work".to_owned(), "sess-1".to_owned(), "lead".to_owned())
            ]
        );
    }

    #[tokio::test]
    async fn the_chatgpt_lane_bills_the_model_that_ran_the_tool() {
        let (_d, jobs, _g, rows) = billed_jobs(Ok(image(None)), Some("gpt-5.5"));
        let mut input = request();
        input["lane"] = json!("openai-oauth");
        let id = jobs.start(&input).await.unwrap()["id"].as_str().unwrap().to_owned();
        settled(&jobs, &id).await;
        let rows = rows.0.lock().unwrap();
        assert_eq!(
            (rows[0].0.as_str(), rows[0].2.as_deref(), rows[0].3.clone()),
            ("openai-oauth", Some("gpt-5.5"), None),
            "a result without usage still makes its row"
        );
    }

    #[tokio::test]
    async fn a_failure_is_billed_only_when_the_provider_reported_usage() {
        let usage = json!({"inputTokens": 4});
        let mut failure = MediaFailure::new("no image", "MEDIA_EMPTY_RESULT");
        failure.usage = Some(Box::new(usage.clone()));
        let (_d, jobs, _g, rows) = billed_jobs(Err(failure), None);
        let id = jobs.start(&request()).await.unwrap()["id"].as_str().unwrap().to_owned();
        assert_eq!(settled(&jobs, &id).await["status"], "failed");
        assert_eq!(rows.0.lock().unwrap().len(), 1);
        assert_eq!(rows.0.lock().unwrap()[0].3, Some(usage));

        let (_d, jobs, _g, rows) = billed_jobs(Err(MediaFailure::new("boom", "UPSTREAM")), None);
        let id = jobs.start(&request()).await.unwrap()["id"].as_str().unwrap().to_owned();
        assert_eq!(settled(&jobs, &id).await["status"], "failed");
        assert!(rows.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_result_that_cannot_be_kept_is_still_billed() {
        let mut empty = image(Some(json!({"images": 1})));
        empty.outputs[0].bytes.clear();
        let (_d, jobs, _g, rows) = billed_jobs(Ok(empty), None);
        let id = jobs.start(&request()).await.unwrap()["id"].as_str().unwrap().to_owned();
        let done = settled(&jobs, &id).await;
        assert_eq!(done["errorCode"], "MEDIA_RESULT_TOO_LARGE");
        assert_eq!(rows.0.lock().unwrap().len(), 1);
    }

    /// A generator whose model takes what `controls` names, and the clips each run was given:
    /// (kind, mime, bytes, from the studio).
    struct Clipped {
        controls: Value,
        got: Mutex<Vec<(String, String, Vec<u8>, bool)>>,
    }

    #[async_trait]
    impl MediaGenerator for Clipped {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia {
                kind: kind.into(),
                lane: lane.into(),
                model: model.into(),
                max_references: 1,
                request_model: None,
                controls: self.controls.clone(),
            })
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
        async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            let clips = request.clips.iter().map(|clip| (clip.kind.to_owned(), clip.mime.clone(), clip.bytes.to_vec(), clip.asset.is_some()));
            self.got.lock().unwrap().extend(clips);
            Ok(GeneratedMedia::single(b"mp4".to_vec(), "video/mp4", None, Some(4.0), None))
        }
    }

    #[tokio::test]
    async fn clips_come_from_the_studio_or_a_picked_file_within_what_the_model_takes() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let video = store.save_asset("video", "xai", "m", "p", json!({}), "video/mp4", b"source", Map::new()).unwrap();
        let picture = store.save_asset("image", "xai", "m", "p", json!({}), "image/png", b"png", Map::new()).unwrap();
        let run = |controls: Value| {
            let generator = Arc::new(Clipped { controls, got: Mutex::new(Vec::new()) });
            (MediaJobs::new(store.clone(), generator.clone(), Some(4)), generator)
        };
        let input = |options: Value, clips: Value| json!({"lane": "xai", "kind": "video", "model": "m", "prompt": "make it snow", "options": options, "mediaReferences": clips});
        let from_studio = json!([{"assetId": video["id"]}]);

        let (jobs, generator) = run(json!({"videoOperations": ["edit", "extend"], "maxAudioReferences": 1}));
        let id = jobs.start(&input(json!({"videoOperation": "edit"}), from_studio.clone())).await.unwrap()["id"].as_str().unwrap().to_owned();
        assert_eq!(settled(&jobs, &id).await["status"], "done");
        let picked = json!([{"base64": base64::engine::general_purpose::STANDARD.encode(b"RIFF"), "mime": "Audio/WAV", "name": "voice.wav"}]);
        let id = jobs.start(&input(json!({}), picked)).await.unwrap()["id"].as_str().unwrap().to_owned();
        assert_eq!(settled(&jobs, &id).await["status"], "done");
        assert_eq!(
            *generator.got.lock().unwrap(),
            vec![("video".to_owned(), "video/mp4".to_owned(), b"source".to_vec(), true), ("audio".to_owned(), "audio/wav".to_owned(), b"RIFF".to_vec(), false)]
        );

        let twice = json!([{"assetId": video["id"]}, {"assetId": video["id"]}]);
        let refused = [
            (input(json!({"videoOperation": "edit"}), twice), "A video edit works from exactly one video."),
            (input(json!({}), from_studio.clone()), "m takes no video references; remove them and try again."),
            (input(json!({}), json!([{"assetId": "gone"}])), "Nothing was sent. Clip 1 is no longer in the studio."),
            (input(json!({}), json!([{"assetId": picture["id"]}])), "Nothing was sent. Clip 1 is not a video or an audio clip."),
            (input(json!({}), json!([{"base64": "AAAA", "mime": "text/plain"}])), "Nothing was sent. Clip 1 is not a video or an audio file."),
            (input(json!({}), json!({"assetId": video["id"]})), "Nothing was sent. The clips must be given as a list. Fix it and try again."),
        ];
        for (request, message) in refused {
            assert_eq!(jobs.start(&request).await.unwrap_err().message, message);
        }
        let (other, _) = run(Value::Null);
        assert_eq!(other.start(&input(json!({"videoOperation": "extend"}), from_studio)).await.unwrap_err().message, "m cannot extend a video.");
    }

    #[tokio::test]
    async fn failure_resets_at_prompt_limit_and_job_asset_link_are_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let mut limit_err = MediaFailure::new("limit hit", "MEDIA_USAGE_LIMIT");
        limit_err.resets_at = Some("2026-11-26T03:36:00.000Z".into());
        let generator = Arc::new(Scripted { outcome: Err(limit_err), request_model: None, asked: Mutex::new(Vec::new()) });
        let jobs = MediaJobs::new(store.clone(), generator, Some(4));

        let mut too_long = request();
        too_long["prompt"] = json!("a".repeat(MAX_PROMPT_CHARS + 1));
        let err = jobs.start(&too_long).await.unwrap_err();
        assert_eq!(err.code.as_deref(), Some("MEDIA_PROMPT_TOO_LONG"));
        assert!(err.message.contains("8000"), "{}", err.message);

        let id = jobs.start(&request()).await.unwrap()["id"].as_str().unwrap().to_owned();
        let failed = settled(&jobs, &id).await;
        assert_eq!(failed["errorCode"], "MEDIA_USAGE_LIMIT");
        assert_eq!(failed["resetsAt"], "2026-11-26T03:36:00.000Z");

        let ok_gen = Arc::new(Scripted {
            outcome: Ok(GeneratedMedia::single(b"png".to_vec(), "image/png", Some("refined draw".into()), None, None)),
            request_model: None,
            asked: Mutex::new(Vec::new()),
        });
        let ok_jobs = MediaJobs::new(store.clone(), ok_gen, Some(4));
        let job_id = ok_jobs.start(&request()).await.unwrap()["id"].as_str().unwrap().to_owned();
        let done = settled(&ok_jobs, &job_id).await;
        assert_eq!(done["status"], "done");
        assert_eq!(done["revisedPrompt"], "refined draw");
        let asset_id = done["assetId"].as_str().unwrap();
        let by_job = store.find_asset_by_job_or_id(&job_id).unwrap().unwrap();
        let by_id = store.find_asset_by_job_or_id(asset_id).unwrap().unwrap();
        assert_eq!(by_job["id"], asset_id);
        assert_eq!(by_id["jobId"], job_id);
    }

    /// The attachment store as a job's pictures meet it: every inline picture accepted under its digest.
    struct Vault;

    #[async_trait]
    impl mixdog_core_api::domain::image_supply::ImageSupply for Vault {
        async fn inline(&self, base64: &str) -> Result<mixdog_image_egress::Manifest, mixdog_core_api::domain::image_supply::SupplyError> {
            use base64::Engine as _;
            use sha2::Digest as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(base64)
                .map_err(|_| mixdog_core_api::domain::image_supply::SupplyError::NotAnImage("not base64".into()))?;
            Ok(mixdog_image_egress::Manifest {
                validator_version: 1,
                original: sha2::Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect(),
                name: String::new(),
                encoded_len: bytes.len() as u64,
                outcome: mixdog_image_egress::Outcome::Accepted { kind: mixdog_image_egress::ImageKind::Jpeg, width: 1, height: 1, frames: 1, rendition: None },
            })
        }
        async fn stored(&self, _: &str) -> Result<mixdog_image_egress::Manifest, mixdog_core_api::domain::image_supply::SupplyError> {
            Err(mixdog_core_api::domain::image_supply::SupplyError::Missing)
        }
        async fn bytes(
            &self,
            _: &mixdog_image_egress::Manifest,
            _: mixdog_image_egress::Choice,
        ) -> Result<Arc<[u8]>, mixdog_core_api::domain::image_supply::SupplyError> {
            Err(mixdog_core_api::domain::image_supply::SupplyError::Missing)
        }
    }

    fn png_of(width: u32, height: u32, paint: impl Fn(u32) -> [u8; 4]) -> Vec<u8> {
        let picture = image::RgbaImage::from_fn(width, height, |x, _| image::Rgba(paint(x)));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(picture).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    /// A model that takes four pictures in two aspect ratios, paints everything blue, and keeps what it was asked.
    struct Painter {
        asked: Mutex<Vec<(String, Value, usize)>>,
    }

    #[async_trait]
    impl MediaGenerator for Painter {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia {
                kind: kind.into(),
                lane: lane.into(),
                model: model.into(),
                max_references: 4,
                request_model: None,
                controls: json!({ "aspectRatio": ["1:1", "16:9"], "maxReferences": 4 }),
            })
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
        async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            self.asked.lock().unwrap().push((request.prompt, request.options, request.references.len()));
            Ok(GeneratedMedia::single(png_of(32, 32, |_| [0, 0, 255, 255]), "image/png", None, None, None))
        }
    }

    #[tokio::test]
    async fn an_area_edit_keeps_the_picture_outside_the_painted_area_and_is_refused_where_the_model_cannot_edit() {
        use base64::Engine as _;
        mixdog_core_api::domain::image_supply::install(Arc::new(Vault));
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let painter = Arc::new(Painter { asked: Mutex::new(Vec::new()) });
        let jobs = MediaJobs::new(store.clone(), painter.clone(), Some(4));
        let red = png_of(64, 64, |_| [255, 0, 0, 255]);
        let source = store.save_asset("image", "gemini", "m", "a red square", json!({}), "image/png", &red, Map::new()).unwrap();
        let left_half = png_of(64, 64, |x| if x < 32 { [255, 255, 255, 255] } else { [0, 0, 0, 0] });
        let edit = json!({
            "id": "area", "assetId": source["id"], "instruction": "make it blue",
            "mask": base64::engine::general_purpose::STANDARD.encode(&left_half),
        });
        let input = json!({ "lane": "gemini", "kind": "image", "model": "m", "prompt": "a red square", "edit": edit });
        let started = jobs.start(&input).await.unwrap();
        assert_eq!(started["edit"], "area");
        let done = settled(&jobs, started["id"].as_str().unwrap()).await;
        assert_eq!(done["status"], "done", "{done}");
        let (ask, options, pictures) = painter.asked.lock().unwrap()[0].clone();
        assert!(ask.contains("make it blue"), "{ask}");
        assert_eq!((options, pictures), (json!({ "aspectRatio": "1:1" }), 2), "the picture and its highlighted copy, framed like it");

        let (saved, bytes) = store.read_original(done["assetId"].as_str().unwrap(), u64::MAX).unwrap().unwrap();
        assert_eq!(saved["prompt"], "a red square");
        assert_eq!(saved["edit"], json!({ "id": "area", "assetId": source["id"], "instruction": "make it blue" }));
        let picture = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(picture.dimensions(), (64, 64));
        assert_eq!(picture.get_pixel(10, 30), &image::Rgba([0, 0, 255, 255]), "painted, so the model's");
        assert_eq!(picture.get_pixel(54, 30), &image::Rgba([255, 0, 0, 255]), "not painted, so as it was");

        let mut cutout = input.clone();
        cutout["edit"] = json!({ "id": "cutout", "assetId": source["id"] });
        assert_eq!(jobs.start(&cutout).await.unwrap_err().code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"), "this model has no transparent background");
    }

    #[tokio::test]
    async fn saved_assets_record_reference_and_clip_counts_for_non_edit_runs() {
        use base64::Engine as _;
        mixdog_core_api::domain::image_supply::install(Arc::new(Vault));
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let painter = Arc::new(Painter { asked: Mutex::new(Vec::new()) });
        let jobs = MediaJobs::new(store.clone(), painter, Some(4));

        // Text-only run omits both counts (matches pre-change assets).
        let text_only = jobs.start(&json!({ "lane": "gemini", "kind": "image", "model": "m", "prompt": "a tree" })).await.unwrap();
        let done = settled(&jobs, text_only["id"].as_str().unwrap()).await;
        let saved = store.find_asset_by_job_or_id(done["assetId"].as_str().unwrap()).unwrap().unwrap();
        assert!(saved.get("referenceCount").is_none());
        assert!(saved.get("clipCount").is_none());

        // Run with two reference pictures records referenceCount: 2 and omits clipCount.
        let pic = base64::engine::general_purpose::STANDARD.encode(png_of(8, 8, |_| [255, 0, 0, 255]));
        let with_refs = jobs
            .start(&json!({
                "lane": "gemini",
                "kind": "image",
                "model": "m",
                "prompt": "merge these",
                "references": [
                    { "base64": pic, "mime": "image/png" },
                    { "base64": pic, "mime": "image/png" }
                ]
            }))
            .await
            .unwrap();
        let done = settled(&jobs, with_refs["id"].as_str().unwrap()).await;
        let saved = store.find_asset_by_job_or_id(done["assetId"].as_str().unwrap()).unwrap().unwrap();
        assert_eq!(saved["referenceCount"], 2);
        assert!(saved.get("clipCount").is_none());

        // Run with clips records clipCount and omits referenceCount.
        let clip_gen = Arc::new(Clipped { controls: json!({ "maxAudioReferences": 2 }), got: Mutex::new(Vec::new()) });
        let clip_jobs = MediaJobs::new(store.clone(), clip_gen, Some(4));
        let audio = base64::engine::general_purpose::STANDARD.encode(b"RIFF");
        let with_clips = clip_jobs
            .start(&json!({
                "lane": "xai",
                "kind": "video",
                "model": "m",
                "prompt": "dance to beat",
                "mediaReferences": [
                    { "base64": audio, "mime": "audio/wav", "name": "a.wav" },
                    { "base64": audio, "mime": "audio/wav", "name": "b.wav" }
                ]
            }))
            .await
            .unwrap();
        let done = settled(&clip_jobs, with_clips["id"].as_str().unwrap()).await;
        let saved = store.find_asset_by_job_or_id(done["assetId"].as_str().unwrap()).unwrap().unwrap();
        assert!(saved.get("referenceCount").is_none());
        assert_eq!(saved["clipCount"], 2);

        // An image edit prepares synthetic reference pictures internally; it must not record referenceCount.
        let source = store.save_asset("image", "gemini", "m", "red", json!({}), "image/png", &png_of(32, 32, |_| [255, 0, 0, 255]), Map::new()).unwrap();
        let edited = jobs
            .start(&json!({
                "lane": "gemini",
                "kind": "image",
                "model": "m",
                "prompt": "red",
                "edit": { "id": "retouch", "assetId": source["id"], "instruction": "make it brighter" }
            }))
            .await
            .unwrap();
        let done = settled(&jobs, edited["id"].as_str().unwrap()).await;
        let saved = store.find_asset_by_job_or_id(done["assetId"].as_str().unwrap()).unwrap().unwrap();
        assert!(saved.get("referenceCount").is_none());
        assert!(saved.get("clipCount").is_none());
    }

    #[tokio::test]
    async fn a_direct_start_refuses_a_choice_the_model_does_not_offer() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let rows = ["gemini-nano-banana-3", "gemini-nano-banana-2.1"]
            .map(|id| json!({"name": format!("models/{id}"), "supportedGenerationMethods": ["generateContent"]}));
        let jobs_for = |lane: &str, model: &str| {
            let projected = super::super::catalog::project_media_models(lane, &rows);
            let controls = projected.image.into_iter().find(|m| m.id == model).unwrap().controls;
            MediaJobs::new(store.clone(), Arc::new(Clipped { controls, got: Mutex::new(Vec::new()) }), Some(4))
        };
        let ask = |lane: &str, model: &str| json!({"lane": lane, "kind": "image", "model": model, "prompt": "an apple", "options": {"aspectRatio": "1:1", "background": "transparent"}});
        for (lane, model) in [("antigravity-oauth", "gemini-nano-banana-3"), ("gemini", "gemini-nano-banana-2.1")] {
            let jobs = jobs_for(lane, model);
            let refusal = jobs.start(&ask(lane, model)).await.unwrap_err();
            assert_eq!(refusal.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"), "{lane} {model}");
            assert!(jobs.list().is_empty(), "nothing starts on {lane} {model}");
        }
        let jobs = jobs_for("gemini", "gemini-nano-banana-3");
        let id = jobs.start(&ask("gemini", "gemini-nano-banana-3")).await.unwrap()["id"].as_str().unwrap().to_owned();
        settled(&jobs, &id).await;
    }

    #[tokio::test]
    async fn start_creates_visible_cancellable_job_without_pre_pricing_and_price_strips_internal_options() {
        struct NoPrePriceGen {
            price_calls: std::sync::atomic::AtomicUsize,
            seen_price_options: Mutex<Vec<Value>>,
            gate: Arc<tokio::sync::Notify>,
            fail_over_limit: std::sync::atomic::AtomicBool,
        }
        #[async_trait]
        impl MediaGenerator for NoPrePriceGen {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 1, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                self.gate.notify_one();
                if self.fail_over_limit.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(MediaFailure::new("over credit limit", "MEDIA_CREDIT_LIMIT"));
                }
                req.cancel.cancelled().await;
                Err(MediaFailure::new("canceled", "MEDIA_CANCELED"))
            }
            async fn price(&self, req: PriceRequest) -> Result<Option<i64>, MediaFailure> {
                self.price_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.seen_price_options.lock().unwrap().push(req.options);
                Err(MediaFailure::new("deferred", dreamina::MEDIA_PRICE_DEFERRED))
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let gate = Arc::new(tokio::sync::Notify::new());
        let generator = Arc::new(NoPrePriceGen {
            price_calls: std::sync::atomic::AtomicUsize::new(0),
            seen_price_options: Mutex::default(),
            gate: gate.clone(),
            fail_over_limit: std::sync::atomic::AtomicBool::new(false),
        });
        let jobs = MediaJobs::new(store, generator.clone(), Some(1));

        // Preview price maps MEDIA_PRICE_DEFERRED to { credits: null } and strips internal options.
        let mut flagged = json!({ "lane": "dreamina", "kind": "image", "model": "m", "prompt": "cat", "options": {} });
        flagged["options"][dreamina::JOB_ID_OPTION] = json!("spoofed-id");
        flagged["options"][dreamina::RESUME_OPTION] = json!({ "submitId": "spoofed" });
        assert_eq!(jobs.price(&flagged).await.unwrap(), json!({ "credits": null }));
        let seen = generator.seen_price_options.lock().unwrap().pop().unwrap();
        assert!(seen.get(dreamina::JOB_ID_OPTION).is_none() && seen.get(dreamina::RESUME_OPTION).is_none(), "{seen}");
        assert_eq!(generator.price_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // start() never calls generator.price(); it creates a visible, cancellable job immediately.
        let started = jobs.start(&json!({ "lane": "dreamina", "kind": "image", "model": "m", "prompt": "cat" })).await.unwrap();
        assert_eq!(generator.price_calls.load(std::sync::atomic::Ordering::SeqCst), 1, "start() must not pre-price");
        let id = started["id"].as_str().unwrap();
        assert_eq!(jobs.list().len(), 1);
        gate.notified().await;
        assert_eq!(jobs.cancel(id).await, json!({ "id": id, "canceled": true }));
        let canceled = settled(&jobs, id).await;
        assert_eq!(canceled["status"], "canceled");

        // Over-limit refusal happens inside the visible job as MEDIA_CREDIT_LIMIT.
        generator.fail_over_limit.store(true, std::sync::atomic::Ordering::SeqCst);
        let started2 = jobs.start(&json!({ "lane": "dreamina", "kind": "image", "model": "m", "prompt": "cat" })).await.unwrap();
        assert_eq!(generator.price_calls.load(std::sync::atomic::Ordering::SeqCst), 1, "over-limit check runs inside generate, not price");
        let failed = settled(&jobs, started2["id"].as_str().unwrap()).await;
        assert_eq!(failed["status"], "failed");
        assert_eq!(failed["errorCode"], "MEDIA_CREDIT_LIMIT");
    }

    #[tokio::test]
    async fn cancel_reports_already_submitted_once_submitted_flag_is_set() {
        struct SubmittingGen {
            reached_before: Arc<tokio::sync::Notify>,
            proceed: Arc<tokio::sync::Notify>,
            reached_after: Arc<tokio::sync::Notify>,
        }
        #[async_trait]
        impl MediaGenerator for SubmittingGen {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                let job_id = req.options[dreamina::JOB_ID_OPTION].as_str().unwrap().to_owned();
                self.reached_before.notify_one();
                self.proceed.notified().await;
                assert!(dreamina::try_mark_submitted_for_test(&job_id));
                self.reached_after.notify_one();
                req.cancel.cancelled().await;
                Err(MediaFailure::new("already submitted", dreamina::MEDIA_ALREADY_SUBMITTED))
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let reached_before = Arc::new(tokio::sync::Notify::new());
        let proceed = Arc::new(tokio::sync::Notify::new());
        let reached_after = Arc::new(tokio::sync::Notify::new());
        let jobs = MediaJobs::new(
            store,
            Arc::new(SubmittingGen { reached_before: reached_before.clone(), proceed: proceed.clone(), reached_after: reached_after.clone() }),
            Some(1),
        );
        let started = jobs.start(&json!({ "lane": "dreamina", "kind": "image", "model": "m", "prompt": "cat" })).await.unwrap();
        let id = started["id"].as_str().unwrap();
        reached_before.notified().await;
        assert!(jobs.get(id).unwrap().get("submitted").is_none(), "submitted must not be set before submission");
        proceed.notify_one();
        reached_after.notified().await;
        assert_eq!(jobs.get(id).unwrap()["submitted"], json!(true));
        assert_eq!(jobs.cancel(id).await, json!({ "id": id, "canceled": false, "alreadySubmitted": true }));
        let done = settled(&jobs, id).await;
        assert_eq!(done["status"], "failed");
        assert_eq!(done["errorCode"], dreamina::MEDIA_ALREADY_SUBMITTED);
        assert_eq!(jobs.cancel(id).await, json!({ "id": id, "canceled": false, "alreadySubmitted": true }));
    }

    #[tokio::test]
    async fn post_submit_failure_after_cancel_stays_failed_instead_of_canceled() {
        struct PostSubmitFailGen {
            submitted: Arc<tokio::sync::Notify>,
        }
        #[async_trait]
        impl MediaGenerator for PostSubmitFailGen {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                let job_id = req.options[dreamina::JOB_ID_OPTION].as_str().unwrap().to_owned();
                assert!(dreamina::try_mark_submitted_for_test(&job_id));
                self.submitted.notify_one();
                req.cancel.cancelled().await;
                Err(MediaFailure::new("Dreamina could not download the result: timeout", "MEDIA_UPSTREAM_FAILED"))
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let submitted = Arc::new(tokio::sync::Notify::new());
        let jobs = MediaJobs::new(store, Arc::new(PostSubmitFailGen { submitted: submitted.clone() }), Some(1));
        let started = jobs.start(&json!({ "lane": "dreamina", "kind": "image", "model": "m", "prompt": "cat" })).await.unwrap();
        let id = started["id"].as_str().unwrap();
        submitted.notified().await;
        assert_eq!(jobs.cancel(id).await, json!({ "id": id, "canceled": false, "alreadySubmitted": true }));
        let done = settled(&jobs, id).await;
        assert_eq!(done["status"], "failed", "post-submit failure after cancel must stay failed: {done}");
        assert_eq!(done["errorCode"], "MEDIA_UPSTREAM_FAILED");
        assert_eq!(done["error"], "Dreamina could not download the result: timeout");
    }

    #[tokio::test]
    async fn paid_submission_cancel_is_failed_and_error_is_redacted() {
        /// Holds the run until it is canceled, then answers as Dreamina does once it took a paid submission.
        struct SubmittedGen(Arc<tokio::sync::Notify>);
        #[async_trait]
        impl MediaGenerator for SubmittedGen {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                self.0.notify_one();
                req.cancel.cancelled().await;
                Err(MediaFailure::new(
                    "already submitted --credit-token=tok_secret_123 https://dreamina.example/auth/device?code=ZZZ",
                    dreamina::MEDIA_ALREADY_SUBMITTED,
                ))
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let submitted = Arc::new(tokio::sync::Notify::new());
        let jobs = MediaJobs::new(store, Arc::new(SubmittedGen(submitted.clone())), Some(1));
        let started = jobs.start(&json!({ "lane": "dreamina", "kind": "image", "model": "m", "prompt": "cat" })).await.unwrap();
        let id = started["id"].as_str().unwrap();
        submitted.notified().await;
        jobs.cancel(id).await;
        let done = settled(&jobs, id).await;
        assert_eq!(done["status"], "failed", "paid submission must not be reported as canceled: {done}");
        assert_eq!(done["errorCode"], dreamina::MEDIA_ALREADY_SUBMITTED);
        let err_text = done["error"].as_str().unwrap();
        assert!(!err_text.contains("tok_secret_123") && !err_text.contains("ZZZ"), "error must be redacted: {err_text}");
    }

    #[tokio::test]
    async fn partial_batch_save_keeps_and_reports_saved_asset_ids() {
        struct TwoOutputs;
        #[async_trait]
        impl MediaGenerator for TwoOutputs {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, _req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                // Output 1 is valid; output 2 has an unsupported/bad mime or triggers save failure only if store fails.
                Ok(GeneratedMedia {
                    outputs: vec![MediaOutput::new(vec![1, 2, 3], "image/png", None), MediaOutput::new(vec![4, 5, 6], "image/png", None)],
                    revised_prompt: None,
                    usage: None,
                    credits: Some(12),
                    warning: None,
                })
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        // Force asset #2 to fail by pre-creating a directory at its original file path using deterministic IDs.
        let seq = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let next_id = {
            let seq = seq.clone();
            Arc::new(move || {
                let n = seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                format!("id-{n}")
            })
        };
        let marks = super::super::store::Marks { now: Arc::new(|| 1_000), id: next_id };
        let store = Arc::new(MediaStore::with_marks(dir.path(), mixdog_rt::testing::tokens().durability_io, marks));
        // id-0 = job id, id-1 = first asset (succeeds), id-2 = second asset (blocked by non-empty dir at target file path).
        let date = mixdog_js::time::local_fields(1_000.0).unwrap();
        let date_dir = format!("{}-{:02}-{:02}", date.year, date.month, date.day);
        let blocker = dir.path().join("media/assets/images/dreamina/m").join(date_dir).join("id-2.png");
        std::fs::create_dir_all(&blocker).unwrap();
        std::fs::write(blocker.join("keep"), b"block").unwrap();

        let jobs = MediaJobs::new(store.clone(), Arc::new(TwoOutputs), Some(1));
        let started = jobs.start(&json!({ "lane": "dreamina", "kind": "image", "model": "m", "prompt": "two cats" })).await.unwrap();
        let done = settled(&jobs, started["id"].as_str().unwrap()).await;
        assert_eq!(done["status"], "failed", "{done}");
        assert_eq!(done["assetId"], "id-1", "saved assetId must be preserved: {done}");
        assert_eq!(done["assetIds"], json!(["id-1"]), "saved assetIds must be reported: {done}");
        assert!(store.find_asset_by_job_or_id("id-1").unwrap().is_some());
    }

    #[tokio::test]
    async fn job_events_publish_queued_before_running_in_table_mutation_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let fake = Arc::new(Fake { gate: tokio::sync::Semaphore::new(0), fail: false });
        let jobs = MediaJobs::new(store, fake.clone(), Some(1));
        let mut rx = jobs.subscribe();
        let first = jobs.start(&json!({ "lane": "xai", "kind": "image", "model": "m", "prompt": "first" })).await.unwrap();
        let second = jobs.start(&json!({ "lane": "xai", "kind": "image", "model": "m", "prompt": "second" })).await.unwrap();
        let second_id = second["id"].as_str().unwrap().to_owned();
        assert_eq!(second["status"], "queued");
        fake.gate.add_permits(2);
        let _ = settled(&jobs, first["id"].as_str().unwrap()).await;
        let _ = settled(&jobs, &second_id).await;
        drop(gate);
        let mut statuses = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let JobEvent::Changed(snap) = ev
                && snap["id"] == second_id
            {
                statuses.push(snap["status"].as_str().unwrap().to_owned());
            }
        }
        let queued_pos = statuses.iter().position(|s| s == "queued").expect("queued event");
        let running_pos = statuses.iter().position(|s| s == "running").expect("running event");
        assert!(queued_pos < running_pos, "queued must precede running in broadcast order: {statuses:?}");
    }

    #[tokio::test]
    async fn agent_tool_runs_update_last_used_without_changing_settings_pin() {
        let (_d, store, jobs, fake) = jobs(false, 4);
        store.set_default(&json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2" })).unwrap();
        store.set_pin(&json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2" })).unwrap();

        let started = jobs.start_for_tool(&json!({ "lane": "xai", "kind": "image", "model": "grok-imagine-image", "prompt": "cat" })).await.unwrap();
        fake.gate.add_permits(1);
        assert_eq!(settled(&jobs, started["id"].as_str().unwrap()).await["status"], "done");
        assert_eq!(
            store.get_default(Some(&json!("image"))),
            json!({ "kind": "image", "lane": "xai", "model": "grok-imagine-image" }),
            "a completed agent generation updates last-used"
        );
        assert_eq!(
            store.get_pins()["image"],
            json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2", "account": "" }),
            "an explicit Settings pin stays fixed across generations"
        );

        let with_session =
            jobs.start(&json!({ "lane": "xai", "kind": "video", "model": "grok-imagine-video", "prompt": "cat", "sessionId": "sess-1" })).await.unwrap();
        fake.gate.add_permits(1);
        assert_eq!(settled(&jobs, with_session["id"].as_str().unwrap()).await["status"], "done");
        assert_eq!(
            store.get_default(Some(&json!("video"))),
            json!({ "kind": "video", "lane": "xai", "model": "grok-imagine-video" }),
            "a completed session generation records last-used for that kind"
        );
        assert!(store.get_pins()["video"].is_null(), "recording last-used never creates a Settings pin");
    }

    #[tokio::test]
    async fn unattended_tool_run_does_not_record_last_used_and_attended_run_records_account() {
        let (_d, store, jobs, fake) = jobs(false, 4);
        let unattended = jobs
            .start_for_tool(&json!({
                "lane": "xai",
                "kind": "image",
                "model": "grok-imagine-image",
                "prompt": "scheduled report banner",
                "recordLastUsed": false,
            }))
            .await
            .unwrap();
        fake.gate.add_permits(1);
        assert_eq!(settled(&jobs, unattended["id"].as_str().unwrap()).await["status"], "done");
        assert!(store.get_default(Some(&json!("image"))).is_null(), "unattended generation must not populate last-used");

        let attended = jobs
            .start_for_tool(&json!({
                "lane": "openai-oauth",
                "kind": "image",
                "model": "gpt-image-2",
                "account": "acct-work",
                "prompt": "user requested icon",
                "recordLastUsed": true,
            }))
            .await
            .unwrap();
        fake.gate.add_permits(1);
        assert_eq!(settled(&jobs, attended["id"].as_str().unwrap()).await["status"], "done");
        assert_eq!(
            store.get_default(Some(&json!("image"))),
            json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2", "account": "acct-work" }),
            "attended generation records last-used with its account"
        );

        let unattended_after = jobs
            .start_for_tool(&json!({
                "lane": "xai",
                "kind": "image",
                "model": "grok-imagine-image",
                "prompt": "another scheduled run",
                "recordLastUsed": false,
            }))
            .await
            .unwrap();
        fake.gate.add_permits(1);
        assert_eq!(settled(&jobs, unattended_after["id"].as_str().unwrap()).await["status"], "done");
        assert_eq!(
            store.get_default(Some(&json!("image"))),
            json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2", "account": "acct-work" }),
            "unattended generation must not overwrite an existing last-used"
        );
    }

    #[tokio::test]
    async fn out_of_order_generations_record_the_last_one_that_finishes() {
        struct GatedGen {
            entered_a: Arc<tokio::sync::Notify>,
            release_a: Arc<tokio::sync::Notify>,
            entered_b: Arc<tokio::sync::Notify>,
            release_b: Arc<tokio::sync::Notify>,
        }
        #[async_trait]
        impl MediaGenerator for GatedGen {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                if req.resolved.model == "model-a" {
                    self.entered_a.notify_one();
                    self.release_a.notified().await;
                } else {
                    self.entered_b.notify_one();
                    self.release_b.notified().await;
                }
                Ok(GeneratedMedia::single(b"\x89PNG\r\n\x1a\nPNG".to_vec(), "image/png", None, None, None))
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let entered_a = Arc::new(tokio::sync::Notify::new());
        let release_a = Arc::new(tokio::sync::Notify::new());
        let entered_b = Arc::new(tokio::sync::Notify::new());
        let release_b = Arc::new(tokio::sync::Notify::new());
        let jobs = MediaJobs::new(
            store.clone(),
            Arc::new(GatedGen { entered_a: entered_a.clone(), release_a: release_a.clone(), entered_b: entered_b.clone(), release_b: release_b.clone() }),
            Some(4),
        );

        let job_a = jobs.start(&json!({ "lane": "openai-oauth", "kind": "image", "model": "model-a", "prompt": "first started" })).await.unwrap();
        entered_a.notified().await;
        let job_b = jobs.start(&json!({ "lane": "xai", "kind": "image", "model": "model-b", "prompt": "second started" })).await.unwrap();
        entered_b.notified().await;

        // Job B finishes first, then job A finishes second: last finished (A) wins.
        release_b.notify_one();
        assert_eq!(settled(&jobs, job_b["id"].as_str().unwrap()).await["status"], "done");
        assert_eq!(store.get_default(Some(&json!("image"))), json!({ "kind": "image", "lane": "xai", "model": "model-b" }));

        release_a.notify_one();
        assert_eq!(settled(&jobs, job_a["id"].as_str().unwrap()).await["status"], "done");
        assert_eq!(
            store.get_default(Some(&json!("image"))),
            json!({ "kind": "image", "lane": "openai-oauth", "model": "model-a" }),
            "out-of-order completion records the generation that finished last"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn price_resolve_and_quote_budgets_are_explicitly_bounded() {
        struct TimedPriceGen {
            resolve_delay: Mutex<Duration>,
            price_delay: Mutex<Duration>,
        }
        #[async_trait]
        impl MediaGenerator for TimedPriceGen {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                let delay = *self.resolve_delay.lock().unwrap();
                tokio::time::sleep(delay).await;
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, _: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                unreachable!("price test never generates")
            }
            async fn price(&self, _: PriceRequest) -> Result<Option<i64>, MediaFailure> {
                let delay = *self.price_delay.lock().unwrap();
                tokio::time::sleep(delay).await;
                Ok(Some(15))
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let generator = Arc::new(TimedPriceGen { resolve_delay: Mutex::new(Duration::from_secs(20)), price_delay: Mutex::new(Duration::from_secs(20)) });
        let jobs = MediaJobs::new(store, generator.clone(), Some(1));
        let req = json!({ "lane": "dreamina", "kind": "image", "model": "seedream_4.5", "prompt": "cat", "options": {} });

        // 20s resolve + 20s quote = 40s total (each within its 25s phase budget) succeeds.
        assert_eq!(jobs.price(&req).await.unwrap(), json!({ "credits": 15 }));

        // A stalled generator.price() is bounded by dreamina::PRICE_BUDGET (25s) with MEDIA_PRICE_TIMEOUT.
        *generator.resolve_delay.lock().unwrap() = Duration::ZERO;
        *generator.price_delay.lock().unwrap() = dreamina::PRICE_BUDGET + Duration::from_secs(5);
        let err = jobs.price(&req).await.unwrap_err();
        assert_eq!(err.code.as_deref(), Some(dreamina::MEDIA_PRICE_TIMEOUT));

        // A stalled resolve() is bounded by PRICE_RESOLVE_TIMEOUT (25s) with MEDIA_PRICE_TIMEOUT.
        *generator.resolve_delay.lock().unwrap() = PRICE_RESOLVE_TIMEOUT + Duration::from_secs(5);
        *generator.price_delay.lock().unwrap() = Duration::ZERO;
        let err = jobs.price(&req).await.unwrap_err();
        assert_eq!(err.code.as_deref(), Some(dreamina::MEDIA_PRICE_TIMEOUT));
    }

    /// What the provider answers a send, call by call; past the script every send is accepted.
    enum Answer {
        Refuse(&'static str, Option<ProviderWait>),
        /// Refused after the provider reported usage for the request.
        Billed(&'static str, ProviderWait),
        /// Accepted, answered once the semaphore gives a permit: a request in flight until then.
        After(Arc<tokio::sync::Semaphore>),
    }

    struct Limited {
        script: Mutex<std::collections::VecDeque<Answer>>,
        calls: Mutex<Vec<Instant>>,
    }

    impl Limited {
        fn new(script: Vec<Answer>) -> Arc<Self> {
            Arc::new(Self { script: Mutex::new(script.into()), calls: Mutex::default() })
        }

        fn calls(&self) -> Vec<Instant> {
            self.calls.lock().unwrap().clone()
        }
    }

    const RESETS: &str = "2026-12-11T02:00:30.000Z";
    const SAID: Duration = Duration::from_secs(30);

    #[async_trait]
    impl MediaGenerator for Limited {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 1, request_model: None, controls: Value::Null })
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
        async fn generate(&self, _request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            self.calls.lock().unwrap().push(Instant::now());
            let answer = self.script.lock().unwrap().pop_front();
            match answer {
                Some(Answer::Refuse(code, wait)) => {
                    let mut failure = MediaFailure::new(format!("refused by the provider ({code})"), code);
                    failure.wait = wait;
                    failure.resets_at = Some(RESETS.into());
                    Err(failure)
                }
                Some(Answer::Billed(code, wait)) => {
                    let mut failure = MediaFailure::new(format!("refused by the provider ({code})"), code);
                    failure.wait = Some(wait);
                    failure.usage = Some(Box::new(json!({ "promptTokenCount": 12 })));
                    Err(failure)
                }
                Some(Answer::After(running)) => {
                    let _ = running.acquire().await;
                    Ok(image(None))
                }
                None => Ok(image(None)),
            }
        }
    }

    fn limited(script: Vec<Answer>) -> (tempfile::TempDir, Arc<MediaStore>, Arc<MediaJobs>, Arc<Limited>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let provider = Limited::new(script);
        let jobs = MediaJobs::new(store.clone(), provider.clone(), Some(4));
        (dir, store, jobs, provider)
    }

    async fn start_id(jobs: &Arc<MediaJobs>, input: &Value) -> String {
        jobs.start(input).await.unwrap()["id"].as_str().unwrap().to_owned()
    }

    /// The job's snapshot once it waits for its provider's limit.
    async fn held(jobs: &MediaJobs, id: &str) -> Value {
        loop {
            let s = jobs.get(id).unwrap();
            if s.get("waitingFor").is_some() {
                return s;
            }
            assert!(matches!(s["status"].as_str(), Some("running" | "queued")), "settled instead of waiting: {s}");
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_stating_a_short_wait_holds_the_job_and_sends_it_when_the_wait_ends() {
        let (_d, _s, jobs, provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let id = start_id(&jobs, &request()).await;
        let waiting = held(&jobs, &id).await;
        assert_eq!((waiting["status"].as_str(), waiting["waitingFor"].as_str()), (Some("queued"), Some("providerLimit")));
        let until = chrono::DateTime::parse_from_rfc3339(waiting["waitUntil"].as_str().unwrap()).unwrap().timestamp_millis();
        let ahead = until - super::super::store::now_ms();
        assert!((29_000..=30_000).contains(&ahead), "waits until the time the provider said: {ahead}ms ahead");
        assert!(waiting["waitReason"].as_str().unwrap().contains("MEDIA_RATE_LIMITED"), "{waiting}");

        let done = settled(&jobs, &id).await;
        assert_eq!(done["status"], "done", "{done}");
        assert!(done.get("waitingFor").is_none(), "{done}");
        let calls = provider.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls[1] - calls[0] >= SAID, "sent again only once the wait ended: {:?}", calls[1] - calls[0]);
    }

    #[tokio::test(start_paused = true)]
    async fn later_jobs_of_the_same_lane_and_account_wait_behind_a_limit_it_already_knows() {
        let (_d, _s, jobs, provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let first = start_id(&jobs, &request()).await;
        held(&jobs, &first).await;
        let second = start_id(&jobs, &request()).await;
        let mut other_account = request();
        other_account["account"] = json!("second-key");
        let elsewhere = start_id(&jobs, &other_account).await;

        let waiting = held(&jobs, &second).await;
        assert_eq!(waiting["waitingFor"], "providerLimit");
        assert_eq!(settled(&jobs, &elsewhere).await["status"], "done", "another account's limit is its own");
        for id in [&first, &second] {
            assert_eq!(settled(&jobs, id).await["status"], "done");
        }
        let calls = provider.calls();
        assert_eq!(calls.len(), 4, "the second job never met the limit: {calls:?}");
        assert_eq!(calls.iter().filter(|at| **at - calls[0] >= SAID).count(), 2, "both waited for the stated time: {calls:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_in_flight_budget_refusal_waits_for_a_running_request_to_settle() {
        let running = Arc::new(tokio::sync::Semaphore::new(0));
        let (_d, _s, jobs, provider) = limited(vec![Answer::After(running.clone()), Answer::Refuse("MEDIA_BILLING_BLOCKED", Some(ProviderWait::InFlight))]);
        let in_flight = start_id(&jobs, &request()).await;
        while provider.calls().is_empty() {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
        let refused = start_id(&jobs, &request()).await;
        let waiting = held(&jobs, &refused).await;
        assert_eq!((waiting["waitingFor"].as_str(), &waiting["waitUntil"]), (Some("providerInFlight"), &Value::Null));
        let later = start_id(&jobs, &request()).await;
        assert_eq!(held(&jobs, &later).await["waitingFor"], "providerInFlight");

        mixdog_rt::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(provider.calls().len(), 2, "nothing is sent while the budget is held");
        running.add_permits(1);
        for id in [&in_flight, &refused, &later] {
            assert_eq!(settled(&jobs, id).await["status"], "done");
        }
        assert_eq!(provider.calls().len(), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_that_cannot_clear_within_the_hold_fails_at_once_with_its_code_and_reset() {
        for (answer, code) in [
            (Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(MAX_HOLD + Duration::from_secs(1)))), "MEDIA_RATE_LIMITED"),
            (Answer::Refuse("MEDIA_RATE_LIMITED", None), "MEDIA_RATE_LIMITED"),
            (Answer::Refuse("MEDIA_BILLING_BLOCKED", Some(ProviderWait::InFlight)), "MEDIA_BILLING_BLOCKED"),
        ] {
            let (_d, _s, jobs, provider) = limited(vec![answer]);
            let started = Instant::now();
            let failed = settled(&jobs, &start_id(&jobs, &request()).await).await;
            assert_eq!((failed["status"].as_str(), failed["errorCode"].as_str(), failed["resetsAt"].as_str()), (Some("failed"), Some(code), Some(RESETS)));
            assert!(started.elapsed() < Duration::from_secs(1), "{code} failed at once");
            assert_eq!(provider.calls().len(), 1);
        }

        // Waits that add up past the hold: the second refusal is the job's answer.
        let (_d, _s, jobs, provider) = limited(vec![
            Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(Duration::from_secs(100)))),
            Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(Duration::from_secs(100)))),
        ]);
        let failed = settled(&jobs, &start_id(&jobs, &request()).await).await;
        assert_eq!(failed["errorCode"], "MEDIA_RATE_LIMITED");
        assert_eq!(provider.calls().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_that_reports_usage_is_not_sent_again() {
        let (_d, _s, jobs, provider) = limited(vec![Answer::Billed("MEDIA_RATE_LIMITED", ProviderWait::For(SAID))]);
        let failed = settled(&jobs, &start_id(&jobs, &request()).await).await;
        assert_eq!((failed["status"].as_str(), failed["errorCode"].as_str()), (Some("failed"), Some("MEDIA_RATE_LIMITED")));
        mixdog_rt::time::sleep(SAID * 2).await;
        assert_eq!(provider.calls().len(), 1, "a refusal the provider may bill is the job's answer");
    }

    /// Waits for the job's held record, then answers where it is.
    async fn written(store: &MediaStore, id: &str) -> PathBuf {
        let record = hold::held_path(&media_dir_of(store), id);
        while !record.exists() {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
        record
    }

    #[tokio::test(start_paused = true)]
    async fn a_canceled_waiting_job_is_never_sent_or_restored() {
        let (_d, store, jobs, provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let id = start_id(&jobs, &request()).await;
        held(&jobs, &id).await;
        let record = written(&store, &id).await;
        assert_eq!(jobs.cancel(&id).await["canceled"], true);
        assert!(!record.exists(), "the record is gone when the cancel answers: a restart then cannot send the job");
        let canceled = settled(&jobs, &id).await;
        assert_eq!((canceled["status"].as_str(), canceled["errorCode"].as_str()), (Some("canceled"), Some("MEDIA_CANCELED")));
        mixdog_rt::time::sleep(SAID * 2).await;
        assert_eq!(provider.calls().len(), 1, "nothing is sent for a canceled job");
        assert!(!record.exists(), "a canceled job is not restored");
    }

    /// A held job whose cancel has reserved its record while a write of the record is still under way; the write ends
    /// when `release` is sent.
    struct Canceling {
        _dir: tempfile::TempDir,
        jobs: Arc<MediaJobs>,
        provider: Arc<Limited>,
        id: String,
        record: PathBuf,
        release: std::sync::mpsc::Sender<()>,
        writer: std::thread::JoinHandle<()>,
        canceling: tokio::task::JoinHandle<Value>,
    }

    // On the real clock, so the job's 30-second wait does not end while the cancel is under way; on two workers, as the
    // test lane runs the cancel's record job on the task that submits it.
    async fn canceling_under_a_held_write() -> Canceling {
        let (dir, store, jobs, provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let id = start_id(&jobs, &request()).await;
        held(&jobs, &id).await;
        let record = written(&store, &id).await;
        let state = jobs.restartable.lock().unwrap()[&id].record.clone();
        let (locked, held_now) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let writer = std::thread::spawn(move || {
            let _writing = state.lock().unwrap();
            locked.send(()).unwrap();
            let _ = released.recv();
        });
        held_now.recv().unwrap();
        let canceling = tokio::spawn({
            let (jobs, id) = (jobs.clone(), id.clone());
            async move { jobs.cancel(&id).await }
        });
        while jobs.jobs.lock().unwrap()[&id].closing.is_none() {
            mixdog_rt::time::sleep(Duration::from_millis(1)).await;
        }
        Canceling { _dir: dir, jobs, provider, id, record, release, writer, canceling }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancel_closes_a_held_record_without_holding_the_job_table() {
        let Canceling { _dir, jobs, provider, id, record, release, writer, canceling } = canceling_under_a_held_write().await;
        let (read, reads) = std::sync::mpsc::channel();
        std::thread::spawn({
            let (jobs, id) = (jobs.clone(), id.clone());
            move || read.send((jobs.get(&id), jobs.list().len())).unwrap()
        });
        let (snapshot, listed) = reads.recv_timeout(Duration::from_secs(5)).expect("reading the jobs waits for the record's write");
        assert_eq!((snapshot.unwrap()["waitingFor"].as_str(), listed), (Some("providerLimit"), 1));
        assert!(record.exists() && !canceling.is_finished(), "the cancel answers only once the record is gone");

        release.send(()).unwrap();
        writer.join().unwrap();
        assert_eq!(canceling.await.unwrap()["canceled"], true);
        assert!(!record.exists());
        let canceled = settled(&jobs, &id).await;
        assert_eq!((canceled["status"].as_str(), canceled["errorCode"].as_str()), (Some("canceled"), Some("MEDIA_CANCELED")));
        assert_eq!(provider.calls().len(), 1, "nothing is sent for a canceled job");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancel_whose_job_settled_canceled_first_reports_it_canceled() {
        let Canceling { _dir, jobs, id, release, writer, canceling, provider: _, record: _ } = canceling_under_a_held_write().await;
        // The job woke to the canceled token and settled before the cancel took the table again.
        jobs.finish(&id, |s| {
            s.insert("status".into(), json!("canceled"));
            s.insert("errorCode".into(), json!("MEDIA_CANCELED"));
            s.insert("endedAt".into(), json!(super::super::store::now_ms()));
        });
        release.send(()).unwrap();
        writer.join().unwrap();
        assert_eq!(canceling.await.unwrap(), json!({ "id": id, "canceled": true }));
    }

    /// Refuses the first send for a limit that clears; every later one is answered with the clip it was sent.
    struct HeldClipLane {
        refused: std::sync::atomic::AtomicBool,
        sent: Mutex<Vec<Vec<u8>>>,
    }

    #[async_trait]
    impl MediaGenerator for HeldClipLane {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            let controls = json!({ "maxVideoReferences": 1 });
            Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls })
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
        async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            if !self.refused.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let mut failure = MediaFailure::new("refused by the provider", "MEDIA_RATE_LIMITED");
                failure.wait = Some(ProviderWait::For(SAID));
                return Err(failure);
            }
            self.sent.lock().unwrap().push(request.clips[0].bytes.to_vec());
            Err(MediaFailure::new("answered", "UPSTREAM"))
        }
    }

    /// A job holding a clip the user picked, waiting for its provider's limit with its record written: the store, the
    /// jobs, the job, its record and the clip as base64.
    async fn held_with_a_picked_clip() -> (tempfile::TempDir, Arc<MediaStore>, Arc<MediaJobs>, String, PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let jobs = MediaJobs::new(store.clone(), Arc::new(HeldClipLane { refused: false.into(), sent: Mutex::default() }), Some(4));
        let picked = base64::engine::general_purpose::STANDARD.encode(b"clip bytes");
        let input = json!({ "lane": "gemini", "kind": "video", "model": "m", "prompt": "follow the clip",
            "mediaReferences": [{ "base64": picked, "mime": "video/mp4", "name": "clip.mp4" }] });
        let id = start_id(&jobs, &input).await;
        held(&jobs, &id).await;
        let record = written(&store, &id).await;
        (dir, store, jobs, id, record, picked)
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_picked_clip_is_resident_only_as_bytes_and_recorded_once_in_its_record() {
        let (_dir, _store, jobs, id, record, picked) = held_with_a_picked_clip().await;
        let kept: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        assert_eq!(kept["input"]["mediaReferences"], json!([{ "base64": picked, "mime": "video/mp4", "name": "clip.mp4" }]));
        let files: Vec<_> = std::fs::read_dir(record.parent().unwrap()).unwrap().map(|entry| entry.unwrap().path()).collect();
        assert_eq!(files, [record.clone()], "the record is the one file the job keeps");
        let restartable = jobs.restartable.lock().unwrap();
        let input = &restartable[&id].input;
        assert!(!input.value.to_string().contains(&picked), "the job keeps no encoded copy");
        assert_eq!(input.clips.iter().map(|(at, bytes)| (*at, bytes.to_vec())).collect::<Vec<_>>(), [(0, b"clip bytes".to_vec())]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_sends_a_held_job_the_same_picked_clip_bytes() {
        let (_dir, _store, _jobs, id, record, _) = held_with_a_picked_clip().await;
        // The process ends here: the next one starts on a copy of its data.
        let next_dir = tempfile::tempdir().unwrap();
        let next_store = Arc::new(MediaStore::new(next_dir.path(), mixdog_rt::testing::tokens().durability_io));
        let copied = hold::held_path(&media_dir_of(&next_store), &id);
        std::fs::create_dir_all(copied.parent().unwrap()).unwrap();
        std::fs::copy(&record, &copied).unwrap();
        let provider = Arc::new(HeldClipLane { refused: true.into(), sent: Mutex::default() });
        let next = MediaJobs::new(next_store, provider.clone(), Some(4));
        settled(&next, &id).await;
        assert_eq!(*provider.sent.lock().unwrap(), [b"clip bytes".to_vec()], "the restart sends the clip the job was started with");
        assert!(!copied.exists(), "the record is gone once the job is sent");
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancel_whose_record_cannot_be_removed_leaves_the_job_running() {
        let (_d, store, jobs, provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let id = start_id(&jobs, &request()).await;
        held(&jobs, &id).await;
        let record = written(&store, &id).await;
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();
        std::fs::write(record.join("kept"), b"").unwrap();
        for answer in [jobs.cancel(&id).await, jobs.cancel_now(&id)] {
            assert_eq!(answer["canceled"], false, "{answer}");
            assert!(answer["error"].as_str().is_some_and(|error| error.contains("restart record")), "{answer}");
        }
        {
            let table = jobs.jobs.lock().unwrap();
            let job = &table[&id];
            assert!(!job.cancel.is_cancelled() && job.closing.is_none(), "the cancel is not made");
            assert_eq!((job.snapshot["status"].as_str(), job.snapshot["waitingFor"].as_str()), (Some("queued"), Some("providerLimit")));
        }

        // Once the record can be removed again, the job runs on to its end.
        std::fs::remove_dir_all(&record).unwrap();
        assert_eq!(settled(&jobs, &id).await["status"], "done");
        assert_eq!(provider.calls().len(), 2);
    }

    /// Reads its catalog only once told to, and finds the lane gone.
    struct Restoring {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait]
    impl MediaGenerator for Restoring {
        async fn resolve(&self, _: &str, _: &str, _: &str) -> Result<ResolvedMedia, MediaFailure> {
            self.entered.notify_one();
            self.release.notified().await;
            Err(MediaFailure::new("the lane is gone", "MEDIA_LANE_UNAUTHENTICATED"))
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
        async fn generate(&self, _: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            Err(MediaFailure::new("never sent", "UPSTREAM"))
        }
    }

    /// A held job's record copied into a next process's store, which starts on it with a [`Restoring`] lane.
    async fn restoring_held() -> (tempfile::TempDir, tempfile::TempDir, Arc<MediaJobs>, Arc<Restoring>, String, PathBuf) {
        let (dir, store, jobs, _provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let id = start_id(&jobs, &request()).await;
        held(&jobs, &id).await;
        let record = written(&store, &id).await;
        let next_dir = tempfile::tempdir().unwrap();
        let next_store = Arc::new(MediaStore::new(next_dir.path(), mixdog_rt::testing::tokens().durability_io));
        let copied = hold::held_path(&media_dir_of(&next_store), &id);
        std::fs::create_dir_all(copied.parent().unwrap()).unwrap();
        std::fs::copy(&record, &copied).unwrap();
        let lane = Arc::new(Restoring { entered: tokio::sync::Notify::new(), release: tokio::sync::Notify::new() });
        let next = MediaJobs::new(next_store, lane.clone(), Some(4));
        lane.entered.notified().await;
        (dir, next_dir, next, lane, id, copied)
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_canceled_while_it_is_started_again_after_a_restart_ends_canceled() {
        let (_d, _next_d, next, lane, id, copied) = restoring_held().await;
        assert_eq!(next.cancel(&id).await["canceled"], true);
        assert!(!copied.exists());
        lane.release.notify_one();
        let ended = settled(&next, &id).await;
        assert_eq!((ended["status"].as_str(), ended["errorCode"].as_str()), (Some("canceled"), Some("MEDIA_CANCELED")), "{ended}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancel_only_reserved_when_a_restored_job_fails_and_whose_record_stays_leaves_the_job_failed() {
        let (_d, _next_d, next, lane, id, copied) = restoring_held().await;
        std::fs::remove_file(&copied).unwrap();
        std::fs::create_dir(&copied).unwrap();
        std::fs::write(copied.join("kept"), b"").unwrap();
        // The cancel is reserved, then restoration settles before the cancel closes the record.
        let (state, cancel) = next.reserve_cancel(&id).unwrap().expect("a held job's cancel closes its record");
        lane.release.notify_one();
        let ended = settled(&next, &id).await;
        assert_eq!((ended["status"].as_str(), ended["errorCode"].as_str()), (Some("failed"), Some("MEDIA_LANE_UNAUTHENTICATED")), "{ended}");
        let closed = close_record(&media_dir_of(&next.store), &id, &state, &cancel);
        let answer = next.settle_cancel(&id, true, closed);
        assert_eq!(answer["canceled"], false, "{answer}");
        assert!(copied.exists(), "the record stays");
        assert_eq!(next.get(&id).unwrap()["status"], "failed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_jobs_restart_record_names_its_pictures_by_their_vault_ids() {
        use sha2::Digest as _;
        mixdog_core_api::domain::image_supply::install(Arc::new(Vault));
        let (_d, store, jobs, _provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let picture = base64::engine::general_purpose::STANDARD.encode(b"picture bytes");
        let mut input = request();
        input["references"] = json!([{ "base64": picture, "name": "a.png" }]);
        let id = start_id(&jobs, &input).await;
        held(&jobs, &id).await;
        let bytes = std::fs::read(written(&store, &id).await).unwrap();
        let record: Value = serde_json::from_slice(&bytes).unwrap();
        let digest: String = sha2::Sha256::digest(b"picture bytes").iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(record["input"]["references"], json!([{ "ref": digest, "name": "a.png" }]));
        assert!(!String::from_utf8_lossy(&bytes).contains(&picture), "the picture's bytes are not kept again");
        let shared = jobs.restartable.lock().unwrap()[&id].input.value.clone();
        assert_eq!(shared["references"], record["input"]["references"], "the job keeps the same restart input");
    }

    #[tokio::test]
    async fn a_dreamina_run_keeps_no_copy_of_its_clips_once_the_lane_gives_them_up() {
        struct Owning(Mutex<Option<bool>>);
        #[async_trait]
        impl MediaGenerator for Owning {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                let controls = json!({ "maxVideoReferences": 1 });
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls })
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
            async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                let clip = Arc::downgrade(&request.clips[0].bytes);
                drop(request);
                *self.0.lock().unwrap() = Some(clip.upgrade().is_none());
                Err(MediaFailure::new("followed to its end", "UPSTREAM"))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let generator = Arc::new(Owning(Mutex::default()));
        let jobs = MediaJobs::new(store, generator.clone(), Some(4));
        let clip = json!({ "base64": base64::engine::general_purpose::STANDARD.encode(b"clip bytes"), "mime": "video/mp4" });
        let input = json!({ "lane": dreamina::DREAMINA_LANE, "kind": "video", "model": "m", "prompt": "follow the clip", "mediaReferences": [clip] });
        let id = start_id(&jobs, &input).await;
        settled(&jobs, &id).await;
        assert_eq!(*generator.0.lock().unwrap(), Some(true), "the job holds the clip only through the request it hands the lane");
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_job_whose_record_cannot_be_removed_is_not_sent() {
        let (_d, store, jobs, provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let id = start_id(&jobs, &request()).await;
        held(&jobs, &id).await;
        let record = written(&store, &id).await;
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();
        std::fs::write(record.join("kept"), b"").unwrap();
        let failed = settled(&jobs, &id).await;
        assert_eq!((failed["status"].as_str(), failed["errorCode"].as_str()), (Some("failed"), Some("MEDIA_STORAGE_ERROR")), "{failed}");
        assert_eq!(provider.calls().len(), 1, "a send a restart could repeat is not made");
    }

    #[tokio::test(start_paused = true)]
    async fn jobs_released_from_one_gate_go_one_by_one_until_the_provider_answers() {
        let probe = Arc::new(tokio::sync::Semaphore::new(0));
        let (_d, _s, jobs, provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID))), Answer::After(probe.clone())]);
        let mut ids = vec![start_id(&jobs, &request()).await];
        held(&jobs, &ids[0]).await;
        // As many as the lane runs at once: each is held, none waits for a slot.
        for _ in 1..4 {
            ids.push(start_id(&jobs, &request()).await);
        }
        for id in &ids {
            held(&jobs, id).await;
        }
        mixdog_rt::time::sleep(SAID * 2).await;
        assert_eq!(provider.calls().len(), 2, "one job tries the limit when it opens; the others wait for its answer");
        probe.add_permits(1);
        for id in &ids {
            assert_eq!(settled(&jobs, id).await["status"], "done");
        }
        assert_eq!(provider.calls().len(), 5);
    }

    #[tokio::test(start_paused = true)]
    async fn a_gate_held_past_a_jobs_last_send_fails_it_at_once() {
        let wait = Duration::from_secs(150);
        let (_d, _s, jobs, provider) = limited(vec![
            Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(wait))),
            Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(wait))),
        ]);
        let first = start_id(&jobs, &request()).await;
        held(&jobs, &first).await;
        mixdog_rt::time::sleep(Duration::from_secs(100)).await;
        let later = start_id(&jobs, &request()).await;
        held(&jobs, &later).await;
        let opened = Instant::now() + Duration::from_secs(50);
        for id in [&first, &later] {
            let failed = settled(&jobs, id).await;
            assert_eq!((failed["status"].as_str(), failed["errorCode"].as_str()), (Some("failed"), Some("MEDIA_RATE_LIMITED")), "{failed}");
        }
        assert!(Instant::now() < opened + Duration::from_secs(5), "neither waits for a limit that outlasts its own last send");
        assert_eq!(provider.calls().len(), 2, "one try when the gate opened, none past it");
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_keeps_the_time_a_held_job_already_spent() {
        let (_d, store, jobs, provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let id = start_id(&jobs, &request()).await;
        held(&jobs, &id).await;
        let record = written(&store, &id).await;
        // The process ends here and the next one starts after most of the job's time is gone.
        let next_dir = tempfile::tempdir().unwrap();
        let next_store = Arc::new(MediaStore::new(next_dir.path(), mixdog_rt::testing::tokens().durability_io));
        let copied = hold::held_path(&media_dir_of(&next_store), &id);
        std::fs::create_dir_all(copied.parent().unwrap()).unwrap();
        let mut kept: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        kept["sendBy"] = json!(super::super::store::now_ms() + 10_000);
        std::fs::write(&copied, serde_json::to_vec(&kept).unwrap()).unwrap();

        let next = MediaJobs::new(next_store, provider.clone(), Some(4));
        let started = Instant::now();
        let failed = settled(&next, &id).await;
        assert_eq!(
            (failed["status"].as_str(), failed["errorCode"].as_str(), failed["resetsAt"].as_str()),
            (Some("failed"), Some("MEDIA_RATE_LIMITED"), Some(RESETS))
        );
        assert!(started.elapsed() < Duration::from_secs(1), "a wait past the job's remaining time fails it at once");
        assert_eq!(provider.calls().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_restored_past_its_last_send_fails_without_being_sent() {
        let (_d, store, jobs, provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let id = start_id(&jobs, &request()).await;
        held(&jobs, &id).await;
        let record = written(&store, &id).await;
        // The app was quit during the hold and opened again the next day: its wait and its last send are long gone.
        let next_dir = tempfile::tempdir().unwrap();
        let next_store = Arc::new(MediaStore::new(next_dir.path(), mixdog_rt::testing::tokens().durability_io));
        let copied = hold::held_path(&media_dir_of(&next_store), &id);
        std::fs::create_dir_all(copied.parent().unwrap()).unwrap();
        let mut kept: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        let day_ago = super::super::store::now_ms() - 24 * 3_600_000;
        (kept["until"], kept["sendBy"]) = (json!(day_ago), json!(day_ago + 150_000));
        std::fs::write(&copied, serde_json::to_vec(&kept).unwrap()).unwrap();

        let next = MediaJobs::new(next_store, provider.clone(), Some(4));
        let failed = settled(&next, &id).await;
        assert_eq!(
            (failed["status"].as_str(), failed["errorCode"].as_str(), failed["resetsAt"].as_str()),
            (Some("failed"), Some("MEDIA_RATE_LIMITED"), Some(RESETS))
        );
        assert_eq!(provider.calls().len(), 1, "nothing is sent for a job no one waits for any more");
        assert!(!copied.exists(), "its record is gone, so the next start does not try again");
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_sends_a_waiting_job_once_when_its_wait_ends() {
        let (_d, store, jobs, _provider) = limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(SAID)))]);
        let id = start_id(&jobs, &request()).await;
        held(&jobs, &id).await;
        let record = hold::held_path(&media_dir_of(&store), &id);
        while !record.exists() {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
        // The process ends here: the next one starts on a copy of its data.
        let next_dir = tempfile::tempdir().unwrap();
        let next_store = Arc::new(MediaStore::new(next_dir.path(), mixdog_rt::testing::tokens().durability_io));
        let copied = hold::held_path(&media_dir_of(&next_store), &id);
        std::fs::create_dir_all(copied.parent().unwrap()).unwrap();
        std::fs::copy(&record, &copied).unwrap();

        let restarted = Instant::now();
        let provider = Limited::new(Vec::new());
        let next = MediaJobs::new(next_store.clone(), provider.clone(), Some(4));
        let restored = next.get(&id).expect("the waiting job is kept");
        assert_eq!(
            (restored["status"].as_str(), restored["waitingFor"].as_str(), &restored["recovered"]),
            (Some("queued"), Some("providerLimit"), &json!(true))
        );
        assert_eq!(settled(&next, &id).await["status"], "done");
        let calls = provider.calls();
        assert_eq!(calls.len(), 1);
        assert!(calls[0] - restarted >= SAID - Duration::from_secs(1), "still waits out the provider's time: {:?}", calls[0] - restarted);
        assert!(!copied.exists(), "a sent job leaves no record");
        let again = MediaJobs::new(next_store, Limited::new(Vec::new()), Some(4));
        assert!(again.get(&id).is_none(), "a sent job is not sent again");
    }

    /// A refusal the provider reported usage for, its reset beyond the hold: the job that sent it is billed once, and a
    /// job the gate then fails without sending inherits the refusal, not its usage.
    #[tokio::test(start_paused = true)]
    async fn the_usage_of_a_refusal_holding_the_gate_is_billed_only_to_the_job_that_sent_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let provider = Limited::new(vec![Answer::Billed("MEDIA_RATE_LIMITED", ProviderWait::For(MAX_HOLD + Duration::from_secs(60)))]);
        let rows = Arc::new(Rows::default());
        let jobs = MediaJobs::with_ledger(store, provider.clone(), Some(4), None, rows.clone());
        let first = settled(&jobs, &start_id(&jobs, &request()).await).await;
        let second = settled(&jobs, &start_id(&jobs, &request()).await).await;
        for failed in [&first, &second] {
            assert_eq!((failed["status"].as_str(), failed["errorCode"].as_str()), (Some("failed"), Some("MEDIA_RATE_LIMITED")), "{failed}");
        }
        assert_eq!(provider.calls().len(), 1, "the second job was not sent");
        let billed: Vec<Option<Value>> = rows.0.lock().unwrap().iter().map(|row| row.3.clone()).collect();
        assert_eq!(billed, [Some(json!({ "promptTokenCount": 12 }))], "usage is billed once, to the request that reported it");
    }

    /// A lane of an account pool: a job not pinned is charged to the account selected when it is submitted. The first
    /// send is refused for a short limit; every send is noted with the account it is charged to.
    struct Pooled {
        selected: Mutex<String>,
        refuse_first: std::sync::atomic::AtomicBool,
        charged: Mutex<Vec<String>>,
    }

    impl Pooled {
        fn new(selected: &str) -> Arc<Self> {
            Arc::new(Self { selected: Mutex::new(selected.into()), refuse_first: true.into(), charged: Mutex::default() })
        }

        fn select(&self, account: &str) {
            *self.selected.lock().unwrap() = account.into();
        }

        fn charged(&self) -> Vec<String> {
            self.charged.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl MediaGenerator for Pooled {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 1, request_model: None, controls: Value::Null })
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
        async fn payer(&self, _lane: &str, account: &str) -> String {
            if account.is_empty() { self.selected.lock().unwrap().clone() } else { account.into() }
        }
        async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            self.charged.lock().unwrap().push(request.account);
            if self.refuse_first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let mut failure = MediaFailure::new("refused by the provider (MEDIA_RATE_LIMITED)", "MEDIA_RATE_LIMITED");
                failure.wait = Some(ProviderWait::For(SAID));
                return Err(failure);
            }
            Ok(image(None))
        }
    }

    fn pooled_request() -> Value {
        json!({"lane": "antigravity-oauth", "kind": "image", "model": "m", "prompt": "draw", "boardId": ""})
    }

    /// The held record of a job refused once while account A was selected, copied to a new data folder as a restart
    /// finds it, with `edit` applied.
    async fn held_under_a(edit: impl FnOnce(&mut Value)) -> ([tempfile::TempDir; 2], Arc<MediaStore>, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let jobs = MediaJobs::new(store.clone(), Pooled::new("account-a"), Some(4));
        let id = start_id(&jobs, &pooled_request()).await;
        held(&jobs, &id).await;
        let record = written(&store, &id).await;
        let next_dir = tempfile::tempdir().unwrap();
        let next_store = Arc::new(MediaStore::new(next_dir.path(), mixdog_rt::testing::tokens().durability_io));
        let copied = hold::held_path(&media_dir_of(&next_store), &id);
        std::fs::create_dir_all(copied.parent().unwrap()).unwrap();
        let mut kept: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        edit(&mut kept);
        std::fs::write(&copied, serde_json::to_vec(&kept).unwrap()).unwrap();
        ([dir, next_dir], next_store, id)
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiting_job_is_sent_as_the_account_selected_when_it_was_submitted() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let provider = Pooled::new("account-a");
        let rows = Arc::new(Rows::default());
        let jobs = MediaJobs::with_ledger(store, provider.clone(), Some(4), None, rows.clone());
        let id = start_id(&jobs, &pooled_request()).await;
        held(&jobs, &id).await;
        provider.select("account-b");
        assert_eq!(settled(&jobs, &id).await["status"], "done");
        assert_eq!(provider.charged(), ["account-a", "account-a"], "the retry is charged to the account it was submitted for");
        assert_eq!(rows.0.lock().unwrap().iter().map(|row| row.6.clone()).collect::<Vec<_>>(), ["account-a"]);
    }

    /// [`Pooled`] whose catalog answers only after the user selected `then`: the account it was checked as is noted.
    struct SwitchedWhileResolving {
        pooled: Arc<Pooled>,
        then: &'static str,
        checked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl MediaGenerator for SwitchedWhileResolving {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            self.pooled.resolve(lane, kind, model).await
        }
        async fn resolve_for(&self, lane: &str, kind: &str, model: &str, account: &str) -> Result<ResolvedMedia, MediaFailure> {
            self.checked.lock().unwrap().push(account.into());
            self.pooled.select(self.then);
            tokio::task::yield_now().await;
            self.pooled.resolve(lane, kind, model).await
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
        async fn payer(&self, lane: &str, account: &str) -> String {
            self.pooled.payer(lane, account).await
        }
        async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            self.pooled.generate(request).await
        }
    }

    /// Generate pressed with A selected, B selected while the catalog is still read: the catalog check, the request and
    /// the usage row are all A's.
    #[tokio::test(start_paused = true)]
    async fn a_selection_changed_while_the_catalog_is_read_does_not_change_the_payer() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let pooled = Pooled::new("account-a");
        pooled.refuse_first.store(false, std::sync::atomic::Ordering::SeqCst);
        let generator = Arc::new(SwitchedWhileResolving { pooled: pooled.clone(), then: "account-b", checked: Mutex::default() });
        let rows = Arc::new(Rows::default());
        let jobs = MediaJobs::with_ledger(store, generator.clone(), Some(4), None, rows.clone());
        let id = start_id(&jobs, &pooled_request()).await;
        assert_eq!(settled(&jobs, &id).await["status"], "done");
        assert_eq!(generator.checked.lock().unwrap().clone(), ["account-a"], "the catalog is checked as the payer");
        assert_eq!(pooled.charged(), ["account-a"]);
        assert_eq!(rows.0.lock().unwrap().iter().map(|row| row.6.clone()).collect::<Vec<_>>(), ["account-a"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_sends_a_waiting_job_as_the_account_it_was_submitted_for() {
        let (_dir, store, id) = held_under_a(|_| {}).await;
        let provider = Pooled::new("account-b");
        provider.refuse_first.store(false, std::sync::atomic::Ordering::SeqCst);
        let next = MediaJobs::new(store, provider.clone(), Some(4));
        assert_eq!(settled(&next, &id).await["status"], "done");
        assert_eq!(provider.charged(), ["account-a"]);
    }

    /// A record written before the payer was kept names no account for a job that was not pinned: it fails, sent to none.
    #[tokio::test(start_paused = true)]
    async fn a_restored_record_without_its_payer_is_not_sent_to_the_account_selected_now() {
        let (_dir, store, id) = held_under_a(|kept| {
            kept.as_object_mut().unwrap().remove("payer");
            kept["account"] = json!("");
        })
        .await;
        let provider = Pooled::new("account-b");
        let next = MediaJobs::new(store, provider.clone(), Some(4));
        let failed = settled(&next, &id).await;
        assert_eq!((failed["status"].as_str(), failed["errorCode"].as_str()), (Some("failed"), Some("MEDIA_LANE_UNAUTHENTICATED")), "{failed}");
        assert!(provider.charged().is_empty());
    }

    /// A lane that does not stop when asked: it answers `after` its call, whatever it is told. On Dreamina it charges
    /// first when `charges`, journaling its run under the job and starting the charge through the job's gate as Dreamina
    /// does; a run charged before is only collected.
    struct Deaf {
        after: Duration,
        charges: bool,
        media: PathBuf,
        /// Each job asked for, and whether the ask was to collect a run charged before.
        asked: Mutex<Vec<(String, bool)>>,
    }

    impl Deaf {
        fn new(after: Duration, charges: bool, store: &MediaStore) -> Arc<Self> {
            Arc::new(Self { after, charges, media: media_dir_of(store), asked: Mutex::default() })
        }
    }

    #[async_trait]
    impl MediaGenerator for Deaf {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
        }
        async fn generate(&self, req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            let job = req.options[dreamina::JOB_ID_OPTION].as_str().unwrap_or_default().to_owned();
            let collects = req.options.get(dreamina::RESUME_OPTION).is_some();
            self.asked.lock().unwrap().push((job.clone(), collects));
            if self.charges && !collects && !job.is_empty() {
                let run = json!({ "kind": "node", "submitId": format!("submit-{job}"), "projectId": "project-1", "nodeId": "node-1" });
                dreamina::mutate_submissions(&self.media, |map| map.insert(job.clone(), run).is_none()).unwrap();
                if !dreamina::try_mark_submitted_for_test(&job) {
                    return Err(MediaFailure::new("canceled", "MEDIA_CANCELED"));
                }
            }
            mixdog_rt::time::sleep(self.after).await;
            Ok(image(None))
        }
        async fn lanes(&self) -> Value {
            json!([])
        }
    }

    fn paid() -> Value {
        json!({ "lane": dreamina::DREAMINA_LANE, "kind": "image", "model": "m", "prompt": "cat" })
    }

    /// Once `lane` has been asked `asks` times: a job's times count from its run, which starts after its start returns.
    async fn asked(lane: &Deaf, asks: usize) {
        while lane.asked.lock().unwrap().len() < asks {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The statuses the table published for `id`, in order.
    fn published(events: &mut broadcast::Receiver<JobEvent>, id: &str) -> Vec<String> {
        let mut statuses = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let JobEvent::Changed(snapshot) = event
                && snapshot["id"] == id
            {
                statuses.push(snapshot["status"].as_str().unwrap_or_default().to_owned());
            }
        }
        statuses
    }

    /// A charged run's records as a start before this one left them, started `ago` before now.
    fn charged_before(store: &MediaStore, id: &str, ago: Duration) {
        let media = media_dir_of(store);
        let record = PersistedJob {
            id: id.into(),
            kind: "image".into(),
            lane: dreamina::DREAMINA_LANE.into(),
            model: "m".into(),
            max_references: 0,
            request_model: None,
            controls: json!({}),
            prompt: "cat".into(),
            options: json!({}),
            board_id: String::new(),
            account: String::new(),
            session_id: String::new(),
            source_type: String::new(),
            edit_meta: Map::new(),
            edit_name: None,
            reference_count: 0,
            clip_count: 0,
            expected_count: None,
            record_last_used: false,
            started_at: (store.marks().now)() - i64::try_from(ago.as_millis()).unwrap(),
        };
        mutate_persisted_jobs(&media, |map| map.insert(id.into(), serde_json::to_value(&record).unwrap()).is_none()).unwrap();
        let run = json!({ "kind": "node", "submitId": format!("submit-{id}"), "projectId": "project-1", "nodeId": "node-1" });
        dreamina::mutate_submissions(&media, |map| map.insert(id.into(), run).is_none()).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_charged_run_past_its_slot_time_frees_its_slot_and_settles_once_when_its_lane_answers() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let answers_after = Duration::from_secs(3 * 3600);
        let lane = Deaf::new(answers_after, true, &store);
        let jobs = MediaJobs::new(store.clone(), lane.clone(), Some(1));
        let mut events = jobs.subscribe();
        let first = start_id(&jobs, &paid()).await;
        let next = start_id(&jobs, &paid()).await;
        assert_eq!(jobs.get(&next).unwrap()["status"], "queued");
        asked(&lane, 1).await;
        mixdog_rt::time::sleep(IMAGE_SLOT + Duration::from_secs(1)).await;
        assert_eq!(jobs.get(&first).unwrap()["status"], "running", "a charged run is not failed for the time it takes");
        assert_eq!(jobs.get(&next).unwrap()["status"], "running", "the next job takes the slot it gave up");
        mixdog_rt::time::sleep(answers_after).await;
        let done = settled(&jobs, &first).await;
        assert_eq!(done["status"], "done", "{done}");
        let saved: Vec<Value> = store.assets_of_job(&first).unwrap().iter().map(|asset| asset["id"].clone()).collect();
        assert_eq!(done["assetIds"], json!(saved), "the job names what it saved");
        let statuses = published(&mut events, &first);
        assert!(!statuses.iter().any(|status| status == "failed") && statuses.last().map(String::as_str) == Some("done"), "{statuses:?}");
        assert_eq!(lane.asked.lock().unwrap().iter().filter(|(job, _)| *job == first).count(), 1, "its run was sent once");
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_past_its_slot_time_frees_its_slot_and_its_answer_still_settles_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let lane = Deaf::new(IMAGE_SLOT * 2, false, &store);
        let jobs = MediaJobs::new(store.clone(), lane.clone(), Some(1));
        let first = start_id(&jobs, &request()).await;
        let next = start_id(&jobs, &request()).await;
        asked(&lane, 1).await;
        mixdog_rt::time::sleep(IMAGE_SLOT + Duration::from_secs(1)).await;
        assert_eq!((jobs.get(&first).unwrap()["status"].as_str(), jobs.get(&next).unwrap()["status"].as_str()), (Some("running"), Some("running")));
        mixdog_rt::time::sleep(IMAGE_SLOT * 2).await;
        for id in [&first, &next] {
            let done = settled(&jobs, id).await;
            assert_eq!(done["status"], "done", "{done}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_collects_every_charged_run_at_once_however_old_without_a_lane_slot_and_a_cancel_never_claims_one() {
        let dir = tempfile::tempdir().unwrap();
        let io = mixdog_rt::testing::tokens().durability_io;
        let store = Arc::new(MediaStore::new(dir.path(), io));
        let media = media_dir_of(&store);
        // One charged hours before the restart, far past any slot time, and more than the lane's slots a minute before it.
        charged_before(&store, "lapsed", Duration::from_secs(6 * 3600));
        let recent: Vec<String> = (0..=DEFAULT_MAX_ACTIVE_JOBS).map(|n| format!("recent-{n}")).collect();
        for id in &recent {
            charged_before(&store, id, Duration::from_secs(60));
        }
        let lane = Deaf::new(Duration::from_secs(30), true, &store);
        let jobs = MediaJobs::new(store.clone(), lane.clone(), Some(DEFAULT_MAX_ACTIVE_JOBS));
        let all: Vec<String> = recent.iter().cloned().chain(["lapsed".to_owned()]).collect();
        for id in &all {
            assert_eq!(jobs.get(id).unwrap()["status"], "running", "{id} is collected at once, never in line");
        }
        let fresh = start_id(&jobs, &paid()).await;
        assert_eq!(jobs.get(&fresh).unwrap()["status"], "running", "runs collected after a restart hold none of the lane's slots");
        let stopped = recent[DEFAULT_MAX_ACTIVE_JOBS].clone();
        assert_eq!(jobs.cancel(&stopped).await, json!({ "id": stopped, "canceled": false, "alreadySubmitted": true }));
        for id in all.iter().filter(|id| **id != stopped).chain([&fresh]) {
            let done = settled(&jobs, id).await;
            assert_eq!(done["status"], "done", "{id}: {done}");
        }
        let kept = settled(&jobs, &stopped).await;
        assert_eq!((kept["status"].as_str(), kept["errorCode"].as_str()), (Some("failed"), Some(dreamina::MEDIA_ALREADY_SUBMITTED)), "{kept}");
        let said = kept["error"].as_str().unwrap();
        assert!(said.contains("project-1") && said.contains("next start"), "it says where the result is and what collects it: {kept}");
        let asked = lane.asked.lock().unwrap().clone();
        assert!(asked.iter().filter(|(job, _)| all.contains(job)).all(|(_, collects)| *collects), "a charged run is collected, never sent again: {asked:?}");
        assert!(read_persisted_jobs(&media).iter().any(|record| record.id == stopped), "its record stays for the next start");
        let again = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), Deaf::new(Duration::from_secs(30), true, &store), Some(DEFAULT_MAX_ACTIVE_JOBS));
        assert_eq!(settled(&again, &stopped).await["status"], "done", "the next start collects it");
    }

    /// Dreamina's steps before a charge are bounded one by one, not by a total: a run that reaches its charge long after
    /// any total of them is charged once and collected.
    #[tokio::test(start_paused = true)]
    async fn a_run_that_reaches_its_charge_late_is_charged_once_and_collected() {
        /// Takes `before` to reach its charge, then charges through the job's gate as Dreamina does and answers at once.
        struct SlowToCharge {
            before: Duration,
            media: PathBuf,
            charged: Mutex<usize>,
        }
        #[async_trait]
        impl MediaGenerator for SlowToCharge {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                let job = req.options[dreamina::JOB_ID_OPTION].as_str().unwrap_or_default().to_owned();
                mixdog_rt::time::sleep(self.before).await;
                let run = json!({ "kind": "node", "submitId": format!("submit-{job}"), "projectId": "project-1", "nodeId": "node-1" });
                dreamina::mutate_submissions(&self.media, |map| map.insert(job.clone(), run).is_none()).unwrap();
                if !dreamina::try_mark_submitted_for_test(&job) {
                    return Err(MediaFailure::new("canceled", "MEDIA_CANCELED"));
                }
                *self.charged.lock().unwrap() += 1;
                Ok(image(None))
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let before = Duration::from_secs(2 * 3600);
        let lane = Arc::new(SlowToCharge { before, media: media_dir_of(&store), charged: Mutex::new(0) });
        let jobs = MediaJobs::new(store.clone(), lane.clone(), Some(1));
        let id = start_id(&jobs, &paid()).await;
        mixdog_rt::time::sleep(before + Duration::from_secs(1)).await;
        let done = settled(&jobs, &id).await;
        assert_eq!((done["status"].as_str(), done["submitted"].as_bool()), (Some("done"), Some(true)), "{done}");
        assert_eq!(store.assets_of_job(&id).unwrap().len(), 1);
        assert_eq!(*lane.charged.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn a_start_that_waits_in_line_says_what_it_waits_behind() {
        let (_d, _s, jobs, _fake) = jobs(false, 1);
        let first = start_id(&jobs, &request()).await;
        let queued = jobs.start(&request()).await.unwrap();
        assert_eq!((queued["status"].as_str(), &queued["waitingBehind"], queued["queuedAhead"].as_u64()), (Some("queued"), &json!([first]), Some(0)));
    }
}
