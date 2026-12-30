//! Dreamina as a Studio connection over its `dreamina-canvas` CLI. The user connects it from the
//! connector settings (the CLI's own device sign-in when it holds none) and sets the most credits one
//! generation may spend; a connected Dreamina is the `dreamina` media lane. A generation is one node on
//! a working canvas: priced, approved up to that limit, run, downloaded, and taken off the canvas again.
//! The price Studio shows before a generation is the last one Dreamina named for the same kind of
//! generation, else the quote of a node saved for it and taken off without running.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use mixdog_rt::{DurabilityIo, InLane, LaneToken};
use mixdog_statefile::{Opts, read_content, write_json};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use super::catalog::CatalogFailure;
use super::jobs::{DEFAULT_VIDEO_REFERENCES, GeneratedMedia, MAX_GENERATED_MEDIA_BYTES, MediaClip, MediaFailure, MediaOutput};
use super::references::ImageReference;
use crate::lane::on_lane;
use crate::tidy::process::DEFAULT_PROCESS_TIMEOUT;

mod cli;
mod contract;
mod failures;
mod journal;
mod models;

#[cfg(test)]
pub(super) use cli::format_install_error;
pub(super) use cli::redact_cli_text;
pub use cli::{CliReply, DreaminaCli, ProcessCli};
use cli::{GATE_PERMITS, Released, SharedCli, recommendation};
use contract::{Contract, EDITS, Edit, asked_languages, offered_languages, rework_flags};
pub use contract::{
    EDIT_CUTOUT, EDIT_DEPTH, EDIT_INTERPOLATE, EDIT_PROMOTE, EDIT_TRANSLATE, EDIT_UPSCALE, EDIT_VIDEO_EDIT, edit_kind, edit_offers, is_edit, upscale_edit,
};
use failures::{
    CUTOUT_CANCELED_BEFORE, CUTOUT_CANCELED_THERE, CUTOUT_EMPTY, CUTOUT_LIMIT_USED, CUTOUT_STOPPED_HERE, CUTOUT_UNFINISHED, CUTOUT_UNKNOWN, canceled,
    ending_with, failed_items, kept_background, left_on_canvas, lost_submission_failure, price_timeout, refused_by_dreamina, submission_location, uncut,
    unfinished_in_retention, unknown_to_dreamina,
};
pub(super) use failures::{already_submitted, already_submitted_at, append_submission_location, post_submit_failure, timed_out};
use journal::{
    BatchItem, CutoutSubmission, HandedPicture, Handover, JOURNAL_CHANGED, PENDING_CLEANUPS, SUBMITTED_HOOKS, cleanup_nodes_for, clear_submitted,
    register_cleanup_keeping, settled_nodes, tell_job, try_mark_submitted,
};
pub(super) use journal::{
    DreaminaSubmission, SubmissionHook, discard_saved, drop_pending_cleanup, finalize_saved, mutate_submissions, read_journal, register_submitted_hook,
    unresolved,
};
#[cfg(test)]
pub(super) use journal::{read_submissions, submissions_path, try_mark_submitted_for_test};
pub(super) use models::option_flags;
pub use models::{mode_for, project};
use models::{voice_entry, voice_only, without_vip_resolutions};

pub const DREAMINA_LANE: &str = "dreamina";
/// Failure code when cancellation arrived after Dreamina already accepted a paid submission.
pub(super) const MEDIA_ALREADY_SUBMITTED: &str = "MEDIA_ALREADY_SUBMITTED";
/// Failure code returned by `Dreamina::price` when quoting would require uploading uncached attached files.
pub(super) const MEDIA_PRICE_DEFERRED: &str = "MEDIA_PRICE_DEFERRED";
/// Failure code returned by `Dreamina::price` when preview pricing exceeds its deadline.
pub(super) const MEDIA_PRICE_TIMEOUT: &str = "MEDIA_PRICE_TIMEOUT";
/// Failure code of a run that gave no result in the time its job had.
pub(super) const MEDIA_TIMEOUT: &str = "MEDIA_TIMEOUT";
/// Failure code of a submission Dreamina refused: nothing was made.
pub(super) const MEDIA_REFUSED: &str = "MEDIA_REFUSED";
/// Internal option carrying the `MediaJobs` id so a submitted run can be persisted for restart recovery.
pub(super) const JOB_ID_OPTION: &str = "__mixdogJobId";
/// Internal option carrying a persisted [`DreaminaSubmission`] to resume after an app restart.
pub(super) const RESUME_OPTION: &str = "__mixdogDreaminaResume";
/// Internal option carrying who pays for the job ([`Dreamina::payer`] when it was submitted): a run is charged to no other.
pub(super) const PAYER_OPTION: &str = "__mixdogDreaminaPayer";
/// Shared cap on error text surfaced from Dreamina CLI replies and job snapshots.
pub(super) const MAX_ERROR_CHARS: usize = 500;
const CLI_NAME: &str = "dreamina-canvas";
const CANVAS_NAME: &str = "Mixdog Studio";
const RUNS_FILE: &str = "dreamina-runs.json";
/// What a new connection lets one generation spend until the user sets their own limit: the CLI runs
/// nothing priced above the ceiling approved on the user's behalf.
pub const DEFAULT_CREDIT_LIMIT: i64 = 100;
const PRICE_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// The official installer of each Dreamina CLI distribution for this OS, the global edition's first and Jimeng's
/// second. An update reinstalls the distribution the CLI reports; command text from the CLI is never run.
#[cfg(windows)]
pub(super) const UPDATE_COMMANDS: [(&str, &str); 2] = [
    ("PowerShell", "irm https://dreamina.capcut.com/canvas-cli/install.ps1 | iex"),
    ("PowerShell", "irm https://jimeng.jianying.com/canvas-cli/install.ps1 | iex"),
];
#[cfg(not(windows))]
pub(super) const UPDATE_COMMANDS: [(&str, &str); 2] = [
    ("bash", "curl -fsSL https://dreamina.capcut.com/canvas-cli/install.sh | bash"),
    ("bash", "curl -fsSL https://jimeng.jianying.com/canvas-cli/install.sh | bash"),
];

/// The installer of the distribution `version` reports: the global edition's, or Jimeng's for the other one.
fn update_command(version: &CliReply) -> Option<(&'static str, &'static str)> {
    let distribution = version.data()["distribution"].as_str().map(str::trim).filter(|name| !name.is_empty())?;
    Some(if distribution == "global" { UPDATE_COMMANDS[0] } else { UPDATE_COMMANDS[1] })
}

/// The oldest Dreamina CLI Mixdog keeps: a connected older one is updated on its own once the core starts.
pub(super) const LOWEST_CLI_VERSION: &str = "1.5.2";

/// The numbers of a dotted version (`1.4.0`, `v1.5.2-beta`), none when it is not one.
fn version_numbers(text: &str) -> Option<Vec<u64>> {
    let text = text.trim();
    let numbers = text.strip_prefix('v').unwrap_or(text).split(['-', '+']).next()?;
    numbers.split('.').map(|part| part.parse().ok()).collect()
}

/// Whether the CLI that answered `version` is older than [`LOWEST_CLI_VERSION`]; none when its version cannot be read.
fn below_lowest(version: &CliReply) -> Option<bool> {
    let found = version_numbers(version.data()["version"].as_str().filter(|_| version.ok())?)?;
    Some(found < version_numbers(LOWEST_CLI_VERSION)?)
}

/// Where this core's own update of an old CLI stands ([`Dreamina::update_old_cli`]).
#[derive(Clone, Debug, PartialEq)]
pub(super) enum AutoUpdate {
    /// Not decided yet.
    Pending,
    /// Not connected, no CLI, a version that cannot be read or is not old, or an edition without a known installer.
    LeftAlone,
    /// Waiting for nothing of this core to use the CLI or hold a charged run open.
    Waiting,
    Installed,
    /// The installer it chose failed, for the reason given: the connector offers the update instead.
    Failed(String, (&'static str, &'static str)),
}

/// The CLI's exits for a failure of no other kind, for a missing sign-in, and for the refusals that ran nothing (an
/// invalid request, a missing approval, a policy block).
const EXIT_FAILED: i32 = 1;
pub(super) const EXIT_LOGIN_REQUIRED: i32 = 11;
const EXITS_NOT_RUN: [i32; 3] = [2, 10, 13];
/// The service's code for a canvas deleted on the Dreamina site.
const CANVAS_GONE: i64 = 20009;

/// Cooldown before `models_with_warning()` starts another background re-read of a partial catalog,
/// matching `media/loader.rs`'s 60s retry window (`RETRY_MS`).
const PARTIAL_CATALOG_RETRY_COOLDOWN: Duration = Duration::from_secs(60);
/// Overall deadline and per-step process budget for preview pricing (`Dreamina::price`).
pub(super) const PRICE_BUDGET: Duration = Duration::from_secs(25);
const PRICE_STEP_TIMEOUT: Duration = Duration::from_secs(20);
/// Uploads and downloads carry whole videos.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long Dreamina keeps a charged run to be collected: its CLI guide keeps a sample for at most 7 days and lets the
/// record of a submission expire. A run still unfinished then is asked about once more and no longer followed.
pub(super) const RUN_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Device sign-in wait (`auth wait --timeout`) and its process budget: one non-looping wait while the user completes OAuth.
const SIGN_IN_WAIT_WINDOW: &str = "10m";
const SIGN_IN_WAIT_PROCESS_TIMEOUT: Duration = Duration::from_secs(11 * 60);
/// The process budget of one query for a run (`operation wait --timeout=0` queries once).
const QUERY_PROCESS_TIMEOUT: Duration = Duration::from_secs(90);
const QUERY_ONCE: &str = "0";
/// A run whose job holds a lane slot is queried after each such pause, a picture by [`picture_pause`]. One without a slot,
/// or whose query brought no answer, is queried after a pause that doubles from this to the most.
const FOLLOW_PAUSE_FIRST: Duration = Duration::from_secs(30);
pub(super) const FOLLOW_PAUSE_MOST: Duration = Duration::from_secs(10 * 60);
/// When pictures finish after their submission. 740 picture jobs of this lane without a cutout took 30 s at the least, half
/// of them 51 s, all but 6 less than 100 s; about 10 s of that go to the steps around the run.
const PICTURES_FROM: Duration = Duration::from_secs(20);
const PICTURES_UNTIL: Duration = Duration::from_secs(90);
/// The pause between two queries of a picture run in that time.
const PICTURE_PAUSE: Duration = Duration::from_secs(7);
/// How long a job gives a charged run before it ends as timed out, the run then asked about late every
/// [`FOLLOW_PAUSE_MOST`]. 350 picture jobs of this lane ended within 216 s, the longest batch of 20 upscales within 30
/// minutes of its first result, and a finished file may take [`DOWNLOAD_RETRY`] more.
const IMAGE_RUN_LIMIT: Duration = Duration::from_secs(60 * 60);
/// The same for a video or a sound, none measured here: twice a picture's, as its lane slot is, and past the 30 to 90
/// minutes other video clients allow.
const CLIP_RUN_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);
/// How long a result whose fetch fails in passing is fetched again. Dreamina answered HTTP 504 for finished files it handed
/// over on the next fetch, the soonest of those half an hour later; when the file is ready sooner is not known.
const DOWNLOAD_RETRY: Duration = Duration::from_secs(30 * 60);
/// How many runs query Dreamina at once; the others wait their turn.
const FOLLOWERS: usize = 2;
/// What Dreamina's risk control answers a submission with. Seen on 40 submissions, none of which ran.
const RISK_REJECTED: &str = "Risk control rejected the request";
/// The service's code for an operation whose outcome it cannot confirm, and the cause it names when it has no record.
const OUTCOME_UNCONFIRMED: i64 = 40012;
const NO_RECORD: &str = "no current record of this submission";
/// The states of a run that has not ended.
const STATES_GOING_ON: [&str; 3] = ["submitted", "running", "unknown"];
/// The nodes one `node ls` page holds, and the furthest it can start.
const NODE_PAGE: usize = 50;
const NODE_OFFSET_MOST: usize = 1000;

const NOT_INSTALLED: &str = "The Dreamina CLI (dreamina-canvas) is not installed.";
const NOT_CONNECTED: &str = "Dreamina is not connected. Connect it in Extensions → Connectors.";
const PAYER_SWITCHED: &str = "The Dreamina account or space chosen in Mixdog changed after this job was started, so it was not charged to the one chosen now. Nothing was spent. Start it again to run it there.";
const SIGN_IN_AGAIN: &str = "Dreamina needs you to sign in again. Reconnect it in Extensions → Connectors.";
/// Why a charged run being followed waits: Dreamina answers about it only once the user signs in again.
const SIGN_IN_TO_COLLECT: &str = "Dreamina needs you to sign in again before it hands over this charged generation. Reconnect it in Extensions → Connectors; Mixdog keeps asking and collects the result once you have.";

/// The alphabet of the CLI's own node ids.
const NODE_ID_CHARS: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
/// The wording a price is measured with: Dreamina prices images and videos by model, mode and options, not by words.
const PRICE_PROMPT: &str = "price check";
/// Speech models the service lists but refuses to save a node for ("no supported execution route").
const UNROUTABLE_MODELS: [&str; 4] = ["elevenlabs_v3", "elevenlabs_v4", "minimax_speech_2.8_hd", "minimax_speech_2.8_turbo"];
/// The voices one `voice list` page holds at most.
const VOICE_PAGE: usize = 100;

/// How many references of each type a generation brings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    pub image: usize,
    pub video: usize,
    pub audio: usize,
}

impl Counts {
    fn total(&self) -> usize {
        self.image + self.video + self.audio
    }

    fn of(&self, media: &str) -> usize {
        match media {
            "video" => self.video,
            "audio" => self.audio,
            _ => self.image,
        }
    }
}

/// Runs file work as a job on the durability lane.
async fn on_disk<T: Send + 'static>(io: DurabilityIo, work: impl FnOnce(&InLane<DurabilityIo>) -> std::io::Result<T> + Send + 'static) -> std::io::Result<T> {
    let job = io.submit_wait(&CancellationToken::new(), work).await.map_err(|error| std::io::Error::other(format!("lane job was not queued: {error:?}")))?;
    job.await.map_err(|_| std::io::Error::other("lane job was dropped"))?
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What Mixdog keeps about the connection (`<data>/media/dreamina.json`).
#[derive(Clone, Debug, PartialEq)]
struct Saved {
    connected: bool,
    credit_limit: i64,
    /// The working canvas generations are placed on; empty until the first one.
    project_id: String,
    /// The canvas web URL returned by `canvas create`, when known.
    canvas_url: String,
    /// The account connected in Mixdog, which pays for runs; only connecting changes it, and empty (not read when
    /// connecting) pays for none.
    account_key: String,
    /// The space the user chose in Mixdog to pay for runs: a team's id, or empty for their personal space, which pays
    /// until a team is chosen here. Only that choice changes it; a run the CLI would bill elsewhere is refused.
    space: String,
    /// The chosen team's name, as Dreamina gave it when it was chosen.
    space_name: String,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            connected: false,
            credit_limit: DEFAULT_CREDIT_LIMIT,
            project_id: String::new(),
            canvas_url: String::new(),
            account_key: String::new(),
            space: String::new(),
            space_name: String::new(),
        }
    }
}

impl Saved {
    fn from_json(value: &Value) -> Self {
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
        Self {
            connected: value["connected"].as_bool().unwrap_or(false),
            credit_limit: value["creditLimit"].as_i64().filter(|limit| *limit > 0).unwrap_or(DEFAULT_CREDIT_LIMIT),
            project_id: text("projectId"),
            canvas_url: text("canvasUrl"),
            account_key: text("accountKey"),
            space: text("space"),
            space_name: text("spaceName"),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "connected": self.connected,
            "creditLimit": self.credit_limit,
            "projectId": self.project_id,
            "canvasUrl": self.canvas_url,
            "accountKey": self.account_key,
            "space": self.space,
            "spaceName": self.space_name,
        })
    }

    /// The space chosen to pay for runs, as status shows it.
    fn chosen_space(&self) -> Value {
        if self.space.is_empty() { json!({ "kind": "personal" }) } else { json!({ "kind": "team", "teamId": self.space, "teamName": self.space_name }) }
    }
}

/// Process-wide set of live per-run scratch folders so another `Dreamina` instance on the same data directory
/// never sweeps an active run's scratch directory.
static ACTIVE_SCRATCH: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

/// Removes a per-run scratch folder on normal completion and on drop/abort so staged uploads and downloads are not leaked.
struct ScratchGuard {
    path: PathBuf,
    io: DurabilityIo,
    cleaned: bool,
}

impl ScratchGuard {
    fn new(scratch: &Path, io: DurabilityIo) -> Self {
        let path = scratch.join(uuid::Uuid::new_v4().simple().to_string());
        held(&ACTIVE_SCRATCH).insert(path.clone());
        Self { path, io, cleaned: false }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    async fn cleanup(mut self) {
        self.cleaned = true;
        let path = self.path.clone();
        let _ = on_disk(self.io, move |lane| mixdog_fsio::remove_dir_all(lane, &path)).await;
        held(&ACTIVE_SCRATCH).remove(&self.path);
    }
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        if self.cleaned {
            return;
        }
        let path = self.path.clone();
        let io = self.io;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let to_remove = path.clone();
                let _ = on_disk(io, move |lane| mixdog_fsio::remove_dir_all(lane, &to_remove)).await;
                held(&ACTIVE_SCRATCH).remove(&path);
            });
        } else {
            held(&ACTIVE_SCRATCH).remove(&path);
        }
    }
}

/// The credits that pay for a run and the space they belong to (`credits`, `{ kind, teamId?, teamName?, role? }`,
/// why they are unknown): the selected space's (`space current`), in a team space this member's allocation of the
/// team's. A CLI without spaces (before 1.5.2) runs on the personal account of `auth account`.
fn billed_space(account: &Value, space: &CliReply) -> (Value, Value, Option<String>) {
    let personal = || Some(&account["availableCredits"]).filter(|credits| !credits.is_null()).cloned().unwrap_or(Value::Null);
    if space.ok() {
        let data = space.data();
        let own = Some(&data["credits"]["available"]).filter(|credits| !credits.is_null()).cloned();
        if data["kind"] == "team" {
            let team = &data["team"];
            let credits = Some(&team["credits"]["available"]).filter(|credits| !credits.is_null()).cloned().or(own).unwrap_or(Value::Null);
            return (credits, json!({ "kind": "team", "teamId": team["teamId"], "teamName": team["name"], "role": team["role"] }), None);
        }
        return (own.unwrap_or_else(personal), json!({ "kind": "personal" }), None);
    }
    if space.exit == 2 {
        return (personal(), json!({ "kind": "personal" }), None);
    }
    (Value::Null, Value::Null, Some(bound_message(format!("Could not read the Dreamina space that pays for runs: {}", space.error_text()))))
}

/// Who the CLI would charge for a run now.
struct Payer {
    /// The signed-in account, as [`account_key_of`] names it.
    account: String,
    /// The team whose space pays, empty for the account's personal space.
    team: String,
    team_name: String,
    /// The canvas selected in that space.
    canvas: Option<String>,
    /// The CLI selects spaces (1.5.2 and later); one without them bills the personal space.
    spaces: bool,
}

/// Who a `space current` reply says would pay, the account read from `account` (an `auth account` reply's data) when
/// the reply does not name it; `None` when the CLI could not say.
fn payer_of(space: &CliReply, account: &Value) -> Option<Payer> {
    let spaces = space.ok();
    if !spaces && space.exit != 2 {
        return None;
    }
    let data = if spaces { space.data() } else { &Value::Null };
    let named = account_key_of(data);
    let team = if data["kind"] == "team" { &data["team"] } else { &Value::Null };
    Some(Payer {
        account: if named.is_empty() { account_key_of(account) } else { named },
        team: value_text(&team["teamId"]),
        team_name: value_text(&team["name"]),
        canvas: data["currentCanvas"]["canvas"]["projectId"].as_str().map(str::to_owned),
        spaces,
    })
}

/// Who pays for runs as the connection names it: the account and the space chosen in Mixdog; empty while not connected.
fn payer_key(saved: &Saved) -> String {
    if saved.connected { format!("{}\n{}", saved.account_key, saved.space) } else { String::new() }
}

/// How the user knows a space: a team by its name and id, the personal space by an empty id.
fn space_label(team: &str, name: &str) -> String {
    match (team, name) {
        ("", _) => "your personal space".to_owned(),
        (team, "") => format!("the team space {team}"),
        (team, name) => format!("the team space {name} ({team})"),
    }
}

/// Why runs are refused while the CLI would bill another account or space than the ones chosen in Mixdog: who would
/// pay, and the ways back.
fn payer_mismatch(saved: &Saved, payer: &Payer) -> Option<String> {
    if saved.account_key.is_empty() {
        return Some(
            "Mixdog does not know which Dreamina account was connected, so it charges none. Nothing was spent. Connect Dreamina again in Extensions → Connectors → Dreamina."
                .to_owned(),
        );
    }
    if payer.account != saved.account_key {
        return Some(
            "The Dreamina CLI is signed in to another account than the one connected in Mixdog, so it would charge that one. Nothing was spent. Connect Dreamina again in Extensions → Connectors → Dreamina to let this account pay, or sign the Dreamina CLI back in to the connected account."
                .to_owned(),
        );
    }
    let (team, name) = (&payer.team, &payer.team_name);
    if *team == saved.space {
        return None;
    }
    let (paying, chosen) = (space_label(team, name), space_label(&saved.space, &saved.space_name));
    let back = if saved.space.is_empty() { "personal".to_owned() } else { format!("team {}", saved.space) };
    Some(format!(
        "Dreamina would charge {paying}, but {chosen} is the space chosen in Mixdog. Nothing was spent. Choose {paying} in Extensions → Connectors → Dreamina, or switch the Dreamina CLI back with `{CLI_NAME} space use {back}`."
    ))
}

/// Stable identifier of the signed-in Dreamina account from `auth account`.
fn account_key_of(data: &Value) -> String {
    for key in ["accountId", "userId", "uid", "id", "displayName"] {
        if let Some(value) = data.get(key) {
            let text = value_text(value);
            if !text.is_empty() {
                return format!("{key}:{text}");
            }
        }
    }
    String::new()
}

/// A device sign-in the user is completing on the Dreamina site.
struct SignIn {
    url: String,
    code: String,
    expires_at: String,
    cancel: CancellationToken,
    /// Why it ended without a sign-in.
    failure: Option<String>,
}

type CanvasFlight = Shared<BoxFuture<'static, Result<String, MediaFailure>>>;
#[derive(Clone)]
struct CatalogRead {
    rows: Vec<Value>,
    failed_kinds: Vec<&'static str>,
    failed_voice_models: Vec<String>,
    non_vip: bool,
    /// A rework's post-edit specification did not answer: the upscale models it names are missing.
    failed_specs: bool,
}
type CatalogFlight = Shared<BoxFuture<'static, Result<CatalogRead, CatalogFailure>>>;
type PriceFlight = Shared<BoxFuture<'static, Result<i64, MediaFailure>>>;

/// The connection's model rows, and the one read of them every caller in the meantime shares.
#[derive(Default)]
struct Catalog {
    rows: Option<Vec<Value>>,
    warning: Option<String>,
    reading: Option<CatalogFlight>,
    /// Earliest instant `models_with_warning()` may start another background re-read of a partial catalog.
    retry_after: Option<Instant>,
}

/// A read's rows with what it failed to list kept from the `previous` rows, and the warning of what is still missing.
fn merge_read(previous: Option<&[Value]>, mut partial: CatalogRead) -> (Vec<Value>, Option<String>) {
    if let Some(previous) = previous {
        for kind in &partial.failed_kinds {
            partial.rows.extend(previous.iter().filter(|row| row["type"] == *kind).cloned());
        }
        for model in &partial.failed_voice_models {
            if let Some(voices) = previous
                .iter()
                .find(|row| row["type"] == "audio" && row["model"] == *model)
                .and_then(|row| row.get("voices"))
                .filter(|voices| voices.as_array().is_some_and(|list| !list.is_empty()))
                .cloned()
                && let Some(row) = partial.rows.iter_mut().find(|row| row["type"] == "audio" && row["model"] == *model)
            {
                row["voices"] = voices;
            }
        }
        if partial.non_vip {
            without_vip_resolutions(&mut partial.rows);
        }
    }
    let missing_kind = partial.failed_kinds.iter().any(|kind| !partial.rows.iter().any(|row| row["type"] == *kind));
    let missing_voice_models: HashSet<&str> = partial
        .failed_voice_models
        .iter()
        .filter(|model| {
            partial
                .rows
                .iter()
                .find(|row| row["type"] == "audio" && row["model"] == model.as_str())
                .is_some_and(|row| !row.get("voices").is_some_and(|voices| voices.as_array().is_some_and(|list| !list.is_empty())))
        })
        .map(String::as_str)
        .collect();
    // Do not offer a voice-only speech model until at least one selectable voice has loaded.
    if !missing_voice_models.is_empty() {
        partial
            .rows
            .retain(|row| !(row["type"] == "audio" && row["model"].as_str().is_some_and(|model| missing_voice_models.contains(model)) && voice_only(row)));
    }
    let warning = (missing_kind || !missing_voice_models.is_empty() || partial.failed_specs)
        .then(|| "Some Dreamina models or voices could not be loaded yet. Reload models to retry.".to_owned());
    (partial.rows, warning)
}

type UploadCache = HashMap<(String, String), Arc<OnceCell<String>>>;

#[derive(Clone, Copy)]
struct PlaceOptions {
    timeout: Duration,
    background_discard: bool,
}

impl PlaceOptions {
    fn generation() -> Self {
        Self { timeout: DEFAULT_PROCESS_TIMEOUT, background_discard: false }
    }

    fn preview() -> Self {
        Self { timeout: PRICE_STEP_TIMEOUT, background_discard: true }
    }
}

pub struct Dreamina {
    cli: SharedCli,
    file: PathBuf,
    /// Where references and results pass through, one folder per generation.
    scratch: PathBuf,
    io: DurabilityIo,
    /// Serializes disk saves so a failed write never mutates in-memory state.
    save_lock: tokio::sync::Semaphore,
    /// The saved connection once read; each write stores the latest of it.
    saved: Arc<Mutex<Option<Saved>>>,
    /// The live model catalog: every price and generation of the connection uses it; a listing reads it again.
    catalog: Mutex<Catalog>,
    sign_in: Mutex<Option<SignIn>>,
    /// The installer of the update the CLI announced on the last status check, when its edition has one.
    update_available: Mutex<Option<(&'static str, &'static str)>>,
    /// Where this core's own update of an old CLI stands.
    auto_update: tokio::sync::watch::Sender<AutoUpdate>,
    /// The working canvas being created, so generations started together share it.
    creating: Mutex<Option<(u64, CanvasFlight)>>,
    /// The price Dreamina last named for each kind of generation ([`price_key`]), with expiry.
    prices: Mutex<HashMap<String, (i64, Instant)>>,
    /// In-flight preview quotes keyed by [`price_key`], so concurrent identical price checks share one CLI quote.
    pricing: Mutex<HashMap<String, (u64, PriceFlight)>>,
    /// Monotonic flight id for deduplicated canvas and price flights so stale tasks cannot clobber newer state.
    flight_seq: AtomicU64,
    /// Monotonic connection generation incremented on disconnect/account switch so stale canvas tasks never overwrite saved state.
    session_gen: AtomicU64,
    /// Overall preview-price deadline in milliseconds; defaults to `PRICE_BUDGET`.
    price_budget_ms: AtomicU64,
    /// Cooldown in milliseconds before `models_with_warning()` retries a partial catalog; defaults to `PARTIAL_CATALOG_RETRY_COOLDOWN`.
    catalog_retry_cooldown_ms: AtomicU64,
    /// Per video model, the resolutions a draft it makes can be promoted to (`None`: it makes no drafts).
    drafts: Mutex<HashMap<String, Option<Vec<String>>>>,
    /// What the installed CLI takes, as the last catalog read (or rework) found it in its `schema`.
    contract: Mutex<Option<Arc<Contract>>>,
    /// Counts the times the models were forgotten, so a read begun before is not kept after.
    models_gen: AtomicU64,
    /// The resource each reference became on a canvas, by canvas, type and content: a picture or clip used
    /// again there is not sent again, and uploads of the same one at once share the first.
    uploads: Mutex<UploadCache>,
    /// Ensures orphaned scratch directories left by a killed process are reaped once per startup.
    swept: OnceCell<()>,
    /// Held shared by every run from its payer check to its end, and alone by a space switch, a stopped recovery or the
    /// automatic CLI update.
    runs: tokio::sync::Semaphore,
    /// One turn to query Dreamina for a run.
    followers: tokio::sync::Semaphore,
    /// A run is asked about as soon as it is submitted; off outside tests.
    asks_at_once: std::sync::atomic::AtomicBool,
    /// The empty nodes last listed on each canvas, and when: read once for all the runs that ask at a time.
    empty_nodes: Mutex<HashMap<String, (mixdog_rt::time::Instant, HashSet<String>)>>,
    /// The one permit to list them.
    listing: tokio::sync::Semaphore,
}

/// One generation as the lane hands it over.
pub struct DreaminaRequest<'a> {
    pub kind: &'a str,
    pub model: &'a str,
    pub prompt: &'a str,
    pub options: &'a Value,
    pub references: Vec<ImageReference>,
    /// Video and audio clips: a rework's source, or references a generation follows.
    pub clips: Vec<MediaClip>,
    pub cancel: &'a CancellationToken,
    pub progress: &'a (dyn Fn(f64) + Send + Sync),
}

fn counts_of(images: usize, clips: &[MediaClip]) -> Counts {
    let count = |kind: &str| clips.iter().filter(|clip| clip.kind == kind).count();
    Counts { image: images, video: count("video"), audio: count("audio") }
}

impl DreaminaRequest<'_> {
    fn counts(&self) -> Counts {
        counts_of(self.references.len(), &self.clips)
    }
}

/// A run Dreamina accepted and that is journaled, with what following it to its end needs: none of what it uploaded.
enum Accepted {
    Node(NodeRun),
    Single(SingleRun),
    Batch { submission: DreaminaSubmission, persist_key: String, taken: bool },
}

/// A generation's node run.
struct NodeRun {
    submission: DreaminaSubmission,
    persist_key: String,
    managed: bool,
    cut_out: bool,
    limit: i64,
    total: i64,
    taken: bool,
}

/// A rework or a promotion: one run whose result is downloaded, charged on `charge_node` when it names one.
struct SingleRun {
    submission: DreaminaSubmission,
    persist_key: String,
    managed: bool,
    credits: Option<i64>,
    charge_node: Option<String>,
    taken: bool,
}

/// What a generation's price depends on for one account: everything but its wording and the content of its
/// references. Speech is priced by what it reads, so its words count.
fn price_key(account_key: &str, kind: &str, model: &str, mode: &Value, flags: &[String], counts: Counts, prompt: &str) -> String {
    let words = if kind == "audio" { prompt } else { "" };
    format!(
        "{account_key}\0{kind}\n{model}\n{}\n{}\n{}/{}/{}\n{words}",
        mode["name"].as_str().unwrap_or_default(),
        flags.join(" "),
        counts.image,
        counts.video,
        counts.audio
    )
}

fn arg(text: impl Into<String>) -> String {
    text.into()
}

/// The `MediaJobs` id a run is journaled under, when a job manages it.
fn job_id(options: &Value) -> Option<&str> {
    options.get(JOB_ID_OPTION).and_then(Value::as_str).filter(|id| !id.is_empty())
}

fn not_connected_catalog() -> CatalogFailure {
    CatalogFailure { code: Some("MEDIA_LANE_UNAUTHENTICATED".to_owned()), timed_out: false, message: Some(NOT_CONNECTED.to_owned()) }
}

/// A catalog that could not be read, as the failure of the price or run that needed it.
fn catalog_unavailable(failure: CatalogFailure, fallback: &str) -> MediaFailure {
    let code = failure.code.unwrap_or_else(|| "MEDIA_CATALOG_UNAVAILABLE".to_owned());
    MediaFailure::new(failure.message.unwrap_or_else(|| fallback.to_owned()), &code)
}

/// Why following a paid run ended without its result.
enum Unfollowed {
    /// Canceled here: the run itself goes on.
    Canceled,
    /// Dreamina refused the submission: nothing was made.
    Refused,
    /// Dreamina holds no record of it and says it could be submitted again.
    Unknown,
    /// Not known to have finished when asked about for the last time (why that question went unanswered).
    Unfinished(Option<String>),
    /// No result within the time its job gives a run: it is asked about late.
    TimedOut,
    /// Asked about late, Dreamina wants the user to sign in first.
    SignedOut,
}

impl Unfollowed {
    /// As the job's failure; `said` is the run's [`DreaminaSubmission::said`].
    fn failure(self, said: Option<&str>) -> MediaFailure {
        match self {
            Self::Canceled => already_submitted(),
            Self::Refused => refused_by_dreamina(said),
            Self::Unknown => unknown_to_dreamina(said),
            Self::Unfinished(unanswered) => unfinished_in_retention(unanswered),
            Self::TimedOut => timed_out(),
            Self::SignedOut => MediaFailure::new(SIGN_IN_TO_COLLECT, "MEDIA_LANE_UNAUTHENTICATED"),
        }
    }
}

/// Says on a followed run's job that it waits for the user to sign in to Dreamina while Dreamina asks for that, and
/// unsays it once Dreamina answers otherwise or the following ends.
struct SignInWait {
    job: Option<Arc<dyn SubmissionHook>>,
    said: bool,
}

impl SignInWait {
    fn say(&mut self, waiting: bool) {
        if waiting != self.said {
            self.said = waiting;
            if let Some(job) = &self.job {
                job.waits_for_sign_in(waiting.then_some(SIGN_IN_TO_COLLECT));
            }
        }
    }
}

impl Drop for SignInWait {
    fn drop(&mut self) {
        self.say(false);
    }
}

/// Whether the job ends because Dreamina refused its submission, so that nothing was made.
fn is_refused(failure: &MediaFailure) -> bool {
    failure.code.as_deref() == Some(MEDIA_REFUSED)
}

/// A submission to follow to its end.
struct Followed<'a> {
    /// The key its job is known by.
    key: &'a str,
    submit: &'a str,
    project: &'a str,
    /// The generation's own node, which stays empty while nothing was made; none for a run on a finished work.
    node: Option<&'a str>,
    /// The error its submission was answered with, and when (epoch ms).
    said: Option<&'a str>,
    said_at: Option<i64>,
    /// Dreamina answered the submission, made just now, as taken.
    taken: bool,
    /// It makes pictures, which end in the time [`picture_pause`] goes by.
    picture: bool,
}

impl<'a> Followed<'a> {
    fn of(key: &'a str, sub: &'a DreaminaSubmission) -> Self {
        let node = (sub.kind == "node").then_some(sub.node_id.as_str());
        Self { key, submit: &sub.submit_id, project: &sub.project_id, node, said: sub.said.as_deref(), said_at: sub.said_at, taken: false, picture: false }
    }

    fn cutout(key: &'a str, cutout: &'a CutoutSubmission) -> Self {
        Self {
            key,
            submit: &cutout.submit_id,
            project: &cutout.project_id,
            node: None,
            said: cutout.said.as_deref(),
            said_at: cutout.said_at,
            taken: false,
            picture: false,
        }
    }
}

/// When the reply says Dreamina holds no record of the submission, whether it says the run could be submitted again
/// (`submission.resubmittable`). The CLI says it in `submission.state`, or as an unconfirmed outcome without data. Its
/// recovery guide reads a missing `submission` as accepted.
fn absent(reply: &CliReply) -> Option<bool> {
    let submission = &reply.data()["submission"];
    if submission["state"] == "absent" {
        return Some(submission["resubmittable"] == true);
    }
    let mut causes = reply.body["error"]["diagnostics"].as_array().into_iter().flatten().filter_map(|cause| cause["detail"].as_str());
    (reply.code() == Some(OUTCOME_UNCONFIRMED) && causes.any(|cause| cause.contains(NO_RECORD))).then_some(false)
}

fn bound_message(text: String) -> String {
    mixdog_js::slice_utf16(&text, MAX_ERROR_CHARS)
}

/// Parses a provider-reported progress value into a percentage in `(0, 99]`.
fn progress_percent(value: &Value, ratio_hint: bool, percent_hint: bool) -> Option<f64> {
    let (raw, had_percent_sign, float_only) = match value {
        Value::Number(number) => (number.as_f64()?, false, number.is_f64() && number.as_i64().is_none() && number.as_u64().is_none()),
        Value::String(text) => {
            let trimmed = text.trim();
            let (stripped, had_sign) = match trimmed.strip_suffix('%') {
                Some(rest) => (rest.trim(), true),
                None => (trimmed, false),
            };
            let parsed = stripped.parse::<f64>().ok()?;
            let float_only = stripped.contains('.') && parsed == 1.0;
            (parsed, had_sign, float_only)
        }
        _ => return None,
    };
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    let percent = if ratio_hint {
        raw * 100.0
    } else if percent_hint || had_percent_sign {
        raw
    } else if raw < 1.0 {
        raw * 100.0
    } else if float_only && raw == 1.0 {
        100.0
    } else {
        raw
    };
    if !percent.is_finite() || percent < 1.0 {
        return None;
    }
    Some(percent.clamp(1.0, 99.0))
}

fn object_progress_percent(object: &Map<String, Value>) -> Option<f64> {
    const FIELDS: [(&str, bool, bool); 5] =
        [("progress", false, false), ("percent", false, true), ("percentage", false, true), ("progressPercent", false, true), ("progressRatio", true, false)];
    for (key, ratio_hint, percent_hint) in FIELDS {
        if let Some(value) = object.get(key)
            && let Some(pct) = progress_percent(value, ratio_hint, percent_hint)
        {
            return Some(pct);
        }
    }
    None
}

/// Extracts provider-reported wait progress as a `(0.01..=0.99)` fraction for [`MediaJobs`],
/// returning `None` when the provider reports nothing or zero so the UI stays indeterminate.
pub(super) fn operation_progress(reply: &CliReply) -> Option<f64> {
    let data = reply.data();
    let candidates = [data, &data["operation"], &data["task"], &reply.body["error"]["data"], &reply.body["error"]["details"], &reply.body];
    for candidate in candidates {
        if let Some(object) = candidate.as_object()
            && let Some(pct) = object_progress_percent(object)
        {
            return Some(pct / 100.0);
        }
    }
    for candidate in candidates {
        let Some(resources) = candidate.get("resources").and_then(Value::as_array) else { continue };
        let reported: Vec<f64> = resources.iter().filter_map(|item| item.as_object().and_then(object_progress_percent)).collect();
        if !reported.is_empty() {
            let avg = reported.iter().sum::<f64>() / reported.len() as f64;
            return Some(avg.clamp(1.0, 99.0) / 100.0);
        }
    }
    None
}

fn credit_limit_failure(what: &str, cost: Option<i64>, limit: i64) -> MediaFailure {
    let subject = match what {
        "the promotion" => "This promotion",
        "the rework" => "This rework",
        _ => "This generation",
    };
    let message = match cost {
        Some(total) => format!(
            "{subject} costs up to {total} credits, above the limit of {limit} credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina."
        ),
        None => format!(
            "{subject} costs more than the limit of {limit} credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina."
        ),
    };
    MediaFailure::new(message, "MEDIA_CREDIT_LIMIT")
}

/// Whether a picture asked for on a transparent background is cut out from it once made: the mode it ran in
/// took no `--background` of its own.
fn cuts_out(kind: &str, options: &Value, flags: &[String]) -> bool {
    kind == "image" && options["background"] == "transparent" && !flags.iter().any(|flag| flag == "--background=transparent")
}

fn check_credit_limit(cut_out: bool, total: i64, limit: i64) -> Result<(), MediaFailure> {
    if total > limit {
        return Err(credit_limit_failure("the generation", Some(total), limit));
    }
    if cut_out && total >= limit {
        return Err(MediaFailure::new(
            format!(
                "This transparent generation costs up to {total} credits plus background removal, which leaves no room under the limit of {limit} credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina."
            ),
            "MEDIA_CREDIT_LIMIT",
        ));
    }
    Ok(())
}

/// A refused or failed CLI step, worded for the job's tile.
fn step_failure(step: &str, reply: &CliReply) -> MediaFailure {
    if reply.exit == EXIT_LOGIN_REQUIRED {
        return MediaFailure::new(SIGN_IN_AGAIN, "MEDIA_LANE_UNAUTHENTICATED");
    }
    MediaFailure::new(bound_message(format!("Dreamina could not {step}: {}", reply.error_text())), "MEDIA_UPSTREAM_FAILED")
}

fn gone(reply: &CliReply) -> bool {
    reply.code() == Some(CANVAS_GONE)
}

/// How long a job of `kind` gives a charged run before it ends as timed out.
pub(super) fn run_limit(kind: &str) -> Duration {
    if kind == "image" { IMAGE_RUN_LIMIT } else { CLIP_RUN_LIMIT }
}

/// A pause of the series that doubles from [`FOLLOW_PAUSE_FIRST`] to [`FOLLOW_PAUSE_MOST`], after `pause`.
fn next_pause(pause: Duration) -> Duration {
    (pause * 2).clamp(FOLLOW_PAUSE_FIRST, FOLLOW_PAUSE_MOST)
}

/// The pause before the next query of a picture run submitted `ago`: none is made before [`PICTURES_FROM`], then one each
/// [`PICTURE_PAUSE`] until [`PICTURES_UNTIL`], after which it is one of the longer pauses.
fn picture_pause(ago: Duration) -> Option<Duration> {
    (ago < PICTURES_UNTIL).then(|| PICTURE_PAUSE.max(PICTURES_FROM.saturating_sub(ago)))
}

/// The network causes CLI 1.5.2 names for a failed transfer. Its contract (`schema resource download`) publishes no code
/// for them but exit 1, which it declares for every failure that is not the request's or a missing sign-in.
static PASSING_CAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"The download service returned HTTP status 5\d\d\.",
        r"|The (?:network )?request timed out\.",
        r"|A network operation failed\.",
        r"|A connection to the service could not be established\.",
        r"|The network connection (?:could not be established|was (?:aborted|refused|reset))\.",
        r"|The connection closed while sending data\.",
        r"|The data stream ended unexpectedly\.",
        r"|The destination network or host is unreachable\.",
        r"|The service address could not be resolved\.",
        r"|The proxy connection failed\.",
    ))
    .expect("constant pattern")
});

/// Whether a failed fetch of a result may go through when repeated: it ran out of time or names a cause of the network or
/// the download service. Fetching spends nothing and changes nothing on Dreamina.
fn fetch_failed_in_passing(reply: &CliReply) -> bool {
    reply.timed_out || (reply.exit == EXIT_FAILED && PASSING_CAUSE.is_match(&reply.error_text()))
}

/// The resources an ended operation made, or why it made none.
fn succeeded(operation: &Value) -> Result<Vec<String>, MediaFailure> {
    let resources = operation["resources"].as_array().map(Vec::as_slice).unwrap_or_default();
    let made: Vec<String> = resources
        .iter()
        .filter(|resource| resource["state"] == "succeeded")
        .filter_map(|resource| resource["resourceId"].as_str())
        .map(str::to_owned)
        .collect();
    if !made.is_empty() {
        return Ok(made);
    }
    let reasons: Vec<&str> = resources.iter().filter_map(|resource| resource["message"].as_str()).collect();
    let state = operation["state"].as_str().unwrap_or("unknown");
    let message = if reasons.is_empty() {
        format!("Dreamina finished without a result ({state}).")
    } else {
        bound_message(format!("Dreamina: {}", redact_cli_text(&reasons.join(" "))))
    };
    Err(MediaFailure::new(message, "MEDIA_UPSTREAM_FAILED"))
}

/// A node id chosen before the node exists, so a lost reply still leaves its id to delete.
fn node_id() -> String {
    let random = uuid::Uuid::new_v4();
    let tail: String = random.as_bytes().iter().take(10).map(|byte| NODE_ID_CHARS[usize::from(*byte) % NODE_ID_CHARS.len()] as char).collect();
    format!("node_{tail}")
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// The file extension an upload is staged under: the CLI reads the media type from it.
fn extension(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/aac" => "aac",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        _ if mime.starts_with("video/") => "mp4",
        _ if mime.starts_with("audio/") => "mp3",
        _ => "png",
    }
}

/// The media type of a downloaded result: what the service said, else its file name.
fn result_mime(content_type: &str, path: &Path) -> String {
    let stated = content_type.split(';').next().unwrap_or_default().trim();
    if ["image/", "video/", "audio/"].iter().any(|kind| stated.starts_with(kind)) {
        return stated.to_owned();
    }
    let extension = path.extension().map(|ext| ext.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        _ => "image/png",
    }
    .to_owned()
}

enum Placed {
    Done,
    CanvasGone,
}

/// What a rework starts from: a reference image, a video clip, or a picture just made.
enum Source<'a> {
    Image(&'a ImageReference),
    Clip(&'a MediaClip),
    Made(&'a MediaOutput),
}

impl Source<'_> {
    fn kind(&self) -> &'static str {
        match self {
            Self::Image(_) | Self::Made(_) => "image",
            Self::Clip(clip) => clip.kind,
        }
    }

    fn mime(&self) -> &str {
        match self {
            Self::Image(image) => image.mime(),
            Self::Clip(clip) => &clip.mime,
            Self::Made(picture) => &picture.mime,
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Self::Image(image) => image.bytes(),
            Self::Clip(clip) => &clip.bytes,
            Self::Made(picture) => &picture.bytes,
        }
    }
}

/// The title a rework's source is saved under, as a generation's node is named by its prompt; the canvas's
/// name for a work without one, Dreamina saving no image node untitled.
fn source_title(prompt: &str) -> String {
    let title = mixdog_js::slice_utf16(prompt.trim(), 60);
    if title.trim().is_empty() { CANVAS_NAME.to_owned() } else { title }
}

static QUOTED_COST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:quoted(?:\s+maximum)?\s+credit\s+cost|quoted\s+cost|max(?:imum)?\s+credits?|credit\s+cost)\s*(?:of\s+|is\s+|[:=]\s*|\(\s*)?(\d+)")
        .expect("constant pattern")
});
static CREDITS_OVER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(\d+)\s+credits?\s+(?:exceeds?|is\s+above|above|over)\b").expect("constant pattern"));

fn text_names_credit_ceiling(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("ceiling") && (lower.contains("exceed") || lower.contains("above") || lower.contains("over"))
}

fn error_names_credit_ceiling(error: &Value) -> bool {
    let Some(object) = error.as_object() else { return false };
    if ["code", "message", "detail"].iter().filter_map(|key| object.get(*key).and_then(Value::as_str)).any(text_names_credit_ceiling) {
        return true;
    }
    object.get("diagnostics").and_then(Value::as_array).into_iter().flatten().any(error_names_credit_ceiling)
}

fn is_credit_ceiling_refusal(run: &CliReply, item: &Value) -> bool {
    error_names_credit_ceiling(&item["error"]) || error_names_credit_ceiling(&run.body["error"]) || (!run.ok() && text_names_credit_ceiling(&run.error_text()))
}

fn credit_cost_in(value: &Value, limit: i64) -> Option<i64> {
    const KEYS: [&str; 8] = ["totalMaxCredits", "quotedMaxCredits", "maxCredits", "quotedCredits", "requiredCredits", "estimatedCredits", "creditCost", "cost"];
    let object = value.as_object()?;
    for key in KEYS {
        let parsed = object.get(key).and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse::<i64>().ok()));
        if let Some(cost) = parsed.filter(|cost| *cost > limit) {
            return Some(cost);
        }
    }
    None
}

fn reported_credit_cost(run: &CliReply, item: &Value, limit: i64) -> Option<i64> {
    let error = &run.body["error"];
    let item_error = &item["error"];
    let candidates = [item, item_error, &item_error["details"], &item_error["data"], run.data(), error, &error["details"], &error["data"]];
    if let Some(cost) = candidates.into_iter().find_map(|value| credit_cost_in(value, limit)) {
        return Some(cost);
    }
    let diagnostics = error["diagnostics"].as_array().into_iter().flatten().chain(item_error["diagnostics"].as_array().into_iter().flatten());
    for entry in diagnostics {
        if let Some(cost) = [entry, &entry["details"], &entry["data"]].into_iter().find_map(|value| credit_cost_in(value, limit)) {
            return Some(cost);
        }
    }
    let run_error = (!run.ok()).then(|| run.error_text());
    let item_details = item_error["diagnostics"].as_array().into_iter().flatten().filter_map(|entry| entry["detail"].as_str());
    for text in [item_error["message"].as_str(), run_error.as_deref()].into_iter().flatten().chain(item_details) {
        for pattern in [&*QUOTED_COST_RE, &*CREDITS_OVER_RE] {
            if let Some(cost) = pattern.captures(text).and_then(|c| c.get(1)).and_then(|m| m.as_str().parse::<i64>().ok()).filter(|cost| *cost > limit) {
                return Some(cost);
            }
        }
    }
    None
}

/// Why a submission that answered at once ran nothing: the item's own error, or a CLI exit that stops
/// before anything runs. Any other end leaves the outcome open: it is followed by its submission id.
fn refusal(key: &str, run: &CliReply, item: &Value, what: &str, limit: i64) -> Option<MediaFailure> {
    let failure = if run.ok() {
        let message = item["error"]["message"].as_str().filter(|_| item["state"] != "unknown")?;
        if message.contains(RISK_REJECTED) {
            refused_by_dreamina(Some(&redact_cli_text(message)))
        } else if is_credit_ceiling_refusal(run, item) {
            credit_limit_failure(what, reported_credit_cost(run, item, limit), limit)
        } else {
            MediaFailure::new(bound_message(format!("Dreamina refused {what}: {}", redact_cli_text(message))), "MEDIA_UPSTREAM_FAILED")
        }
    } else if run.exit == EXIT_LOGIN_REQUIRED {
        step_failure(&format!("start {what}"), run)
    } else if EXITS_NOT_RUN.contains(&run.exit) {
        if run.error_text().contains(RISK_REJECTED) {
            refused_by_dreamina(Some(&run.error_text()))
        } else if is_credit_ceiling_refusal(run, item) {
            credit_limit_failure(what, reported_credit_cost(run, item, limit), limit)
        } else {
            step_failure(&format!("start {what}"), run)
        }
    } else {
        return None;
    };
    if is_refused(&failure) {
        tell_job(key, |job| job.refused(&format!("{RISK_REJECTED}.")));
    }
    Some(failure)
}

/// How Dreamina answered a submission that [`refusal`] leaves open.
struct Answer {
    /// A run of it was accepted without an error.
    taken: bool,
    /// The error, kept to settle whether it ran, and when it came (epoch ms).
    said: Option<String>,
    said_at: Option<i64>,
}

/// Reads that answer and tells the job.
fn unclear_answer(key: &str, run: &CliReply) -> Answer {
    if run.ok() {
        // A promotion answers with its one run instead of `items`.
        let accepted = |item: &Value| item["error"].is_null() && item["state"] != "unknown";
        let taken = run.data()["items"].as_array().map_or_else(|| accepted(run.data()), |items| items.iter().any(accepted));
        if taken {
            tell_job(key, |job| job.taken());
        }
        return Answer { taken, said: None, said_at: None };
    }
    let said = run.body["error"].is_object().then(|| run.error_text()).filter(|said| !said.is_empty());
    match &said {
        Some(said) if said.contains(RISK_REJECTED) => tell_job(key, |job| job.refused(said)),
        _ => tell_job(key, |job| job.unclear()),
    }
    let said_at = said.is_some().then(super::store::now_ms);
    Answer { taken: false, said, said_at }
}

impl Dreamina {
    pub fn new(cli: Arc<dyn DreaminaCli>, data_dir: &Path, io: DurabilityIo) -> Arc<Self> {
        Self::starting(cli, data_dir, io, true)
    }

    /// `update_cli`: whether this start updates a connected CLI older than [`LOWEST_CLI_VERSION`].
    pub(super) fn starting(cli: Arc<dyn DreaminaCli>, data_dir: &Path, io: DurabilityIo, update_cli: bool) -> Arc<Self> {
        let folder = data_dir.join("media");
        let dreamina = Arc::new(Self {
            cli: SharedCli { inner: cli, uses: tokio::sync::Semaphore::new(GATE_PERMITS as usize), released: tokio::sync::Notify::new() },
            file: folder.join("dreamina.json"),
            scratch: folder.join("dreamina"),
            io,
            save_lock: tokio::sync::Semaphore::new(1),
            saved: Arc::default(),
            catalog: Mutex::default(),
            sign_in: Mutex::default(),
            update_available: Mutex::default(),
            auto_update: tokio::sync::watch::Sender::new(if update_cli { AutoUpdate::Pending } else { AutoUpdate::LeftAlone }),
            creating: Mutex::default(),
            prices: Mutex::default(),
            pricing: Mutex::default(),
            flight_seq: AtomicU64::new(1),
            session_gen: AtomicU64::new(1),
            price_budget_ms: AtomicU64::new(PRICE_BUDGET.as_millis() as u64),
            catalog_retry_cooldown_ms: AtomicU64::new(PARTIAL_CATALOG_RETRY_COOLDOWN.as_millis() as u64),
            drafts: Mutex::default(),
            contract: Mutex::default(),
            models_gen: AtomicU64::new(0),
            uploads: Mutex::default(),
            swept: OnceCell::new(),
            runs: tokio::sync::Semaphore::new(GATE_PERMITS as usize),
            followers: tokio::sync::Semaphore::new(FOLLOWERS),
            asks_at_once: std::sync::atomic::AtomicBool::new(false),
            empty_nodes: Mutex::default(),
            listing: tokio::sync::Semaphore::new(1),
        });
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let this = dreamina.clone();
            handle.spawn(async move {
                this.ensure_scratch_swept().await;
            });
            if update_cli {
                let this = dreamina.clone();
                handle.spawn(async move { this.update_old_cli().await });
            }
        }
        dreamina
    }

    fn media_dir(&self) -> PathBuf {
        self.file.parent().unwrap_or(Path::new(".")).to_path_buf()
    }

    /// Removes orphaned per-run scratch folders left behind by killed runs, leaving any active run's folder intact.
    pub(super) async fn sweep_scratch(&self) {
        let scratch = self.scratch.clone();
        let _ = on_disk(self.io, move |lane| {
            // `<data>/media/dreamina`.
            let data = scratch.ancestors().nth(2).unwrap_or(&scratch);
            if mixdog_statefile::link_below(lane, data, &scratch).is_some() {
                return Ok(());
            }
            let entries = match mixdog_fsio::read_dir(lane, &scratch) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if held(&ACTIVE_SCRATCH).contains(&path) {
                    continue;
                }
                let is_dir = entry.file_type(lane).map(|kind| kind.is_dir()).unwrap_or(false);
                if is_dir {
                    let _ = mixdog_fsio::remove_dir_all(lane, &path);
                } else {
                    let _ = mixdog_fsio::remove_file(lane, &path);
                }
            }
            Ok(())
        })
        .await;
    }

    async fn ensure_scratch_swept(&self) {
        let _ = self
            .swept
            .get_or_init(|| async {
                self.sweep_scratch().await;
            })
            .await;
    }

    fn price_budget(&self) -> Duration {
        Duration::from_millis(self.price_budget_ms.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(super) fn set_price_budget(&self, budget: Duration) {
        self.price_budget_ms.store(budget.as_millis().max(1) as u64, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(super) fn set_asks_at_once(&self, at_once: bool) {
        self.asks_at_once.store(at_once, Ordering::Relaxed);
    }

    fn catalog_retry_cooldown(&self) -> Duration {
        Duration::from_millis(self.catalog_retry_cooldown_ms.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(super) fn set_catalog_retry_cooldown(&self, cooldown: Duration) {
        self.catalog_retry_cooldown_ms.store(cooldown.as_millis() as u64, Ordering::Relaxed);
    }

    async fn call(&self, args: &[&str]) -> CliReply {
        self.cli.run(args.iter().map(|text| (*text).to_owned()).collect(), DEFAULT_PROCESS_TIMEOUT, None).await
    }

    /// Who pays for a run started now: the account and space chosen in Mixdog, bound to a job when it is submitted.
    pub(super) async fn payer(&self) -> String {
        payer_key(&self.saved().await)
    }

    async fn saved(&self) -> Saved {
        if let Some(saved) = held(&self.saved).clone() {
            return saved;
        }
        let path = self.file.clone();
        let loaded = on_lane(self.io, move || read_content(&path))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .map(|value| Saved::from_json(&value))
            .unwrap_or_default();
        held(&self.saved).get_or_insert(loaded).clone()
    }

    /// Changes the saved connection and writes it; in-memory state updates only after the save succeeds.
    async fn update(&self, change: impl FnOnce(&mut Saved)) -> Result<Saved, String> {
        self.update_checked(None, change).await
    }

    async fn update_checked(&self, expected_gen: Option<u64>, change: impl FnOnce(&mut Saved)) -> Result<Saved, String> {
        let _guard = self.save_lock.acquire().await.map_err(|_| "The Dreamina connection could not be saved.".to_owned())?;
        if let Some(generation) = expected_gen
            && self.session_gen.load(Ordering::Acquire) != generation
        {
            return Err("Dreamina connection changed while creating its canvas.".to_owned());
        }
        let mut next = self.saved().await;
        change(&mut next);
        let (to_write, path) = (next.to_json(), self.file.clone());
        let job = self
            .io
            .submit_wait(&CancellationToken::new(), move |proof| write_json(proof, &path, &to_write, &Opts { lock: true, fsync_dir: true, ..Opts::default() }))
            .await
            .map_err(|error| format!("The Dreamina connection could not be saved ({error:?})."))?;
        job.await
            .map_err(|_| "The Dreamina connection could not be saved.".to_owned())?
            .map_err(|error| format!("The Dreamina connection could not be saved: {error}"))?;
        *held(&self.saved) = Some(next.clone());
        Ok(next)
    }

    /// Whether the user connected Dreamina to Mixdog (a file read, never a CLI call).
    pub async fn connected(&self) -> bool {
        self.saved().await.connected
    }

    /// Brings a connected CLI older than [`LOWEST_CLI_VERSION`] up to date with its edition's known installer: once, at the
    /// first moment no call, run or still journaled charged run of this core needs the CLI. A failure keeps the old CLI
    /// and offers the update on the connector instead.
    async fn update_old_cli(&self) {
        let outcome = self.update_if_old().await;
        self.auto_update.send_replace(outcome);
    }

    async fn update_if_old(&self) -> AutoUpdate {
        if self.installer_for_old_cli().await.is_none() {
            return AutoUpdate::LeftAlone;
        }
        loop {
            let mut journal = std::pin::pin!(JOURNAL_CHANGED.notified());
            journal.as_mut().enable();
            if let Some(_alone) = self.alone_with_cli().await {
                // Decided again now: while it waited the user may have disconnected, updated or changed edition.
                let Some((terminal, command)) = self.installer_for_old_cli().await else {
                    return AutoUpdate::LeftAlone;
                };
                if let Err(error) = self.cli.inner.install(terminal, command).await {
                    return AutoUpdate::Failed(error, (terminal, command));
                }
                // An installer that delivered nothing can still exit 0 (`curl … | bash`).
                let version = self.cli.inner.run(vec![arg("version")], DEFAULT_PROCESS_TIMEOUT, None).await;
                if below_lowest(&version) != Some(false) {
                    let found =
                        version.data()["version"].as_str().filter(|_| version.ok()).map_or_else(|| "no version".to_owned(), |found| format!("version {found}"));
                    let error =
                        bound_message(format!("The Dreamina CLI installer finished, but the CLI still reports {found}, not {LOWEST_CLI_VERSION} or later."));
                    return AutoUpdate::Failed(error, (terminal, command));
                }
                *held(&self.update_available) = None;
                self.forget_models();
                return AutoUpdate::Installed;
            }
            self.auto_update.send_replace(AutoUpdate::Waiting);
            tokio::select! {
                () = journal => {}
                () = self.cli.released.notified() => {}
            }
        }
    }

    /// The installer of the edition now answering, when Dreamina is connected and its CLI is installed and reports a
    /// version below [`LOWEST_CLI_VERSION`]; none leaves it alone. Asked outside the CLI's hold, which is this update's to
    /// take or already its own.
    async fn installer_for_old_cli(&self) -> Option<(&'static str, &'static str)> {
        if !self.connected().await || !self.cli.installed().await {
            return None;
        }
        let version = self.cli.inner.run(vec![arg("version")], DEFAULT_PROCESS_TIMEOUT, None).await;
        update_command(&version).filter(|_| below_lowest(&version) == Some(true))
    }

    /// The runs and the CLI held alone while no charged run is journaled; none while anything else holds either, or the
    /// journal holds a run or cannot be read.
    async fn alone_with_cli(&self) -> Option<(tokio::sync::SemaphorePermit<'_>, tokio::sync::SemaphorePermit<'_>)> {
        // Read once without the runs held, so a space switch or a stopped recovery is not refused while a run is open;
        // again once held, as saving a job's results journals its open runs outside them.
        if !self.journal_empty().await {
            return None;
        }
        let runs = self.runs.try_acquire_many(GATE_PERMITS).ok()?;
        let calls = self.cli.uses.try_acquire_many(GATE_PERMITS).ok()?;
        self.journal_empty().await.then_some((runs, calls))
    }

    async fn journal_empty(&self) -> bool {
        let dir = self.media_dir();
        on_disk(self.io, move |_| Ok(read_journal(&dir))).await.is_ok_and(|journal| journal.is_ok_and(|runs| runs.is_empty()))
    }

    #[cfg(test)]
    pub(super) fn auto_update(&self) -> tokio::sync::watch::Receiver<AutoUpdate> {
        self.auto_update.subscribe()
    }

    #[cfg(test)]
    pub(super) fn knows_contract(&self) -> bool {
        held(&self.contract).is_some()
    }

    fn sign_in_view(&self) -> (Value, Value) {
        match &*held(&self.sign_in) {
            Some(sign_in) if sign_in.failure.is_none() => (json!({ "url": sign_in.url, "code": sign_in.code, "expiresAt": sign_in.expires_at }), Value::Null),
            Some(sign_in) => (Value::Null, json!(sign_in.failure)),
            None => (Value::Null, Value::Null),
        }
    }

    /// Drops all account- and canvas-scoped caches so a different account never reuses stale state.
    fn clear_session_caches(&self) {
        self.session_gen.fetch_add(1, Ordering::AcqRel);
        self.forget_models();
        held(&self.prices).clear();
        held(&self.pricing).clear();
        held(&self.drafts).clear();
        held(&self.uploads).clear();
        *held(&self.creating) = None;
    }

    /// What the connector shows: the CLI, its sign-in and account, and Mixdog's live connection state.
    pub async fn status(&self) -> Value {
        self.ensure_scratch_swept().await;
        let saved = self.saved().await;
        let (sign_in, failure) = self.sign_in_view();
        let recovering = self.recovering().await;
        let recovery_error = json!(Self::recovery_error(&recovering));
        let recovering = recovering.map_or(Value::Null, Value::Array);
        let mut view = json!({
            "installed": false,
            "version": null,
            "signedIn": false,
            "account": null,
            "accountError": null,
            "connected": false,
            "needsReconnect": false,
            "creditLimit": saved.credit_limit,
            "signIn": sign_in,
            "error": failure,
            "update": null,
            "space": null,
            "chosenSpace": saved.chosen_space(),
            "spaceMismatch": null,
            "teams": null,
            "recovering": recovering,
            "recoveryError": recovery_error,
        });
        if !view["signIn"].is_null() {
            // Asked again and again while the user signs in: the CLI is consulted once it ends.
            view["installed"] = json!(true);
            return view;
        }
        if !self.cli.installed().await {
            view["needsReconnect"] = json!(saved.connected);
            return view;
        }
        view["installed"] = json!(true);
        let (version, auth) = futures::join!(self.call(&["version"]), self.call(&["auth", "status"]));
        if version.ok() {
            view["version"] = version.data()["version"].clone();
        }
        let installer = update_command(&version);
        let update = recommendation(&version).or_else(|| recommendation(&auth));
        let failed = match &*self.auto_update.borrow() {
            AutoUpdate::Failed(error, chosen) => Some((error.clone(), *chosen)),
            _ => None,
        };
        let unupdated = failed.filter(|_| update.is_none() && below_lowest(&version) != Some(false));
        // After a failed automatic install, the installer it chose stands for an edition the CLI no longer names.
        let offered = if update.is_some() { installer } else { unupdated.as_ref().map(|(_, chosen)| installer.unwrap_or(*chosen)) };
        if let Some(update) = update {
            view["update"] = json!({
                "version": update["recommendedVersion"],
                "summary": update["releaseSummary"],
                "installable": installer.is_some(),
            });
        } else if let Some((error, _)) = &unupdated {
            view["update"] = json!({
                "version": LOWEST_CLI_VERSION,
                "summary": bound_message(format!("Mixdog could not install it on its own: {error}")),
                "installable": offered.is_some(),
            });
        }
        *held(&self.update_available) = offered;
        if !auth.ok() {
            view["error"] = json!(auth.error_text());
            if auth.timed_out {
                view["connected"] = json!(saved.connected);
            } else {
                view["needsReconnect"] = json!(saved.connected);
            }
            return view;
        }
        let signed_in = auth.data()["loggedIn"] == true;
        view["signedIn"] = json!(signed_in);
        if !signed_in {
            if saved.connected {
                view["needsReconnect"] = json!(true);
                if view["error"].is_null() {
                    view["error"] = json!(SIGN_IN_AGAIN);
                }
            }
            return view;
        }
        let account = self.call(&["auth", "account"]).await;
        if account.ok() {
            let data = account.data();
            let space = self.call(&["space", "current"]).await;
            let (credits, active, space_error) = billed_space(data, &space);
            view["account"] = json!({ "name": data["displayName"], "credits": credits });
            view["space"] = active;
            view["spaceMismatch"] = json!(payer_of(&space, data).and_then(|payer| payer_mismatch(&saved, &payer)));
            let discovery = &data["teamSpaceDiscovery"];
            if discovery.is_object() {
                view["teams"] = json!({ "status": discovery["status"], "hasTeamSpace": discovery["hasTeamSpace"], "teams": discovery["teams"] });
                // A CLI too old for the account's team spaces says which version they need, before any update merely
                // recommended.
                if let Some(upgrade) = discovery["clientUpgrade"].as_object() {
                    let needed = upgrade.get("minimumSupportedVersion").cloned().unwrap_or(Value::Null);
                    view["update"] = json!({
                        "version": needed,
                        "summary": format!("Team spaces need Dreamina CLI {} or later.", value_text(&needed)),
                        "installable": installer.is_some(),
                        "required": true,
                        "url": upgrade.get("upgradeUrl").cloned().unwrap_or(Value::Null),
                    });
                    *held(&self.update_available) = installer;
                }
            }
            if let Some(error) = space_error {
                view["accountError"] = json!(error);
            } else if credits.is_null() || credits.as_str().is_some_and(|s| s.trim().is_empty()) {
                view["accountError"] = json!("Dreamina did not return a credit balance.");
            }
            view["connected"] = json!(saved.connected);
        } else if account.exit == EXIT_LOGIN_REQUIRED {
            view["signedIn"] = json!(false);
            view["connected"] = json!(false);
            view["needsReconnect"] = json!(saved.connected);
            view["error"] = json!(SIGN_IN_AGAIN);
        } else {
            view["connected"] = json!(saved.connected);
            view["accountError"] = json!(bound_message(format!("Could not read credit balance: {}", account.error_text())));
        }
        view
    }

    /// `{ connected?, creditLimit?, update?, signOut?, stopRecovery?, space? }`: connects (installing the CLI first when the computer has
    /// none, and signing in when the CLI holds no sign-in), disconnects, sets the most credits one generation may spend, installs the known CLI
    /// update when one was announced, or signs the CLI out, which ends the connection; signing out and
    /// connecting together signs another account in. `stopRecovery` (`{ "job": "<job id>", "confirmed": true }`)
    /// stops collecting a charged run ([`Self::stop_recovery`]). `space` (`"personal"` or `{ "team": "<team id>" }`)
    /// chooses whose credits pay for runs. Answers the new status, with `stoppedRecovery: { job, location }` after a
    /// stop.
    pub async fn set(self: &Arc<Self>, input: &Value) -> Result<Value, String> {
        if input.get("update") == Some(&Value::Bool(true)) {
            let Some((terminal, command)) = *held(&self.update_available) else {
                return Err("Dreamina has no update for this system.".to_owned());
            };
            self.cli.install(terminal, command).await?;
            *held(&self.update_available) = None;
            self.forget_models();
        }
        if let Some(limit) = input.get("creditLimit").filter(|value| !value.is_null()) {
            let limit = limit.as_i64().filter(|limit| *limit > 0).ok_or_else(|| "creditLimit must be a whole number above 0.".to_owned())?;
            self.update(|saved| saved.credit_limit = limit).await?;
        }
        if input.get("signOut") == Some(&Value::Bool(true)) {
            self.sign_out().await?;
        }
        let stopped = match input.get("stopRecovery").filter(|stop| !stop.is_null()) {
            Some(stop) => Some(self.stop_recovery(stop).await?),
            None => None,
        };
        if let Some(space) = input.get("space").filter(|space| !space.is_null()) {
            self.use_space(space).await?;
        }
        match input.get("connected").and_then(Value::as_bool) {
            Some(true) => self.connect().await?,
            Some(false) => self.disconnect().await?,
            None => {}
        }
        let mut view = self.status().await;
        if let Some((job, location)) = stopped {
            view["stoppedRecovery"] = json!({ "job": job, "location": location });
        }
        Ok(view)
    }

    async fn connect(self: &Arc<Self>) -> Result<(), String> {
        if !self.cli.installed().await {
            // A computer without the CLI gets the global edition's from its official installer; Jimeng's is the
            // user's own install, which an update then keeps.
            let (terminal, command) = UPDATE_COMMANDS[0];
            self.cli.install(terminal, command).await?;
            self.forget_models();
            if !self.cli.installed().await {
                return Err(NOT_INSTALLED.to_owned());
            }
        }
        let auth = self.call(&["auth", "status"]).await;
        if !auth.ok() {
            return Err(auth.error_text());
        }
        let mut stale_session = false;
        if auth.data()["loggedIn"] == true {
            let account = self.call(&["auth", "account"]).await;
            if account.ok() {
                return self.mark_connected_with_account(account_key_of(account.data())).await;
            }
            if account.exit != EXIT_LOGIN_REQUIRED {
                return self.mark_connected_with_account(String::new()).await;
            }
            stale_session = true;
        }
        if held(&self.sign_in).as_ref().is_some_and(|sign_in| sign_in.failure.is_none()) {
            return Ok(());
        }
        // Clear a locally stored session that the server rejected so `auth login` does not reuse it.
        let logout_error = if stale_session {
            let logout = self.call(&["auth", "logout"]).await;
            (!logout.ok()).then(|| logout.error_text())
        } else {
            None
        };
        // The CLI opens its authorization page itself; the connector shows the same link and code.
        let login = self.call(&["auth", "login"]).await;
        if !login.ok() {
            return Err(login.error_text());
        }
        let data = login.data();
        match data["status"].as_str() {
            Some("reused") if stale_session => Err(logout_error.unwrap_or_else(|| SIGN_IN_AGAIN.to_owned())),
            Some("reused" | "logged_in") => self.mark_connected().await,
            Some("authorization_required") => {
                self.await_sign_in(&data["challenge"]);
                Ok(())
            }
            other => Err(format!("Dreamina answered an unknown sign-in state ({}).", other.unwrap_or("none"))),
        }
    }

    fn await_sign_in(self: &Arc<Self>, challenge: &Value) {
        let text = |key: &str| challenge[key].as_str().unwrap_or_default().to_owned();
        let url = challenge["verificationUriComplete"].as_str().filter(|url| !url.is_empty()).map_or_else(|| text("verificationUri"), str::to_owned);
        let device = text("deviceCode");
        let cancel = CancellationToken::new();
        *held(&self.sign_in) = Some(SignIn { url, code: text("userCode"), expires_at: text("expiresAt"), cancel: cancel.clone(), failure: None });
        let this = self.clone();
        tokio::spawn(async move {
            let args = vec![arg("auth"), arg("wait"), format!("--device-code={device}"), format!("--timeout={SIGN_IN_WAIT_WINDOW}")];
            let reply = this.cli.run(args, SIGN_IN_WAIT_PROCESS_TIMEOUT, Some(cancel.clone())).await;
            if cancel.is_cancelled() {
                return;
            }
            let failure = if reply.ok() && reply.data()["status"] == "logged_in" {
                match this.mark_connected().await {
                    Ok(()) => return,
                    Err(error) => error,
                }
            } else if reply.ok() {
                "Dreamina sign-in did not finish.".to_owned()
            } else {
                reply.error_text()
            };
            if let Some(sign_in) = held(&this.sign_in).as_mut() {
                sign_in.failure = Some(failure);
            }
        });
    }

    /// Chooses the space whose credits pay for runs, `"personal"` or `{ "team": "<team id>" }`, switching the CLI to it.
    /// A canvas belongs to its space, so the next run is placed on a canvas of the chosen one; prices and models are
    /// read again for it. Refused while a run is under way or a charged run is still journaled, or the journal cannot
    /// be read: the CLI follows and downloads a run only from the space it was charged in.
    async fn use_space(&self, space: &Value) -> Result<(), String> {
        let team = space.get("team").map(value_text);
        let chosen = match (space.as_str(), team) {
            (Some("personal"), _) => String::new(),
            // The CLI takes a team by its positive decimal id.
            (None, Some(id)) if !id.is_empty() && !id.starts_with('0') && id.bytes().all(|byte| byte.is_ascii_digit()) => id,
            _ => return Err("space is \"personal\" or { \"team\": \"<team id>\" } with a team id from teams.".to_owned()),
        };
        let Ok(switching) = self.runs.try_acquire_many(GATE_PERMITS) else {
            return Err("A Dreamina run is under way; switch spaces once it ends.".to_owned());
        };
        let _switching = Released::new(switching, &self.cli.released);
        let journaled = self
            .recovering()
            .await
            .map_err(|error| bound_message(format!("Mixdog keeps the space: its record of charged Dreamina runs could not be read ({error}).")))?;
        if !journaled.is_empty() {
            let jobs: Vec<String> = journaled.iter().map(|run| value_text(&run["job"])).collect();
            return Err(bound_message(format!(
                "Dreamina holds {} charged run(s) Mixdog has not saved yet (job {}); switch spaces once they are saved, or they could no longer be collected. Stopping the recovery of one lets it go, its result left on the Dreamina canvas.",
                jobs.len(),
                jobs.join(", ")
            )));
        }
        let args =
            if chosen.is_empty() { vec![arg("space"), arg("use"), arg("personal")] } else { vec![arg("space"), arg("use"), arg("team"), chosen.clone()] };
        let reply = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, None).await;
        if !reply.ok() {
            return Err(bound_message(format!("Dreamina could not switch spaces: {}", reply.error_text())));
        }
        self.clear_session_caches();
        let current = self.call(&["space", "current"]).await;
        let name = payer_of(&current, &Value::Null).filter(|payer| payer.team == chosen).map(|payer| payer.team_name).unwrap_or_default();
        self.update(|saved| {
            saved.project_id.clear();
            saved.canvas_url.clear();
            saved.space = chosen;
            saved.space_name = name;
        })
        .await?;
        Ok(())
    }

    /// The charged runs Mixdog still means to collect, by job, with where each result is on Dreamina, and why the
    /// record of each it cannot read is unreadable (`unreadable`).
    async fn recovering(&self) -> Result<Vec<Value>, String> {
        let dir = self.media_dir();
        let journaled = on_disk(self.io, move |_| Ok(read_journal(&dir))).await.map_err(|error| error.to_string())??;
        let mut runs: Vec<(String, Value)> = journaled
            .iter()
            .map(|(job, run)| {
                let entry = match run {
                    Ok(sub) => json!({ "job": job, "location": submission_location(sub) }),
                    Err(unreadable) => json!({ "job": job, "location": unreadable.location, "unreadable": unreadable.why }),
                };
                (job.clone(), entry)
            })
            .collect();
        runs.sort_by(|(left, _), (right, _)| left.cmp(right));
        Ok(runs.into_iter().map(|(_, entry)| entry).collect())
    }

    /// Why Mixdog cannot collect every charged run it journaled: its journal or a run's record cannot be read.
    fn recovery_error(recovering: &Result<Vec<Value>, String>) -> Option<String> {
        let unreadable: Vec<&str> = match recovering {
            Err(error) => return Some(bound_message(format!("Mixdog's record of charged Dreamina runs could not be read: {error}"))),
            Ok(runs) => runs.iter().filter_map(|run| run["unreadable"].as_str()).collect(),
        };
        (!unreadable.is_empty()).then(|| bound_message(format!("Mixdog cannot collect these charged runs: {}.", unreadable.join("; "))))
    }

    /// Stops collecting the charged run journaled for a job on the user's word (`{ job, confirmed: true }`): the only
    /// way to let go of a run Dreamina never resolves, which otherwise keeps the space. Nothing is deleted on Dreamina
    /// and nothing runs again. Answers the job and where its result stays.
    async fn stop_recovery(&self, stop: &Value) -> Result<(String, String), String> {
        let job = stop
            .get("job")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|job| !job.is_empty())
            .ok_or_else(|| "stopRecovery is { \"job\": \"<job id>\", \"confirmed\": true }.".to_owned())?
            .to_owned();
        let Ok(stopping) = self.runs.try_acquire_many(GATE_PERMITS) else {
            return Err("A Dreamina run is under way; stop the recovery once it ends.".to_owned());
        };
        let _stopping = Released::new(stopping, &self.cli.released);
        // A job saving its results now journals its still-open runs again once they are saved.
        if held(&PENDING_CLEANUPS).contains_key(&job) {
            return Err(format!("Job {job} is saving its Dreamina results; stop its recovery once it ends."));
        }
        let dir = self.media_dir();
        let read_from = dir.clone();
        let journaled = on_disk(self.io, move |_| Ok(read_journal(&read_from)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| bound_message(format!("Mixdog's record of charged Dreamina runs could not be read: {error}")))?;
        let location = match journaled.get(&job) {
            None => return Err(format!("Mixdog is not recovering a Dreamina run of job {job}.")),
            Some(Ok(sub)) => submission_location(sub),
            Some(Err(unreadable)) => unreadable.location.clone(),
        };
        if stop.get("confirmed") != Some(&Value::Bool(true)) {
            return Err(bound_message(format!(
                "Stopping the recovery of job {job} lets its charged result go from Mixdog for good: nothing is deleted on Dreamina or run again, and the result stays on {location}. Confirm to stop it."
            )));
        }
        let key = job.clone();
        on_disk(self.io, move |_| mutate_submissions(&dir, |map| map.shift_remove(&key).is_some()))
            .await
            .map_err(|error| bound_message(format!("The recovery of job {job} could not be stopped: {error}")))?;
        Ok((job, location))
    }

    /// Who the CLI would charge now: the account `space current` names, else the one `auth account` reads (a CLI
    /// without spaces, which bills the personal space).
    async fn current_payer(&self) -> Result<Payer, MediaFailure> {
        let space = self.call(&["space", "current"]).await;
        if !space.ok() && space.exit != 2 {
            return Err(step_failure("check which space pays", &space));
        }
        let account = if space.ok() && !account_key_of(space.data()).is_empty() {
            Value::Null
        } else {
            let reply = self.call(&["auth", "account"]).await;
            if !reply.ok() {
                return Err(step_failure("check which account pays", &reply));
            }
            reply.data().clone()
        };
        payer_of(&space, &account).ok_or_else(|| step_failure("check which space pays", &space))
    }

    /// Refuses, before anything is placed, a run the CLI would charge to another account or space than the ones
    /// chosen in Mixdog: both can be switched outside Mixdog. Answers who pays.
    async fn check_payer(&self) -> Result<Payer, MediaFailure> {
        let payer = self.current_payer().await?;
        match payer_mismatch(&self.saved().await, &payer) {
            None => Ok(payer),
            Some(message) => Err(MediaFailure::new(message, "MEDIA_PAYER_CHANGED")),
        }
    }

    /// The most credits a run may spend now, once who pays for it is the one its job was submitted for (`options`' bound
    /// payer) both in Mixdog and in the CLI: read again before every spending step that a wait came before, as either may
    /// have been changed meanwhile.
    async fn spending_limit(&self, options: &Value) -> Result<i64, MediaFailure> {
        let bound = options.get(PAYER_OPTION).and_then(Value::as_str);
        let allowed = |saved: &Saved| {
            if !saved.connected {
                return Err(MediaFailure::new(NOT_CONNECTED, "MEDIA_LANE_UNAUTHENTICATED"));
            }
            if bound.is_some_and(|bound| bound != payer_key(saved)) {
                return Err(MediaFailure::new(PAYER_SWITCHED, "MEDIA_PAYER_CHANGED"));
            }
            Ok(saved.credit_limit)
        };
        allowed(&self.saved().await)?;
        self.check_payer().await?;
        // The connection may have been changed together with the CLI while that was checked.
        allowed(&self.saved().await)
    }

    async fn mark_connected(&self) -> Result<(), String> {
        let account_key = {
            let reply = self.call(&["auth", "account"]).await;
            if reply.ok() { account_key_of(reply.data()) } else { String::new() }
        };
        self.mark_connected_with_account(account_key).await
    }

    async fn mark_connected_with_account(&self, account_key: String) -> Result<(), String> {
        self.clear_session_caches();
        self.update(|saved| {
            saved.connected = true;
            saved.project_id.clear();
            saved.canvas_url.clear();
            saved.account_key = account_key;
        })
        .await?;
        *held(&self.sign_in) = None;
        Ok(())
    }

    async fn disconnect(&self) -> Result<(), String> {
        if let Some(sign_in) = held(&self.sign_in).take() {
            sign_in.cancel.cancel();
        }
        self.clear_session_caches();
        self.update(|saved| {
            saved.connected = false;
            saved.project_id.clear();
            saved.canvas_url.clear();
            saved.account_key.clear();
        })
        .await
        .map(|_| ())
    }

    /// Clears the CLI's sign-in on this computer; the connection runs on it, so it ends too.
    async fn sign_out(&self) -> Result<(), String> {
        let reply = self.call(&["auth", "logout"]).await;
        if !reply.ok() {
            return Err(reply.error_text());
        }
        self.disconnect().await
    }

    /// Drops the rows and the read in flight: the next caller reads the list of the connection as it is now.
    fn forget_models(&self) {
        *held(&self.catalog) = Catalog::default();
        let mut contract = held(&self.contract);
        self.models_gen.fetch_add(1, Ordering::AcqRel);
        *contract = None;
    }

    /// The model rows of the connection: the ones known, else the one read every caller shares.
    /// Makes no CLI calls while Dreamina is not connected in Mixdog.
    pub async fn models(self: &Arc<Self>) -> Result<Vec<Value>, CatalogFailure> {
        self.models_with_warning().await.map(|(rows, _)| rows)
    }

    /// Like [`models`](Self::models), also returning any partial-load warning so Studio can notify and
    /// trigger background recovery without losing the surviving kinds.
    pub async fn models_with_warning(self: &Arc<Self>) -> Result<(Vec<Value>, Option<String>), CatalogFailure> {
        if !self.connected().await {
            return Err(not_connected_catalog());
        }
        let flight = {
            let mut catalog = held(&self.catalog);
            if let Some(rows) = &catalog.rows {
                let result = (rows.clone(), catalog.warning.clone());
                if catalog.warning.is_some() && catalog.reading.is_none() && catalog.retry_after.is_none_or(|at| Instant::now() >= at) {
                    let flight = self.reading(&mut catalog);
                    let this = self.clone();
                    tokio::spawn(async move {
                        let _ = this.settle_with_warning(flight).await;
                    });
                }
                return Ok(result);
            }
            self.reading(&mut catalog)
        };
        self.settle_with_warning(flight).await
    }

    /// Reads the model list again for a Studio listing, so the models Dreamina offers now reach the
    /// listings after it. Makes no CLI calls while Dreamina is not connected in Mixdog.
    pub async fn refresh_models(self: &Arc<Self>) -> Result<Vec<Value>, CatalogFailure> {
        if !self.connected().await {
            return Err(not_connected_catalog());
        }
        let flight = self.reading(&mut held(&self.catalog));
        self.settle(flight).await
    }

    fn reading(self: &Arc<Self>, catalog: &mut Catalog) -> CatalogFlight {
        catalog
            .reading
            .get_or_insert_with(|| {
                let this = self.clone();
                async move { this.read_models().await }.boxed().shared()
            })
            .clone()
    }

    /// The read's rows replace the known ones, unless the connection changed while it ran.
    /// Any kind or voice list that failed transiently preserves previously known entries.
    async fn settle(&self, flight: CatalogFlight) -> Result<Vec<Value>, CatalogFailure> {
        self.settle_with_warning(flight).await.map(|(rows, _)| rows)
    }

    async fn settle_with_warning(&self, flight: CatalogFlight) -> Result<(Vec<Value>, Option<String>), CatalogFailure> {
        let read = flight.clone().await;
        let mut catalog = held(&self.catalog);
        let merged = read.map(|partial| merge_read(catalog.rows.as_deref(), partial));
        if catalog.reading.as_ref().is_some_and(|current| current.ptr_eq(&flight)) {
            catalog.reading = None;
            match &merged {
                Ok((rows, warning)) => {
                    catalog.rows = Some(rows.clone());
                    catalog.warning.clone_from(warning);
                    catalog.retry_after = warning.is_some().then(|| Instant::now() + self.catalog_retry_cooldown());
                }
                Err(_) if catalog.warning.is_some() => {
                    catalog.retry_after = Some(Instant::now() + self.catalog_retry_cooldown());
                }
                Err(_) => {}
            }
        }
        merged
    }

    /// The image, video and audio model rows the CLI lists, without the resolutions only a VIP plan
    /// renders when the account has none; every speech model's row carries the voices it can read in.
    async fn read_models(&self) -> Result<CatalogRead, CatalogFailure> {
        // Read anew with every list, so a CLI updated meanwhile is spoken to as it now is.
        let (contract, failed_specs) = self.read_contract().await?;
        let listings = ["image", "video", "audio"].map(|kind| ["model", contract.models, "--type", kind]);
        let (image, video, audio, account) =
            futures::join!(self.call(&listings[0]), self.call(&listings[1]), self.call(&listings[2]), self.call(&["auth", "account"]));
        let failure = |reply: &CliReply| {
            let signed_out = reply.exit == EXIT_LOGIN_REQUIRED;
            CatalogFailure {
                code: signed_out.then(|| "MEDIA_AUTH_REJECTED".to_owned()),
                timed_out: reply.timed_out,
                message: Some(if signed_out { SIGN_IN_AGAIN.to_owned() } else { reply.error_text() }),
            }
        };
        let mut rows = Vec::new();
        let mut failed_kinds = Vec::new();
        let mut first_error: Option<CliReply> = None;
        for (kind, reply) in [("image", image), ("video", video), ("audio", audio)] {
            if !reply.ok() {
                if reply.exit == EXIT_LOGIN_REQUIRED {
                    return Err(failure(&reply));
                }
                failed_kinds.push(kind);
                if first_error.is_none() {
                    first_error = Some(reply);
                }
                continue;
            }
            let reworks = contract.offers(kind);
            rows.extend(
                reply.data()["items"].as_array().into_iter().flatten().filter(|row| !UNROUTABLE_MODELS.iter().any(|model| row["model"] == *model)).map(|row| {
                    let mut row = row.clone();
                    if !reworks.is_empty() {
                        row["reworks"] = json!(reworks);
                    }
                    row
                }),
            );
        }
        if rows.is_empty()
            && let Some(reply) = first_error
        {
            return Err(failure(&reply));
        }
        let audio_models: Vec<(usize, String)> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row["type"] == "audio")
            .filter_map(|(index, row)| row["model"].as_str().map(|model| (index, model.to_owned())))
            .collect();
        let voice_results = futures::future::join_all(audio_models.iter().map(|(_, model)| self.voices(contract.voices, model))).await;
        let mut failed_voice_models = Vec::new();
        for ((index, model), result) in audio_models.into_iter().zip(voice_results) {
            match result {
                Ok(voices) => rows[index]["voices"] = Value::Array(voices),
                Err(reply) if reply.exit == EXIT_LOGIN_REQUIRED => return Err(failure(&reply)),
                Err(_) => failed_voice_models.push(model),
            }
        }
        if account.exit == EXIT_LOGIN_REQUIRED {
            return Err(failure(&account));
        }
        let non_vip = account.ok() && account.data()["isVip"] != true;
        // An account that could not be read keeps every resolution: Dreamina still refuses what the plan lacks.
        if non_vip {
            without_vip_resolutions(&mut rows);
        }
        Ok(CatalogRead { rows, failed_kinds, failed_voice_models, non_vip, failed_specs })
    }

    /// Every voice the speech model reads in, page after page, from the CLI's voice list (`listing`).
    async fn voices(&self, listing: &str, model: &str) -> Result<Vec<Value>, CliReply> {
        let mut voices = Vec::new();
        let mut offset = 0;
        loop {
            let (count, at) = (format!("--count={VOICE_PAGE}"), format!("--offset={offset}"));
            let reply = self.call(&["voice", listing, &format!("--model={model}"), &count, &at]).await;
            if !reply.ok() {
                return Err(reply);
            }
            let page = &reply.data()["models"][model];
            voices.extend(page["items"].as_array().into_iter().flatten().filter_map(voice_entry));
            match page["nextOffset"].as_u64().filter(|_| page["hasMore"] == true) {
                Some(next) if next as usize > offset => offset = next as usize,
                _ => return Ok(voices),
            }
        }
    }

    /// The resolutions a draft of the video model can be promoted to; `None` when it makes no drafts.
    async fn draft_promotions(&self, model: &str) -> Option<Vec<String>> {
        if let Some(known) = held(&self.drafts).get(model).cloned() {
            return known;
        }
        let reply = self.call(&["model", model]).await;
        if !reply.ok() {
            return None;
        }
        let promotions = reply.data()["matches"].as_array().into_iter().flatten().find_map(|entry| {
            let generation = &entry["generation"];
            (generation["model"] == model && generation["generationKind"] == "sample").then(|| {
                generation["draftPromotion"]["params"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|param| param["name"] == "resolution")
                    .flat_map(|param| param["rule"]["stringValues"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned))
                    .collect::<Vec<_>>()
            })
        });
        let promotions = promotions.filter(|resolutions| !resolutions.is_empty());
        held(&self.drafts).insert(model.to_owned(), promotions.clone());
        promotions
    }

    async fn canvas(self: &Arc<Self>) -> Result<String, MediaFailure> {
        let saved = self.saved().await;
        if !saved.project_id.is_empty() {
            return Ok(saved.project_id);
        }
        let flight = {
            let mut creating = held(&self.creating);
            if let Some((_, existing)) = creating.as_ref() {
                existing.clone()
            } else {
                let id = self.flight_seq.fetch_add(1, Ordering::Relaxed);
                let generation = self.session_gen.load(Ordering::Acquire);
                let this = self.clone();
                let task = tokio::spawn(async move {
                    let result = this.create_canvas(generation).await;
                    let mut creating = held(&this.creating);
                    if creating.as_ref().is_some_and(|(cur, _)| *cur == id) {
                        *creating = None;
                    }
                    result
                });
                let shared: CanvasFlight = async move {
                    task.await.unwrap_or_else(|_| Err(MediaFailure::new("Dreamina canvas creation ended unexpectedly.", "MEDIA_UPSTREAM_FAILED")))
                }
                .boxed()
                .shared();
                *creating = Some((id, shared.clone()));
                shared
            }
        };
        flight.await
    }

    /// Makes the working canvas in the space chosen in Mixdog. Dreamina makes it in the space the CLI selects, which
    /// can be switched outside Mixdog at any moment, and then runs on it only from that space: so it is made selected
    /// (`--use`), and kept only when the chosen space then reads it as its selected canvas, which no other space's
    /// canvas can be. A CLI without spaces has only the account to check again.
    async fn create_canvas(&self, generation: u64) -> Result<String, MediaFailure> {
        let failed = |message: String| MediaFailure::new(bound_message(message), "MEDIA_UPSTREAM_FAILED");
        let before = self.check_payer().await?;
        let mut args = vec!["canvas", "create", CANVAS_NAME];
        if before.spaces {
            args.push("--use");
        }
        let reply = self.call(&args).await;
        if !reply.ok() {
            return Err(failed(format!("Dreamina could not create its canvas: {}", reply.error_text())));
        }
        let project = reply.data()["project"]["projectId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| failed("Dreamina created a canvas without an id.".to_owned()))?
            .to_owned();
        let canvas_url = reply.data()["project"]["webUrl"].as_str().map(str::trim).filter(|url| !url.is_empty()).unwrap_or_default().to_owned();
        let after = self.check_payer().await?;
        if before.spaces && after.canvas.as_deref() != Some(project.as_str()) {
            let saved = self.saved().await;
            return Err(MediaFailure::new(
                bound_message(format!(
                    "Dreamina made Mixdog's canvas outside {}, the space chosen in Mixdog, as its space was switched meanwhile. Nothing was placed on it or spent. Try again.",
                    space_label(&saved.space, &saved.space_name)
                )),
                "MEDIA_PAYER_CHANGED",
            ));
        }
        self.update_checked(Some(generation), |saved| {
            saved.project_id.clone_from(&project);
            saved.canvas_url = canvas_url;
        })
        .await
        .map_err(failed)?;
        Ok(project)
    }

    async fn forget_canvas(&self, project: &str) {
        self.forget_uploads(project);
        let _ = self
            .update(|saved| {
                if saved.project_id == project {
                    saved.project_id.clear();
                    saved.canvas_url.clear();
                }
            })
            .await;
    }

    fn forget_uploads(&self, project: &str) {
        held(&self.uploads).retain(|(canvas, _), _| canvas != project);
    }

    /// Generates one image or video and takes its node off the canvas once the result is read. A
    /// generation that may still finish (canceled or not followed to its end) keeps its node, so the
    /// result stays on the Dreamina canvas.
    pub async fn generate(self: &Arc<Self>, mut request: DreaminaRequest<'_>) -> Result<GeneratedMedia, MediaFailure> {
        self.ensure_scratch_swept().await;
        let work = ScratchGuard::new(&self.scratch, self.io);
        // A space switch waits for no run: it is refused while this one holds the gate.
        let _running = Released::new(self.runs.acquire().await.expect("dreamina run gate never closes"), &self.cli.released);
        let saved = self.saved().await;
        let outcome = if let Some(submission) = request.options.get(RESUME_OPTION).and_then(|v| serde_json::from_value::<DreaminaSubmission>(v.clone()).ok()) {
            self.resume_submission(&request, submission, &saved, work.path()).await
        } else {
            let accepted = match self.spending_limit(request.options).await {
                Err(failure) => Err(failure),
                Ok(limit) if is_edit(request.model) => self.run_edit(&request, limit, work.path()).await,
                Ok(limit) => self.run_node(&request, &saved.account_key, limit, work.path()).await,
            };
            match accepted {
                Ok(accepted) => {
                    // A run may be followed for days: what it uploaded is not kept that long.
                    request.references = Vec::new();
                    request.clips = Vec::new();
                    self.follow_accepted(accepted, &request, work.path()).await
                }
                Err(failure) => Err(failure),
            }
        };
        work.cleanup().await;
        outcome
    }

    /// Follows an accepted run to its end and hands back what it made.
    async fn follow_accepted(self: &Arc<Self>, accepted: Accepted, request: &DreaminaRequest<'_>, work: &Path) -> Result<GeneratedMedia, MediaFailure> {
        match accepted {
            Accepted::Node(run) => self.follow_node(run, request, work).await,
            Accepted::Single(run) => self.follow_single(run, request, work).await,
            Accepted::Batch { mut submission, persist_key, taken } => self.follow_batch(&mut submission, request, work, &persist_key, taken).await,
        }
    }

    /// Picks up a paid submission persisted before a restart: continues observing and downloads its result,
    /// or reports that it was charged and where to find it when the provider can no longer resume it.
    async fn resume_submission(
        self: &Arc<Self>,
        request: &DreaminaRequest<'_>,
        mut sub: DreaminaSubmission,
        saved: &Saved,
        work: &Path,
    ) -> Result<GeneratedMedia, MediaFailure> {
        let managed = job_id(request.options).is_some();
        let persist_key = job_id(request.options).unwrap_or(&sub.submit_id).to_owned();
        if request.cancel.is_cancelled() {
            return Err(already_submitted_at(&sub));
        }
        let late = held(&SUBMITTED_HOOKS).get(&persist_key).is_some_and(|job| job.asked_late());
        if !saved.connected {
            return Err(if late { post_submit_failure(&sub, timed_out()) } else { lost_submission_failure(&sub) });
        }
        if sub.kind == "batch" {
            return self.follow_batch(&mut sub, request, work, &persist_key, false).await;
        }
        // Its cutout stage handed over pictures with their background before the restart, which is final for the job:
        // the same pictures are handed over again and no cutout is taken up.
        if let Some(handover) = sub.handover.clone() {
            let mut outputs = Vec::with_capacity(handover.pictures.len());
            let mut retry_until = None;
            for (index, picture) in handover.pictures.into_iter().enumerate() {
                let folder = work.join(format!("handover-{index}"));
                let (bytes, mime) = self
                    .download(&picture.project_id, &picture.resource, &folder, request.cancel, &mut retry_until)
                    .await
                    .map_err(|failure| post_submit_failure(&sub, failure))?;
                outputs.push(MediaOutput { bytes, mime, duration_seconds: None, meta: picture.meta });
            }
            self.release_run(&sub, false, managed, &persist_key).await;
            return Ok(GeneratedMedia { outputs, revised_prompt: None, usage: None, credits: handover.credits, warning: Some(handover.warning) });
        }
        // Its cutout is asked about first: until that ends, the picture it is cut out from is not fetched again each time.
        if late
            && let Some(cutout) = sub.cutouts.iter().rev().find(|cutout| !cutout.failed)
            && let Err(failure) = self.observe(Followed::cutout(&persist_key, cutout), request.cancel, request.progress).await
            && matches!(failure.code.as_deref(), Some(MEDIA_TIMEOUT | "MEDIA_LANE_UNAUTHENTICATED"))
        {
            return Err(uncut(&sub, &failure));
        }
        let operation = match self.observe(Followed::of(&persist_key, &sub), request.cancel, request.progress).await {
            Ok(operation) => operation,
            Err(failure) if is_refused(&failure) => {
                self.drop_refused(&persist_key, &sub).await;
                return Err(failure);
            }
            Err(_) if request.cancel.is_cancelled() => return Err(already_submitted_at(&sub)),
            // Unfinished at its last query, or unknown to Dreamina: said as it is, with where to look.
            Err(failure) => return Err(post_submit_failure(&sub, failure)),
        };
        let resources = match succeeded(&operation) {
            Ok(resources) => resources,
            Err(mut failure) => {
                let state = operation["state"].as_str().unwrap_or("").to_ascii_lowercase();
                if matches!(state.as_str(), "failed" | "canceled" | "cancelled" | "rejected") {
                    for (project, node) in cleanup_nodes_for(&sub, sub.kind == "promotion") {
                        self.discard(&project, &node).await;
                    }
                    self.forget_submission(&persist_key).await;
                    return Err(failure);
                }
                if late {
                    failure.definite = true;
                    return Err(post_submit_failure(&sub, failure));
                }
                return Err(lost_submission_failure(&sub));
            }
        };
        let mut outputs = match self.download_all(&sub.project_id, &resources, sub.duration_seconds, work, request.cancel, &mut None).await {
            Ok(outputs) => outputs,
            Err(_) if request.cancel.is_cancelled() => return Err(already_submitted_at(&sub)),
            Err(failure) if late => return Err(post_submit_failure(&sub, failure)),
            Err(_) => return Err(lost_submission_failure(&sub)),
        };
        let charge_node = if sub.kind == "rework" {
            sub.output_node_id.as_deref().filter(|id| !id.is_empty())
        } else if sub.kind == "node" && !sub.node_id.is_empty() {
            Some(sub.node_id.as_str())
        } else {
            None
        };
        if let Some(node) = charge_node {
            self.record_charges(&sub.project_id, node, &resources, &mut outputs).await;
        }
        let mut credits = sub.credits;
        let mut warning = None;
        let mut keep_draft_node = false;
        if sub.kind == "node" {
            if request.kind == "image" && request.options["background"] == "transparent" && !sub.background_made {
                let pictures = outputs.into_iter().zip(resources.iter().cloned()).collect();
                let (cut, cut_credits, said) = self
                    .cut_out(pictures, request, (saved.credit_limit, credits), work, &persist_key, &mut sub)
                    .await
                    .map_err(|failure| uncut(&sub, &failure))?;
                outputs = cut;
                credits = cut_credits;
                warning = said;
            }
            let promotions = if request.kind == "video" && outputs.len() == 1 { self.draft_promotions(request.model).await } else { None };
            if let (Some(resolutions), Some(output)) = (promotions, outputs.first_mut())
                && !sub.node_id.is_empty()
            {
                output.meta.insert("dreaminaDraft".into(), json!({ "projectId": sub.project_id, "nodeId": sub.node_id, "resolutions": resolutions }));
                keep_draft_node = true;
            }
        }
        self.release_run(&sub, keep_draft_node, managed, &persist_key).await;
        Ok(GeneratedMedia { outputs, revised_prompt: None, usage: None, credits, warning })
    }

    /// Once a run's results are in hand: its nodes come off the canvas after its job has saved them, or now, with its
    /// record, for a run no job keeps.
    async fn release_run(self: &Arc<Self>, sub: &DreaminaSubmission, keep_draft_node: bool, managed: bool, persist_key: &str) {
        let cleanup_nodes = cleanup_nodes_for(sub, keep_draft_node);
        if managed {
            register_cleanup_keeping(persist_key, self.clone(), cleanup_nodes, None);
        } else {
            for (project, node) in cleanup_nodes {
                self.discard(&project, &node).await;
            }
            self.forget_submission(persist_key).await;
        }
    }

    /// Reworks the one source (an image reference or a video clip): saves it as a node of its own, runs
    /// the rework on that node with the credit limit as the approved ceiling, follows it, downloads what it
    /// made and takes both nodes off the canvas. Dreamina names no price for a rework before it runs; the
    /// ceiling is what bounds it. A draft's promotion works on the draft's own node instead.
    async fn run_edit(self: &Arc<Self>, request: &DreaminaRequest<'_>, limit: i64, work: &Path) -> Result<Accepted, MediaFailure> {
        if request.model == EDIT_PROMOTE {
            return self.run_promotion(request, limit).await;
        }
        let edit = EDITS
            .iter()
            .find(|edit| edit.model == request.model && edit.kind == request.kind)
            .ok_or_else(|| MediaFailure::new(format!("Dreamina cannot rework a {} that way.", request.kind), "MEDIA_OPTION_UNSUPPORTED"))?;
        let contract = self.contract().await?;
        let offer = contract
            .offer(edit)
            .ok_or_else(|| MediaFailure::new(format!("The installed Dreamina CLI has no {} for a {}.", edit.step, edit.kind), "MEDIA_OPTION_UNSUPPORTED"))?;
        let flags = rework_flags(edit, offer, request.options).map_err(|message| MediaFailure::new(message, "MEDIA_OPTION_UNSUPPORTED"))?;
        match edit.model {
            EDIT_VIDEO_EDIT => {
                let [clip] = request.clips.as_slice() else {
                    return Err(MediaFailure::new(
                        "A video edit works on exactly one video; give the pictures it names as references.",
                        "MEDIA_TOO_MANY_REFERENCES",
                    ));
                };
                if clip.kind != "video" || request.prompt.trim().is_empty() {
                    return Err(MediaFailure::new("A video edit takes a video and a prompt saying what to change.", "MEDIA_OPTION_UNSUPPORTED"));
                }
                // The CLI states no limit for the pictures it names: as many as any video run takes without one.
                if request.references.len() > DEFAULT_VIDEO_REFERENCES {
                    return Err(MediaFailure::new(
                        format!("A video edit names at most {DEFAULT_VIDEO_REFERENCES} pictures; {} were given.", request.references.len()),
                        "MEDIA_TOO_MANY_REFERENCES",
                    ));
                }
                let mut flags = flags;
                flags.push(format!("--prompt={}", request.prompt.trim()));
                return self.rework(edit, &Source::Clip(clip), flags, &request.references, request, limit, work).await;
            }
            EDIT_TRANSLATE => {
                let ([clip], []) = (request.clips.as_slice(), request.references.as_slice()) else {
                    return Err(MediaFailure::new("A translation works on exactly one video.", "MEDIA_TOO_MANY_REFERENCES"));
                };
                if clip.kind != "video" {
                    return Err(MediaFailure::new("A translation works on exactly one video.", "MEDIA_TOO_MANY_REFERENCES"));
                }
                let languages = asked_languages(offer, request.options).map_err(|message| MediaFailure::new(message, "MEDIA_OPTION_UNSUPPORTED"))?;
                return self.rework_batch(edit, vec![Source::Clip(clip)], Some(languages), flags, request, limit, work).await;
            }
            _ => {}
        }
        let sources: Vec<Source> = match (request.kind, request.references.is_empty(), request.clips.is_empty()) {
            ("image", false, true) => request.references.iter().map(Source::Image).collect(),
            ("video", true, false) if request.clips.iter().all(|clip| clip.kind == "video") => request.clips.iter().map(Source::Clip).collect(),
            _ => return Err(MediaFailure::new(format!("A Dreamina rework takes only the {}s it reworks.", request.kind), "MEDIA_TOO_MANY_REFERENCES")),
        };
        let most = offer["sources"].as_u64().unwrap_or(1) as usize;
        if sources.len() > most {
            return Err(MediaFailure::new(
                format!("This rework takes at most {most} {}s at once; {} were given.", request.kind, sources.len()),
                "MEDIA_TOO_MANY_REFERENCES",
            ));
        }
        if let [source] = sources.as_slice() {
            return self.rework(edit, source, flags, &[], request, limit, work).await;
        }
        self.rework_batch(edit, sources, None, flags, request, limit, work).await
    }

    /// Runs the rework `edit` on `source` with its `flags` under the credit limit, naming `references` uploaded beside
    /// it; the source is saved under the title of `request`'s prompt.
    #[allow(clippy::too_many_arguments)]
    async fn rework(
        self: &Arc<Self>,
        edit: &Edit,
        source: &Source<'_>,
        mut flags: Vec<String>,
        references: &[ImageReference],
        request: &DreaminaRequest<'_>,
        limit: i64,
        work: &Path,
    ) -> Result<Accepted, MediaFailure> {
        let cancel = request.cancel;
        let node = node_id();
        let at = node.as_str();
        let title = source_title(request.prompt);
        let title = title.as_str();
        let named = Mutex::new(Vec::new());
        let named_ref = &named;
        let project = self
            .on_canvas(|project| async move {
                let placed = self.import(&project, at, source, title, cancel, work).await?;
                held(named_ref).clear();
                if let Placed::CanvasGone = placed {
                    return Ok(placed);
                }
                for (index, picture) in references.iter().enumerate() {
                    let path = work.join(format!("reference-{}.{}", index + 1, extension(picture.mime())));
                    match self.reference(&project, ("image", picture.bytes()), path, cancel).await {
                        Ok(Some(resource)) => held(named_ref).push(format!("--ref=res:{resource}")),
                        Ok(None) => return Ok(Placed::CanvasGone),
                        Err(failure) => {
                            self.discard(&project, at).await;
                            return Err(failure);
                        }
                    }
                }
                Ok(Placed::Done)
            })
            .await?;
        flags.extend(held(&named).drain(..));
        if cancel.is_cancelled() {
            self.discard(&project, &node).await;
            return Err(canceled());
        }
        let submit = uuid::Uuid::new_v4().to_string();
        let duration_seconds = match source {
            Source::Clip(clip) => clip.asset.as_ref().and_then(|asset| asset["durationSeconds"].as_f64()),
            _ => None,
        };
        let managed = job_id(request.options).is_some();
        let persist_key = job_id(request.options).unwrap_or(&submit);
        let mut submission = DreaminaSubmission {
            kind: "rework".to_owned(),
            submit_id: submit.clone(),
            project_id: project.clone(),
            node_id: node.clone(),
            output_node_id: None,
            credits: None,
            duration_seconds,
            canvas_url: self.saved().await.canvas_url,
            cutouts: Vec::new(),
            handover: None,
            background_made: false,
            said: None,
            said_at: None,
            items: Vec::new(),
        };
        let limit = match self.lane_turn(persist_key, request.options, cancel).await {
            Ok(now) => now.unwrap_or(limit),
            Err(failure) => {
                self.discard(&project, &node).await;
                return Err(failure);
            }
        };
        if let Err(failure) = self.record_submission(persist_key, &submission).await {
            self.discard(&project, &node).await;
            return Err(failure);
        }
        if !try_mark_submitted(persist_key, cancel) {
            self.forget_submission(persist_key).await;
            self.discard(&project, &node).await;
            return Err(canceled());
        }
        let args = [
            edit.args(),
            vec![format!("--project-id={project}"), format!("--node-id={node}")],
            flags,
            vec![format!("--submit-id={submit}"), format!("--credit-ceiling={limit}")],
        ]
        .concat();
        let run = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, None).await;
        let item = &run.data()["items"][0];
        let output = item["nodeId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
        if let Some(refused) = refusal(persist_key, &run, item, "the rework", limit) {
            self.forget_submission(persist_key).await;
            clear_submitted(persist_key);
            self.discard(&project, &node).await;
            return Err(refused);
        }
        let credits = item["authorizedCredits"].as_i64().or_else(|| run.data()["totalMaxCredits"].as_i64());
        submission.output_node_id = output.clone();
        submission.credits = credits;
        let answer = unclear_answer(persist_key, &run);
        (submission.said, submission.said_at) = (answer.said, answer.said_at);
        let _ = self.record_submission(persist_key, &submission).await;
        Ok(Accepted::Single(SingleRun { submission, persist_key: persist_key.to_owned(), managed, credits, charge_node: output, taken: answer.taken }))
    }

    /// Follows a rework or a promotion to its end and downloads what it made; both its nodes come off the canvas once
    /// its job has saved it.
    async fn follow_single(self: &Arc<Self>, run: SingleRun, request: &DreaminaRequest<'_>, work: &Path) -> Result<GeneratedMedia, MediaFailure> {
        let SingleRun { submission, persist_key, managed, credits, charge_node, taken } = run;
        let persist_key = persist_key.as_str();
        let project = submission.project_id.as_str();
        let followed = Followed { taken, ..Followed::of(persist_key, &submission) };
        let finished = match self.observe(followed, request.cancel, request.progress).await {
            Ok(finished) => finished,
            Err(failure) if is_refused(&failure) => {
                self.drop_refused(persist_key, &submission).await;
                return Err(failure);
            }
            Err(failure) => {
                if !managed {
                    self.forget_submission(persist_key).await;
                }
                return Err(if request.cancel.is_cancelled() { already_submitted_at(&submission) } else { post_submit_failure(&submission, failure) });
            }
        };
        let resources = match succeeded(&finished) {
            Ok(resources) => resources,
            Err(failure) => {
                for (project, node) in cleanup_nodes_for(&submission, false) {
                    self.discard(&project, &node).await;
                }
                self.forget_submission(persist_key).await;
                return Err(failure);
            }
        };
        // A result that could not be downloaded stays on the canvas, to be taken from the Dreamina site.
        let mut outputs = match self.download_all(project, &resources, submission.duration_seconds, work, request.cancel, &mut None).await {
            Ok(outputs) => outputs,
            Err(failure) => {
                if !managed {
                    self.forget_submission(persist_key).await;
                }
                return Err(post_submit_failure(&submission, failure));
            }
        };
        if let Some(node) = &charge_node {
            self.record_charges(project, node, &resources, &mut outputs).await;
        }
        self.release_run(&submission, false, managed, persist_key).await;
        Ok(GeneratedMedia { outputs, revised_prompt: None, usage: None, credits, warning: None })
    }

    /// Runs the rework `edit` once for each source, or once for each of `languages` on its one source, as one batch
    /// with the credit limit as the ceiling of the whole batch, so Dreamina prices it all before running any of it.
    /// Every source is saved as a node of its own and every run is journaled under its submit id before the batch
    /// is submitted.
    #[allow(clippy::too_many_arguments)]
    async fn rework_batch(
        self: &Arc<Self>,
        edit: &Edit,
        sources: Vec<Source<'_>>,
        languages: Option<Vec<String>>,
        mut flags: Vec<String>,
        request: &DreaminaRequest<'_>,
        limit: i64,
        work: &Path,
    ) -> Result<Accepted, MediaFailure> {
        let cancel = request.cancel;
        let nodes: Vec<String> = sources.iter().map(|_| node_id()).collect();
        let title = source_title(request.prompt);
        let (nodes_ref, sources_ref, title_ref) = (&nodes, &sources, title.as_str());
        let project = self
            .on_canvas(|project| async move {
                for (index, source) in sources_ref.iter().enumerate() {
                    let placed = self.import(&project, &nodes_ref[index], source, title_ref, cancel, &work.join(format!("source-{index}"))).await;
                    if !matches!(placed, Ok(Placed::Done)) {
                        self.discard_all(&project, &nodes_ref[..index]).await;
                        return placed;
                    }
                }
                Ok(Placed::Done)
            })
            .await?;
        let languages = match languages {
            Some(asked) => {
                let offered = match self.inspect_translation(&project, &nodes[0], cancel).await {
                    Ok(facts) => offered_languages(&facts, &asked).map_err(|message| MediaFailure::new(message, "MEDIA_OPTION_UNSUPPORTED")),
                    Err(failure) => Err(failure),
                };
                match offered {
                    Ok(languages) => languages,
                    Err(failure) => {
                        self.discard_all(&project, &nodes).await;
                        return Err(failure);
                    }
                }
            }
            None => Vec::new(),
        };
        if cancel.is_cancelled() {
            self.discard_all(&project, &nodes).await;
            return Err(canceled());
        }
        let duration = |source: &Source| match source {
            Source::Clip(clip) => clip.asset.as_ref().and_then(|asset| asset["durationSeconds"].as_f64()),
            _ => None,
        };
        let item = |index: usize, source: usize, language: &str| BatchItem {
            index,
            source,
            submit_id: uuid::Uuid::new_v4().to_string(),
            node_id: nodes[source].clone(),
            language: language.to_owned(),
            output_node_id: None,
            credits: None,
            duration_seconds: duration(&sources[source]),
            failed: None,
            unsubtitled: None,
            collected: false,
        };
        let items: Vec<BatchItem> = if languages.is_empty() {
            (0..sources.len()).map(|index| item(index, index, "")).collect()
        } else {
            languages.iter().enumerate().map(|(index, language)| item(index, 0, language)).collect()
        };
        let first = items[0].submit_id.clone();
        let persist_key = job_id(request.options).unwrap_or(&first).to_owned();
        let mut submission = DreaminaSubmission {
            kind: "batch".to_owned(),
            submit_id: first,
            project_id: project.clone(),
            node_id: String::new(),
            output_node_id: None,
            credits: None,
            duration_seconds: None,
            canvas_url: self.saved().await.canvas_url,
            cutouts: Vec::new(),
            handover: None,
            background_made: false,
            said: None,
            said_at: None,
            items,
        };
        let limit = match self.lane_turn(&persist_key, request.options, cancel).await {
            Ok(now) => now.unwrap_or(limit),
            Err(failure) => {
                self.discard_all(&project, &nodes).await;
                return Err(failure);
            }
        };
        if let Err(failure) = self.record_submission(&persist_key, &submission).await {
            self.discard_all(&project, &nodes).await;
            return Err(failure);
        }
        if !try_mark_submitted(&persist_key, cancel) {
            self.forget_submission(&persist_key).await;
            self.discard_all(&project, &nodes).await;
            return Err(canceled());
        }
        let mut args = edit.args();
        args.push(format!("--project-id={project}"));
        args.extend(nodes.iter().map(|node| format!("--node-id={node}")));
        args.extend(languages.iter().map(|language| format!("--target-language={language}")));
        args.append(&mut flags);
        args.extend(submission.items.iter().map(|item| format!("--submit-id={}", item.submit_id)));
        args.push(format!("--credit-ceiling={limit}"));
        let run = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, None).await;
        // Refused as a whole, the batch ran nothing; any other end may have run every item, each followed by its id.
        let mut refused = if run.ok() { Vec::new() } else { refusal(&persist_key, &run, &Value::Null, "the rework", limit).into_iter().collect() };
        if refused.is_empty() && run.ok() {
            let replies = run.data()["items"].as_array().map(Vec::as_slice).unwrap_or_default();
            for item in &mut submission.items {
                let Some(reply) = replies.iter().find(|reply| reply["submitId"] == item.submit_id.as_str()) else { continue };
                if let Some(failure) = refusal(&persist_key, &run, reply, "the rework", limit) {
                    item.failed = Some(failure.message.clone());
                    refused.push(failure);
                    continue;
                }
                item.output_node_id = reply["nodeId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
                item.credits = reply["authorizedCredits"].as_i64();
            }
        }
        if (!run.ok() && !refused.is_empty()) || submission.items.iter().all(|item| item.failed.is_some()) {
            self.forget_submission(&persist_key).await;
            clear_submitted(&persist_key);
            self.discard_all(&project, &nodes).await;
            let first = refused.swap_remove(0);
            if submission.items.len() == 1 || !run.ok() {
                return Err(first);
            }
            return Err(MediaFailure { message: bound_message(format!("Dreamina refused every item: {}", failed_items(&submission.items))), ..first });
        }
        let answer = unclear_answer(&persist_key, &run);
        (submission.said, submission.said_at) = (answer.said, answer.said_at);
        let _ = self.record_submission(&persist_key, &submission).await;
        Ok(Accepted::Batch { submission, persist_key, taken: answer.taken })
    }

    /// Follows every run of a batch not yet collected, each on its own, and hands back what each made marked with
    /// its source, language and place in the batch, what made nothing named in the warning of the first result. A
    /// run not collected now (its result could not be downloaded, it was still unfinished at its last query, or Dreamina
    /// left it to the user) stays journaled under its id beside what the others made, so a recovery collects it instead
    /// of submitting it twice; when no run was collected the batch fails as such a single run does, with its code. A batch
    /// that handed over results before fails with what the warning would say. `taken`: Dreamina took it just now.
    async fn follow_batch(
        self: &Arc<Self>,
        sub: &mut DreaminaSubmission,
        request: &DreaminaRequest<'_>,
        work: &Path,
        persist_key: &str,
        mut taken: bool,
    ) -> Result<GeneratedMedia, MediaFailure> {
        let managed = job_id(request.options).is_some();
        let subtitles = request.options["subtitles"] == true;
        let job = held(&SUBMITTED_HOOKS).get(persist_key).cloned();
        let late = job.as_ref().is_some_and(|job| job.asked_late());
        let (mut outputs, mut credits) = (Vec::new(), None::<i64>);
        let (mut collected, mut open, mut open_code, mut timed_out) = (Vec::new(), Vec::new(), None, false);
        // Whether asking on brings nothing of any run left open.
        let mut definite = true;
        let total = sub.items.len();
        // Shared by the batch: results that cannot be fetched hold up the others for one such time, not one each.
        let mut retry_until = None;
        for position in 0..total {
            let item = sub.items[position].clone();
            if item.failed.is_some() || item.collected {
                continue;
            }
            let followed = Followed { submit: &item.submit_id, taken: std::mem::take(&mut taken), ..Followed::of(persist_key, sub) };
            let finished = match self.observe(followed, request.cancel, request.progress).await {
                Ok(finished) => finished,
                Err(failure) if is_refused(&failure) => {
                    sub.items[position].failed = sub.said.clone();
                    let _ = self.record_submission(persist_key, sub).await;
                    continue;
                }
                Err(_) if request.cancel.is_cancelled() => return Err(already_submitted_at(sub)),
                Err(failure) => {
                    timed_out |= failure.code.as_deref() == Some(MEDIA_TIMEOUT);
                    definite &= failure.definite;
                    open.push(format!("{} ({})", item.label(), failure.message.trim_end_matches('.')));
                    open_code.get_or_insert(failure.code);
                    continue;
                }
            };
            let resources = match succeeded(&finished) {
                Ok(resources) => resources,
                Err(failure) => {
                    sub.items[position].failed = Some(failure.message);
                    let _ = self.record_submission(persist_key, sub).await;
                    continue;
                }
            };
            let folder = work.join(format!("item-{position}"));
            let mut made = match self.download_all(&sub.project_id, &resources, item.duration_seconds, &folder, request.cancel, &mut retry_until).await {
                Ok(made) => made,
                Err(_) if request.cancel.is_cancelled() => return Err(already_submitted_at(sub)),
                Err(failure) => {
                    definite &= failure.definite;
                    open.push(format!("{} ({})", item.label(), failure.message.trim_end_matches('.')));
                    open_code.get_or_insert(failure.code);
                    continue;
                }
            };
            if let Some(node) = item.output_node_id.as_deref() {
                self.record_charges(&sub.project_id, node, &resources, &mut made).await;
            }
            let mut unsubtitled = Vec::new();
            for (number, (output, resource)) in made.iter_mut().zip(&resources).enumerate() {
                output.meta.insert("sourceIndex".into(), json!(item.source));
                // Its place in the whole batch, the same on every recovery, so a result saved before is not saved again.
                output.meta.insert("outputIndex".into(), json!(position + number * total));
                if !item.language.is_empty() {
                    output.meta.insert("language".into(), json!(item.language));
                }
                if subtitles {
                    match self.subtitle(&sub.project_id, resource, &folder.join(format!("subtitle-{number}"))).await {
                        Ok(subtitle) => {
                            output.meta.insert("subtitle".into(), subtitle);
                        }
                        Err(failure) => unsubtitled.push(failure.message),
                    }
                }
            }
            sub.items[position].unsubtitled = (!unsubtitled.is_empty()).then(|| unsubtitled.join("; "));
            if let Some(spent) = item.credits {
                credits = Some(credits.unwrap_or(0) + spent);
            }
            outputs.extend(made);
            collected.push(position);
        }
        let unmade = sub.items.iter().filter(|item| item.failed.is_some()).count();
        let mut warnings = Vec::new();
        if unmade > 0 {
            warnings.push(format!("Dreamina made {} of {total}; nothing came of {}.", total - unmade, failed_items(&sub.items)));
        }
        if !open.is_empty() {
            let when = if (late || timed_out) && !definite { "" } else { " on the next start" };
            warnings.push(format!("Still to collect from Dreamina, by its own id{when}: {}.", open.join("; ")));
        }
        warnings.extend(sub.items.iter().filter_map(|item| Some(format!("{} came without its subtitle ({})", item.label(), item.unsubtitled.as_deref()?))));
        if outputs.is_empty() {
            let handed_over = sub.items.iter().any(|item| item.collected);
            if open.is_empty() {
                for (project, node) in cleanup_nodes_for(sub, false) {
                    self.discard(&project, &node).await;
                }
                self.forget_submission(persist_key).await;
                if !handed_over && sub.said.is_some() && sub.items.iter().all(|item| item.failed == sub.said) {
                    clear_submitted(persist_key);
                    return Err(refused_by_dreamina(sub.said.as_deref()));
                }
                let message = if handed_over { warnings.join(" ") } else { format!("Dreamina made nothing: {}", failed_items(&sub.items)) };
                return Err(MediaFailure::new(bound_message(message), "MEDIA_UPSTREAM_FAILED"));
            }
            let message = if handed_over { warnings.join(" ") } else { format!("Dreamina did not hand over {}", open.join("; ")) };
            let mut failure = MediaFailure::new(bound_message(message), "MEDIA_UPSTREAM_FAILED");
            failure.code = open_code.flatten().or(failure.code);
            failure.definite = definite;
            return Err(post_submit_failure(sub, failure));
        }
        if let Some(job) = job.filter(|_| !open.is_empty() && definite) {
            job.settled();
        }
        if !warnings.is_empty() {
            outputs[0].meta.insert("warning".into(), json!(bound_message(warnings.join(" "))));
        }
        let mut after = sub.clone();
        for position in collected {
            after.items[position].collected = true;
        }
        let (nodes, keep) = if unresolved(&after) { (settled_nodes(&after), Some(after)) } else { (cleanup_nodes_for(sub, false), None) };
        if managed {
            register_cleanup_keeping(persist_key, self.clone(), nodes, keep);
        } else {
            for (project, node) in nodes {
                self.discard(&project, &node).await;
            }
            match keep {
                Some(open_runs) => {
                    let _ = self.record_submission(persist_key, &open_runs).await;
                }
                None => self.forget_submission(persist_key).await,
            }
        }
        Ok(GeneratedMedia { outputs, revised_prompt: None, usage: None, credits, warning: None })
    }

    async fn discard_all(&self, project: &str, nodes: &[String]) {
        for node in nodes {
            self.discard(project, node).await;
        }
    }

    /// What Dreamina can translate the saved video into, asked without charge: `{ languages, maxLanguages,
    /// maxSourceSeconds? }`, or why it cannot translate it.
    async fn inspect_translation(&self, project: &str, node: &str, cancel: &CancellationToken) -> Result<Value, MediaFailure> {
        let args = vec![arg("node"), arg("translate"), arg("video"), arg("inspect"), format!("--project-id={project}"), format!("--node-id={node}")];
        let reply = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, Some(cancel.clone())).await;
        if cancel.is_cancelled() {
            return Err(canceled());
        }
        if !reply.ok() {
            return Err(step_failure("check the video for translation", &reply));
        }
        let item = &reply.data()["items"][0];
        let facts = &item["preflight"]["videoTranslation"];
        let languages: Vec<&str> = facts["targetLanguages"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if item["errorCode"].as_i64().is_some_and(|code| code != 0) || languages.is_empty() {
            let reasons: Vec<&str> = item["diagnostics"].as_array().into_iter().flatten().filter_map(|entry| entry["detail"].as_str()).collect();
            let why = if reasons.is_empty() { "it is not eligible.".to_owned() } else { redact_cli_text(&reasons.join(" ")) };
            return Err(MediaFailure::new(bound_message(format!("Dreamina cannot translate this video: {why}")), "MEDIA_OPTION_UNSUPPORTED"));
        }
        let mut found = json!({ "languages": languages, "maxLanguages": facts["maxLanguages"] });
        if let Some(most) = facts["maxSourceDurationMs"].as_f64() {
            found["maxSourceSeconds"] = mixdog_js::json_number(most / 1000.0);
        }
        Ok(found)
    }

    /// The languages Dreamina can translate `clip` into, read without charge from a node of it saved for the
    /// question and taken off again, all of it within the price budget; a CLI that cannot translate is told before
    /// anything is uploaded.
    pub async fn translation_languages(self: &Arc<Self>, clip: &MediaClip) -> Result<Value, MediaFailure> {
        if !self.saved().await.connected {
            return Err(MediaFailure::new(NOT_CONNECTED, "MEDIA_LANE_UNAUTHENTICATED"));
        }
        if clip.kind != "video" {
            return Err(MediaFailure::new("A translation works on a video.", "MEDIA_OPTION_UNSUPPORTED"));
        }
        let budget = self.price_budget();
        let translate = EDITS.iter().find(|edit| edit.model == EDIT_TRANSLATE).expect("translation is a rework");
        let cancel = CancellationToken::new();
        let work = ScratchGuard::new(&self.scratch, self.io);
        let node = node_id();
        let source = Source::Clip(clip);
        let placed = Mutex::new(None::<String>);
        let (at, source_ref, cancel_ref, work_path, placed_ref) = (node.as_str(), &source, &cancel, work.path(), &placed);
        let step = async {
            if self.contract().await?.offer(translate).is_none() {
                return Err(MediaFailure::new("The installed Dreamina CLI cannot translate a video; update it.", "MEDIA_OPTION_UNSUPPORTED"));
            }
            // The clip is the user's own: it goes only to a canvas of the account and space chosen in Mixdog.
            self.check_payer().await?;
            let project = self
                .on_canvas(|project| async move {
                    let imported = self.import(&project, at, source_ref, CANVAS_NAME, cancel_ref, work_path).await;
                    if matches!(imported, Ok(Placed::Done)) {
                        *held(placed_ref) = Some(project);
                    }
                    imported
                })
                .await?;
            let found = self.inspect_translation(&project, at, cancel_ref).await;
            held(placed_ref).take();
            self.discard(&project, at).await;
            found
        };
        let found = tokio::select! {
            found = step => found,
            () = mixdog_rt::time::sleep(budget) => {
                cancel.cancel();
                if let Some(project) = held(&placed).take() {
                    self.discard_in_background(project, node.clone());
                }
                Err(price_timeout())
            }
        };
        work.cleanup().await;
        found
    }

    /// The subtitle Dreamina attached to a translated result: `{ fileName, text }`.
    async fn subtitle(&self, project: &str, resource: &str, folder: &Path) -> Result<Value, MediaFailure> {
        let created = folder.to_path_buf();
        on_disk(self.io, move |lane| mixdog_fsio::create_dir_all(lane, &created))
            .await
            .map_err(|error| MediaFailure::new(format!("The subtitle could not be received: {error}"), "MEDIA_UPSTREAM_FAILED"))?;
        let args = vec![
            arg("resource"),
            arg("download"),
            arg(resource),
            format!("--project-id={project}"),
            format!("--output={}", folder.display()),
            arg("--attachment=subtitle"),
        ];
        let reply = self.cli.run(args, TRANSFER_TIMEOUT, None).await;
        let reported = PathBuf::from(reply.data()["path"].as_str().unwrap_or_default());
        if !reply.ok() || reported.as_os_str().is_empty() {
            return Err(step_failure("download the subtitle", &reply));
        }
        let name = reported.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let bytes = read_result_bounded(self.io, folder.to_path_buf(), reported, MAX_GENERATED_MEDIA_BYTES).await?;
        let text = String::from_utf8(bytes).map_err(|_| MediaFailure::new("The subtitle Dreamina sent is not text.", "MEDIA_UPSTREAM_FAILED"))?;
        Ok(json!({ "fileName": name, "text": text }))
    }

    /// How many sources the rework `model` of `kind` takes at once on the installed CLI.
    pub async fn rework_sources(&self, model: &str, kind: &str) -> usize {
        let Ok(contract) = self.contract().await else { return 1 };
        EDITS
            .iter()
            .find(|edit| edit.model == model && edit.kind == kind)
            .and_then(|edit| contract.offer(edit))
            .and_then(|offer| offer["sources"].as_u64())
            .map_or(1, |most| most as usize)
    }

    /// Renders a draft in full: the draft's node, kept on the canvas when it was made, is promoted to the
    /// chosen resolution with the credit limit as the approved ceiling. The draft stays, to be promoted
    /// again; the final video's node is taken off once it is read.
    async fn run_promotion(self: &Arc<Self>, request: &DreaminaRequest<'_>, limit: i64) -> Result<Accepted, MediaFailure> {
        let [clip] = request.clips.as_slice() else {
            return Err(MediaFailure::new("A promotion takes exactly one draft video.", "MEDIA_TOO_MANY_REFERENCES"));
        };
        let draft = clip
            .asset
            .as_ref()
            .map(|asset| &asset["dreaminaDraft"])
            .filter(|draft| draft.is_object())
            .ok_or_else(|| MediaFailure::new("This video is not a Dreamina draft that can be promoted.", "MEDIA_OPTION_UNSUPPORTED"))?;
        let (project, node) = (draft["projectId"].as_str().unwrap_or_default(), draft["nodeId"].as_str().unwrap_or_default());
        let offered: Vec<&str> = draft["resolutions"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let resolution = request
            .options
            .get("resolution")
            .map(value_text)
            .filter(|value| offered.contains(&value.as_str()))
            .ok_or_else(|| MediaFailure::new(format!("This draft is promoted to {}.", offered.join(", ")), "MEDIA_OPTION_UNSUPPORTED"))?;
        if request.cancel.is_cancelled() {
            return Err(canceled());
        }
        let submit = uuid::Uuid::new_v4().to_string();
        let duration_seconds = clip.asset.as_ref().and_then(|asset| asset["durationSeconds"].as_f64());
        let managed = job_id(request.options).is_some();
        let persist_key = job_id(request.options).unwrap_or(&submit);
        let saved = self.saved().await;
        let canvas_url = if saved.project_id == project { saved.canvas_url } else { String::new() };
        let mut submission = DreaminaSubmission {
            kind: "promotion".to_owned(),
            submit_id: submit.clone(),
            project_id: project.to_owned(),
            node_id: node.to_owned(),
            output_node_id: None,
            credits: None,
            duration_seconds,
            canvas_url,
            cutouts: Vec::new(),
            handover: None,
            background_made: false,
            said: None,
            said_at: None,
            items: Vec::new(),
        };
        let limit = self.lane_turn(persist_key, request.options, request.cancel).await?.unwrap_or(limit);
        self.record_submission(persist_key, &submission).await?;
        if !try_mark_submitted(persist_key, request.cancel) {
            self.forget_submission(persist_key).await;
            return Err(canceled());
        }
        let args = vec![
            arg("node"),
            arg("promote"),
            arg("video-sample"),
            format!("--project-id={project}"),
            format!("--node-id={node}"),
            format!("--resolution={resolution}"),
            format!("--submit-id={submit}"),
            format!("--credit-ceiling={limit}"),
        ];
        let run = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, None).await;
        let data = run.data();
        if gone(&run) {
            self.forget_submission(persist_key).await;
            clear_submitted(persist_key);
            return Err(MediaFailure::new("The draft is no longer on the Dreamina canvas.", "MEDIA_UPSTREAM_FAILED"));
        }
        if let Some(refused) = refusal(persist_key, &run, data, "the promotion", limit) {
            self.forget_submission(persist_key).await;
            clear_submitted(persist_key);
            return Err(refused);
        }
        let credits = data["authorizedCredits"].as_i64().or_else(|| data["totalMaxCredits"].as_i64());
        let output = data["nodeId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
        submission.output_node_id = output;
        submission.credits = credits;
        let answer = unclear_answer(persist_key, &run);
        (submission.said, submission.said_at) = (answer.said, answer.said_at);
        let _ = self.record_submission(persist_key, &submission).await;
        Ok(Accepted::Single(SingleRun { submission, persist_key: persist_key.to_owned(), managed, credits, charge_node: None, taken: answer.taken }))
    }

    /// Credits one generation of the request would cost: the price Dreamina last named for the same
    /// account, model, mode, options and references (and, for speech, words) while fresh, else the quote
    /// of a node saved for it without running. Never uploads attached files for a pre-Generate preview.
    pub async fn price(
        self: &Arc<Self>,
        (kind, model, prompt): (&str, &str, &str),
        options: &Value,
        references: Vec<ImageReference>,
        clips: &[MediaClip],
    ) -> Result<i64, MediaFailure> {
        self.ensure_scratch_swept().await;
        let saved = self.saved().await;
        if !saved.connected {
            return Err(MediaFailure::new(NOT_CONNECTED, "MEDIA_LANE_UNAUTHENTICATED"));
        }
        let started = Instant::now();
        let budget = self.price_budget();
        let prompt = if kind == "audio" { prompt } else { PRICE_PROMPT };
        let counts = counts_of(references.len(), clips);
        let (mode, flags) = match mixdog_rt::time::timeout(budget, self.plan(kind, model, counts, options)).await {
            Ok(planned) => planned?,
            Err(_) => return Err(price_timeout()),
        };
        let key = price_key(&saved.account_key, kind, model, &mode, &flags, counts, prompt);
        if let Some((credits, at)) = held(&self.prices).get(&key).copied()
            && at.elapsed() < PRICE_CACHE_TTL
        {
            return Ok(credits);
        }
        // Preview pricing never uploads attached local files; they leave the machine only on Generate.
        if counts.total() > 0 {
            return Err(MediaFailure::new("Price is checked when generation starts.", MEDIA_PRICE_DEFERRED));
        }
        let Some(remaining) = budget.checked_sub(started.elapsed()).filter(|duration| !duration.is_zero()) else {
            return Err(price_timeout());
        };
        let (flight, joined) = {
            let mut pricing = held(&self.pricing);
            if let Some((_, existing)) = pricing.get(&key) {
                (existing.clone(), true)
            } else {
                let id = self.flight_seq.fetch_add(1, Ordering::Relaxed);
                let this = self.clone();
                let key_owned = key.clone();
                let kind = kind.to_owned();
                let model = model.to_owned();
                let prompt = prompt.to_owned();
                let options = options.clone();
                let mode = mode.clone();
                let flags = flags.clone();
                let task = tokio::spawn(async move {
                    let result = this.run_price_preview(&kind, &model, &prompt, &options, &mode, &flags, remaining).await;
                    if let Ok(credits) = result
                        && held(&this.pricing).get(&key_owned).is_some_and(|(cur, _)| *cur == id)
                    {
                        held(&this.prices).insert(key_owned.clone(), (credits, Instant::now()));
                    }
                    let mut pricing = held(&this.pricing);
                    if pricing.get(&key_owned).is_some_and(|(cur, _)| *cur == id) {
                        pricing.remove(&key_owned);
                    }
                    result
                });
                let shared: PriceFlight =
                    async move { task.await.unwrap_or_else(|_| Err(MediaFailure::new("Dreamina price check ended unexpectedly.", "MEDIA_UPSTREAM_FAILED"))) }
                        .boxed()
                        .shared();
                pricing.insert(key, (id, shared.clone()));
                (shared, false)
            }
        };
        if joined {
            match mixdog_rt::time::timeout(remaining, flight).await {
                Ok(result) => result,
                Err(_) => Err(price_timeout()),
            }
        } else {
            flight.await
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_price_preview(
        self: &Arc<Self>,
        kind: &str,
        model: &str,
        prompt: &str,
        options: &Value,
        mode: &Value,
        flags: &[String],
        budget: Duration,
    ) -> Result<i64, MediaFailure> {
        let cancel = CancellationToken::new();
        let work = ScratchGuard::new(&self.scratch, self.io);
        let node = node_id();
        let placed_project = Arc::new(Mutex::new(None::<String>));
        let step = {
            let cancel = cancel.clone();
            let placed_project = placed_project.clone();
            let work_path = work.path().to_path_buf();
            let node_ref = node.clone();
            async move {
                self.check_payer().await?;
                let request =
                    DreaminaRequest { kind, model, prompt, options, references: Vec::new(), clips: Vec::new(), cancel: &cancel, progress: &|_: f64| {} };
                let project = self.placed_with(&node_ref, &request, mode, flags, &work_path, PlaceOptions::preview(), Some(&placed_project)).await?;
                let quoted = self.quote(&project, &node_ref, &cancel, PRICE_STEP_TIMEOUT).await;
                *held(&placed_project) = None;
                self.discard_in_background(project, node_ref);
                quoted
            }
        };
        let (result, timed_out) = tokio::select! {
            quoted = step => (quoted, false),
            () = mixdog_rt::time::sleep(budget) => {
                cancel.cancel();
                if let Some(project) = held(&placed_project).take() {
                    self.discard_in_background(project, node);
                }
                (Err(price_timeout()), true)
            }
        };
        if timed_out {
            tokio::spawn(async move { work.cleanup().await });
        } else {
            work.cleanup().await;
        }
        result
    }

    /// The mode the references choose on the model and the flags of the options, refused as Dreamina would refuse them.
    async fn plan(self: &Arc<Self>, kind: &str, model: &str, counts: Counts, options: &Value) -> Result<(Value, Vec<String>), MediaFailure> {
        let rows = self.models().await.map_err(|failure| catalog_unavailable(failure, "The Dreamina model list is unavailable."))?;
        let row = rows
            .iter()
            .find(|row| row["model"] == model && row["type"] == kind)
            .ok_or_else(|| MediaFailure::new(format!("model \"{model}\" is not available on Dreamina"), "MEDIA_MODEL_UNSUPPORTED"))?;
        let label = row["displayName"].as_str().unwrap_or(model);
        let voiced = kind == "audio" && options["voice"].as_str().is_some_and(|voice| !voice.is_empty());
        let mode = mode_for(row, counts, options["referenceMode"].as_str(), voiced).ok_or_else(|| {
            if !voiced && mode_for(row, counts, None, true).is_some() {
                return MediaFailure::new(format!("{label} reads only in a voice from its list; choose one of its voices."), "MEDIA_OPTION_UNSUPPORTED");
            }
            MediaFailure::new(
                format!("{label} does not take {} image(s), {} video(s) and {} audio clip(s) together.", counts.image, counts.video, counts.audio),
                "MEDIA_TOO_MANY_REFERENCES",
            )
        })?;
        let flags = option_flags(mode, kind, options).map_err(|message| MediaFailure::new(message, "MEDIA_OPTION_UNSUPPORTED"))?;
        Ok((mode.clone(), flags))
    }

    /// Saves the node on the working canvas, on a new one when the old was deleted on the Dreamina site;
    /// answers the canvas it is on.
    #[allow(clippy::too_many_arguments)]
    async fn placed_with(
        self: &Arc<Self>,
        node: &str,
        request: &DreaminaRequest<'_>,
        mode: &Value,
        flags: &[String],
        work: &Path,
        place_options: PlaceOptions,
        active_project: Option<&Arc<Mutex<Option<String>>>>,
    ) -> Result<String, MediaFailure> {
        self.on_canvas(|project| {
            let active_project = active_project.cloned();
            async move {
                if let Some(slot) = active_project.as_ref() {
                    *held(slot) = Some(project.clone());
                }
                let result = self.place(&project, node, request, mode, flags, work, &place_options).await;
                if matches!(result, Ok(Placed::CanvasGone) | Err(_))
                    && let Some(slot) = active_project.as_ref()
                {
                    *held(slot) = None;
                }
                result
            }
        })
        .await
    }

    /// Runs `step` on the working canvas, again on a new one when the old was deleted on the Dreamina site;
    /// answers the canvas it ran on.
    async fn on_canvas<F, Fut>(self: &Arc<Self>, step: F) -> Result<String, MediaFailure>
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = Result<Placed, MediaFailure>>,
    {
        let mut project = self.canvas().await?;
        if let Placed::CanvasGone = step(project.clone()).await? {
            // Deleted on the Dreamina site: nothing could have taken effect on it.
            self.forget_canvas(&project).await;
            project = self.canvas().await?;
            if let Placed::CanvasGone = step(project.clone()).await? {
                return Err(MediaFailure::new("Dreamina deleted its canvas while the generation was being placed.", "MEDIA_UPSTREAM_FAILED"));
            }
        }
        Ok(project)
    }

    /// Stages a file (an image, a video or an audio clip of `media` type) in `work` and uploads it to the
    /// canvas: its resource id, or `None` when the canvas no longer exists.
    async fn upload(
        &self,
        project: &str,
        (media, bytes): (&str, &[u8]),
        path: PathBuf,
        cancel: &CancellationToken,
        step: &str,
    ) -> Result<Option<String>, MediaFailure> {
        let (bytes, target) = (bytes.to_vec(), path.clone());
        on_disk(self.io, move |lane| {
            if let Some(folder) = target.parent() {
                mixdog_fsio::create_dir_all(lane, folder)?;
            }
            mixdog_fsio::write(lane, &target, bytes)
        })
        .await
        .map_err(|error| MediaFailure::new(format!("A file could not be staged: {error}"), "MEDIA_REFERENCE_UNAVAILABLE"))?;
        let args = vec![arg("resource"), arg("upload"), format!("--project-id={project}"), format!("--file={}", path.display()), format!("--type={media}")];
        let reply = self.cli.run(args, TRANSFER_TIMEOUT, Some(cancel.clone())).await;
        if cancel.is_cancelled() {
            return Err(canceled());
        }
        if gone(&reply) {
            return Ok(None);
        }
        let resource = reply.data()["resourceId"].as_str().unwrap_or_default();
        if !reply.ok() || resource.is_empty() {
            return Err(step_failure(step, &reply));
        }
        Ok(Some(resource.to_owned()))
    }

    /// A reference's resource on the canvas: uploaded the first time it is used there and named by that
    /// upload in every later price and generation; `None` when the canvas no longer exists.
    async fn reference(&self, project: &str, (media, bytes): (&str, &[u8]), path: PathBuf, cancel: &CancellationToken) -> Result<Option<String>, MediaFailure> {
        let content: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        let upload = held(&self.uploads).entry((project.to_owned(), format!("{media} {content}"))).or_default().clone();
        let step = format!("upload a reference {media}");
        // A failed upload keeps nothing, so the next use uploads again; `Err(None)` is a canvas gone.
        let uploaded = upload
            .get_or_try_init(|| async move {
                self.upload(project, (media, bytes), path, cancel, &step).await.map_err(Some).and_then(|resource| resource.ok_or(None))
            })
            .await;
        match uploaded {
            Ok(resource) => Ok(Some(resource.clone())),
            Err(None) => Ok(None),
            Err(Some(failure)) => Err(failure),
        }
    }

    /// Uploads what a rework reworks and saves it as a node of its own under `title`; `CanvasGone` when the
    /// canvas no longer exists.
    async fn import(
        &self,
        project: &str,
        node: &str,
        source: &Source<'_>,
        title: &str,
        cancel: &CancellationToken,
        work: &Path,
    ) -> Result<Placed, MediaFailure> {
        let kind = source.kind();
        let path = work.join(format!("source.{}", extension(source.mime())));
        let Some(resource) = self.upload(project, (kind, source.bytes()), path, cancel, &format!("upload the {kind}")).await? else {
            return Ok(Placed::CanvasGone);
        };
        let args = vec![
            arg("node"),
            arg("create"),
            arg(kind),
            format!("--project-id={project}"),
            format!("--node-id={node}"),
            format!("--resource-id={resource}"),
            arg("--import-kind=local_upload"),
            format!("--title={title}"),
        ];
        let reply = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, None).await;
        if gone(&reply) {
            return Ok(Placed::CanvasGone);
        }
        if !reply.ok() {
            self.discard(project, node).await;
            return Err(step_failure(&format!("save the {kind}"), &reply));
        }
        Ok(Placed::Done)
    }

    /// The most credits the saved node can cost. A node Dreamina could not price has no price, not a price of 0.
    async fn quote(&self, project: &str, node: &str, cancel: &CancellationToken, timeout: Duration) -> Result<i64, MediaFailure> {
        let args = vec![arg("node"), arg("quote"), format!("--project-id={project}"), format!("--node-id={node}")];
        let reply = self.cli.run(args, timeout, Some(cancel.clone())).await;
        if cancel.is_cancelled() {
            return Err(canceled());
        }
        if !reply.ok() {
            return Err(step_failure("price the generation", &reply));
        }
        if let Some(message) = reply.data()["items"].as_array().into_iter().flatten().find_map(|item| item["error"]["message"].as_str()) {
            return Err(MediaFailure::new(
                bound_message(format!("Dreamina could not price the generation: {}", redact_cli_text(message))),
                "MEDIA_UPSTREAM_FAILED",
            ));
        }
        reply.data()["totalMaxCredits"].as_i64().ok_or_else(|| MediaFailure::new("Dreamina gave no price for the generation.", "MEDIA_UPSTREAM_FAILED"))
    }

    async fn run_node(self: &Arc<Self>, request: &DreaminaRequest<'_>, account_key: &str, mut limit: i64, work: &Path) -> Result<Accepted, MediaFailure> {
        let counts = request.counts();
        let (mode, flags) = self.plan(request.kind, request.model, counts, request.options).await?;
        let key = price_key(account_key, request.kind, request.model, &mode, &flags, counts, request.prompt);
        let node = node_id();
        let project = self.placed_with(&node, request, &mode, &flags, work, PlaceOptions::generation(), None).await?;
        let lane_key = job_id(request.options);
        let at = [format!("--project-id={project}"), format!("--node-id={node}")];
        let (total, cut_out, token) = loop {
            match self.lane_turn(lane_key.unwrap_or_default(), request.options, request.cancel).await {
                Ok(now) => limit = now.unwrap_or(limit),
                Err(failure) => {
                    self.discard(&project, &node).await;
                    return Err(failure);
                }
            }
            let total = match self.quote(&project, &node, request.cancel, DEFAULT_PROCESS_TIMEOUT).await {
                Ok(total) => total,
                Err(failure) => {
                    self.discard(&project, &node).await;
                    return Err(failure);
                }
            };
            held(&self.prices).insert(key.clone(), (total, Instant::now()));
            let cut_out = cuts_out(request.kind, request.options, &flags);
            let stopped = if let Err(over) = check_credit_limit(cut_out, total, limit) {
                Some(over)
            } else if request.cancel.is_cancelled() {
                Some(canceled())
            } else {
                None
            };
            if let Some(stopped) = stopped {
                self.discard(&project, &node).await;
                return Err(stopped);
            }
            let confirm = self
                .cli
                .run(
                    [vec![arg("node"), arg("confirm")], at.to_vec(), vec![format!("--credit-ceiling={total}")]].concat(),
                    DEFAULT_PROCESS_TIMEOUT,
                    Some(request.cancel.clone()),
                )
                .await;
            if request.cancel.is_cancelled() {
                self.discard(&project, &node).await;
                return Err(canceled());
            }
            let token = confirm.data()["creditConfirmationToken"].as_str().unwrap_or_default().to_owned();
            if !confirm.ok() || token.is_empty() {
                self.discard(&project, &node).await;
                return Err(step_failure("approve the price", &confirm));
            }
            // Another job may have been refused since: a price approved before that pause is asked for again after it.
            match self.lane_turn(lane_key.unwrap_or_default(), request.options, request.cancel).await {
                Ok(None) => break (total, cut_out, token),
                Ok(Some(now)) => limit = now,
                Err(failure) => {
                    self.discard(&project, &node).await;
                    return Err(failure);
                }
            }
        };
        let submit = uuid::Uuid::new_v4().to_string();
        let duration_seconds = (request.kind != "image").then(|| request.options["duration"].as_f64()).flatten();
        let managed = job_id(request.options).is_some();
        let persist_key = lane_key.unwrap_or(&submit);
        let background_made = request.kind == "image" && request.options["background"] == "transparent" && !cut_out;
        // Releases that do not know `backgroundMade` read a stopped first cutout as none owed, and submit none on recovery.
        let stopped_cutout = CutoutSubmission {
            index: 0,
            submit_id: String::new(),
            project_id: String::new(),
            node_id: String::new(),
            output_node_id: None,
            credits: None,
            failed: true,
            said: None,
            said_at: None,
        };
        let mut submission = DreaminaSubmission {
            kind: "node".to_owned(),
            submit_id: submit.clone(),
            project_id: project.clone(),
            node_id: node.clone(),
            output_node_id: None,
            credits: Some(total),
            duration_seconds,
            canvas_url: self.saved().await.canvas_url,
            cutouts: if background_made { vec![stopped_cutout] } else { Vec::new() },
            handover: None,
            background_made,
            said: None,
            said_at: None,
            items: Vec::new(),
        };
        if let Err(failure) = self.record_submission(persist_key, &submission).await {
            self.discard(&project, &node).await;
            return Err(failure);
        }
        if !try_mark_submitted(persist_key, request.cancel) {
            self.forget_submission(persist_key).await;
            self.discard(&project, &node).await;
            return Err(canceled());
        }
        let run = self
            .cli
            .run(
                [vec![arg("node"), arg("run")], at.to_vec(), vec![format!("--submit-id={submit}"), format!("--credit-token={token}")]].concat(),
                DEFAULT_PROCESS_TIMEOUT,
                None,
            )
            .await;
        let item = &run.data()["items"][0];
        if let Some(refused) = refusal(persist_key, &run, item, "the generation", limit) {
            self.forget_submission(persist_key).await;
            clear_submitted(persist_key);
            self.discard(&project, &node).await;
            return Err(refused);
        }
        let answer = unclear_answer(persist_key, &run);
        (submission.said, submission.said_at) = (answer.said, answer.said_at);
        if submission.said.is_some() {
            let _ = self.record_submission(persist_key, &submission).await;
        }
        Ok(Accepted::Node(NodeRun { submission, persist_key: persist_key.to_owned(), managed, cut_out, limit, total, taken: answer.taken }))
    }

    /// Follows a generation's node run to its end, downloads what it made and cuts out the pictures it owes a cutout.
    async fn follow_node(self: &Arc<Self>, run: NodeRun, request: &DreaminaRequest<'_>, work: &Path) -> Result<GeneratedMedia, MediaFailure> {
        let NodeRun { mut submission, persist_key, managed, cut_out, limit, total, taken } = run;
        let persist_key = persist_key.as_str();
        let (project, node) = (submission.project_id.clone(), submission.node_id.clone());
        let duration_seconds = submission.duration_seconds;
        let followed = Followed { taken, picture: request.kind == "image", ..Followed::of(persist_key, &submission) };
        let operation = match self.observe(followed, request.cancel, request.progress).await {
            Ok(operation) => operation,
            Err(failure) if is_refused(&failure) => {
                self.drop_refused(persist_key, &submission).await;
                return Err(failure);
            }
            Err(failure) => {
                if !managed {
                    self.forget_submission(persist_key).await;
                }
                return Err(if request.cancel.is_cancelled() { already_submitted_at(&submission) } else { post_submit_failure(&submission, failure) });
            }
        };
        let resources = match succeeded(&operation) {
            Ok(resources) => resources,
            Err(failure) => {
                self.discard(&project, &node).await;
                self.forget_submission(persist_key).await;
                return Err(failure);
            }
        };
        let mut outputs = match self.download_all(&project, &resources, duration_seconds, work, request.cancel, &mut None).await {
            Ok(outputs) => outputs,
            Err(failure) => {
                if !managed {
                    self.forget_submission(persist_key).await;
                }
                return Err(post_submit_failure(&submission, failure));
            }
        };
        self.record_charges(&project, &node, &resources, &mut outputs).await;
        let mut credits = Some(total);
        let mut warning = None;
        if cut_out {
            // Until every picture is cut out, the generation's node is what keeps them; only a cancel or post-submit error stops that.
            let pictures = outputs.into_iter().zip(resources.iter().cloned()).collect();
            let (cut, cut_credits, said) = match self.cut_out(pictures, request, (limit, credits), work, persist_key, &mut submission).await {
                Ok(result) => result,
                Err(failure) => {
                    if !managed {
                        self.forget_submission(persist_key).await;
                    }
                    return Err(uncut(&submission, &failure));
                }
            };
            outputs = cut;
            credits = cut_credits;
            warning = said;
        }
        // A draft keeps its node, the one thing a promotion works on. The CLI promotes a node, not one of
        // its results, so only a draft that made one video can be promoted.
        let promotions = if request.kind == "video" && outputs.len() == 1 { self.draft_promotions(request.model).await } else { None };
        let mut keep_draft_node = false;
        if let (Some(resolutions), Some(output)) = (promotions, outputs.first_mut()) {
            output.meta.insert("dreaminaDraft".into(), json!({ "projectId": project, "nodeId": node, "resolutions": resolutions }));
            keep_draft_node = true;
        }
        self.release_run(&submission, keep_draft_node, managed, persist_key).await;
        Ok(GeneratedMedia { outputs, revised_prompt: None, usage: None, credits, warning })
    }

    /// Each picture, with the resource it was downloaded from, cut out from its background under what remains of the
    /// per-run credit limit, what the generation and its cutouts cost together (`base` the generation's own), and the
    /// job's warning. A picture whose cutout did not happen comes with its background and a warning of its own saying
    /// why; the job's warning names every such picture. That handover is final for the job: it is journaled with the
    /// job's warning before any picture is saved, so a restart hands over the same pictures and takes up no cutout. A
    /// cutout Dreamina says ended comes off the canvas; one that may still finish stays there, which the job's warning
    /// says, and only its record goes. Each cutout's submission identity is persisted in `submission.cutouts` BEFORE
    /// invoking the CLI so a restart resumes it instead of charging a second cutout.
    async fn cut_out(
        self: &Arc<Self>,
        pictures: Vec<(MediaOutput, String)>,
        request: &DreaminaRequest<'_>,
        (limit, base): (i64, Option<i64>),
        work: &Path,
        persist_key: &str,
        submission: &mut DreaminaSubmission,
    ) -> Result<(Vec<MediaOutput>, Option<i64>, Option<String>), MediaFailure> {
        let edit = EDITS.iter().find(|edit| edit.model == EDIT_CUTOUT).expect("the cutout is a rework");
        let total = pictures.len();
        let mut cut = Vec::with_capacity(total);
        // Where each result was made: the journaled handover downloads it from there again.
        let mut made = Vec::with_capacity(total);
        let mut kept = Vec::new();
        // Cutouts Dreamina may still finish: they stay on the canvas, without a record.
        let mut left = Vec::new();
        let mut spent = 0;
        let mut remaining = limit.saturating_sub(base.unwrap_or(0));
        // The first picture whose background removal did not happen: the pictures after it keep their background too.
        let mut stopped: Option<usize> = None;
        'pictures: for (index, (mut picture, resource)) in pictures.into_iter().enumerate() {
            let cutout_work = work.join(format!("cutout-{index}"));
            let why = 'uncut: {
                let mut taken = false;
                let position = match submission.cutouts.iter().position(|c| c.index == index) {
                    Some(position) if submission.cutouts[position].failed => {
                        break 'uncut "Dreamina's removal of it failed on an earlier try".to_owned();
                    }
                    Some(position) => position,
                    None => {
                        // The picture may have taken long, or been collected after a restart.
                        if stopped.is_none() && !request.cancel.is_cancelled() {
                            match self.spending_limit(request.options).await {
                                Ok(now) => remaining = now.saturating_sub(base.unwrap_or(0)).saturating_sub(spent),
                                Err(failure) => break 'uncut failure.message,
                            }
                        }
                        if remaining <= 0 {
                            break 'uncut CUTOUT_LIMIT_USED.to_owned();
                        }
                        if let Some(first) = stopped {
                            break 'uncut format!("its removal stopped after picture {first}");
                        }
                        if request.cancel.is_cancelled() {
                            break 'uncut CUTOUT_CANCELED_BEFORE.to_owned();
                        }
                        let cutout_node = node_id();
                        let at = cutout_node.as_str();
                        let title = source_title(request.prompt);
                        let title = title.as_str();
                        let source = Source::Made(&picture);
                        let source_ref = &source;
                        let cutout_work_ref = cutout_work.as_path();
                        let cutout_project = match self
                            .on_canvas(|project| async move { self.import(&project, at, source_ref, title, request.cancel, cutout_work_ref).await })
                            .await
                        {
                            Ok(project) => project,
                            Err(_) if request.cancel.is_cancelled() => break 'uncut CUTOUT_CANCELED_BEFORE.to_owned(),
                            Err(failure) => break 'uncut failure.message,
                        };
                        match self.lane_turn(persist_key, request.options, request.cancel).await {
                            Ok(None) => {}
                            Ok(Some(now)) => remaining = now.saturating_sub(base.unwrap_or(0)).saturating_sub(spent),
                            Err(failure) => {
                                self.discard(&cutout_project, &cutout_node).await;
                                break 'uncut if request.cancel.is_cancelled() { CUTOUT_CANCELED_BEFORE.to_owned() } else { failure.message };
                            }
                        }
                        if remaining <= 0 {
                            self.discard(&cutout_project, &cutout_node).await;
                            break 'uncut CUTOUT_LIMIT_USED.to_owned();
                        }
                        if request.cancel.is_cancelled() {
                            self.discard(&cutout_project, &cutout_node).await;
                            break 'uncut CUTOUT_CANCELED_BEFORE.to_owned();
                        }
                        let cutout_submit = uuid::Uuid::new_v4().to_string();
                        submission.cutouts.push(CutoutSubmission {
                            index,
                            submit_id: cutout_submit.clone(),
                            project_id: cutout_project.clone(),
                            node_id: cutout_node.clone(),
                            output_node_id: None,
                            credits: None,
                            failed: false,
                            said: None,
                            said_at: None,
                        });
                        if let Err(failure) = self.record_submission(persist_key, submission).await {
                            submission.cutouts.pop();
                            self.discard(&cutout_project, &cutout_node).await;
                            return Err(failure);
                        }
                        if request.cancel.is_cancelled() {
                            submission.cutouts.pop();
                            let _ = self.record_submission(persist_key, submission).await;
                            self.discard(&cutout_project, &cutout_node).await;
                            break 'uncut CUTOUT_CANCELED_BEFORE.to_owned();
                        }
                        let args = [
                            edit.args(),
                            vec![
                                format!("--project-id={cutout_project}"),
                                format!("--node-id={cutout_node}"),
                                format!("--submit-id={cutout_submit}"),
                                format!("--credit-ceiling={remaining}"),
                            ],
                        ]
                        .concat();
                        let run = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, None).await;
                        let item = &run.data()["items"][0];
                        if let Some(refused) = refusal(persist_key, &run, item, "the rework", remaining) {
                            submission.cutouts.pop();
                            let _ = self.record_submission(persist_key, submission).await;
                            self.discard(&cutout_project, &cutout_node).await;
                            break 'uncut refused.message;
                        }
                        let answer = unclear_answer(persist_key, &run);
                        if let Some(entry) = submission.cutouts.last_mut() {
                            entry.output_node_id = item["nodeId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
                            entry.credits = item["authorizedCredits"].as_i64().or_else(|| run.data()["totalMaxCredits"].as_i64());
                            (entry.said, entry.said_at) = (answer.said, answer.said_at);
                        }
                        let _ = self.record_submission(persist_key, submission).await;
                        taken = answer.taken;
                        submission.cutouts.len() - 1
                    }
                };
                let entry = submission.cutouts[position].clone();
                let followed = Followed { taken, ..Followed::cutout(persist_key, &entry) };
                let finished = match self.follow(followed, request.cancel, request.progress).await {
                    Ok(finished) => finished,
                    Err(unfollowed) => {
                        let why = match (unfollowed, entry.said.as_deref()) {
                            (Unfollowed::Refused, said) => {
                                self.drop_cutout(persist_key, submission, position).await;
                                break 'uncut format!("Dreamina refused its removal: {}", said.unwrap_or_default());
                            }
                            (Unfollowed::Canceled, _) => CUTOUT_STOPPED_HERE.to_owned(),
                            (Unfollowed::Unknown, Some(said)) => format!("{CUTOUT_UNKNOWN}, which it answered with an error: {said}"),
                            (Unfollowed::Unknown, None) => CUTOUT_UNKNOWN.to_owned(),
                            (Unfollowed::Unfinished(_), _) => CUTOUT_UNFINISHED.to_owned(),
                            // Asked about late, the picture is collected with its removal rather than handed over without it.
                            (late @ (Unfollowed::TimedOut | Unfollowed::SignedOut), _) => return Err(late.failure(None)),
                        };
                        // It may still finish: it stays on the canvas, and the handover drops its record.
                        left.push(entry);
                        break 'uncut why;
                    }
                };
                let resources = match succeeded(&finished) {
                    Ok(resources) => resources,
                    Err(failure) => {
                        self.drop_cutout(persist_key, submission, position).await;
                        let state = finished["state"].as_str().unwrap_or("").to_ascii_lowercase();
                        break 'uncut if matches!(state.as_str(), "canceled" | "cancelled") { CUTOUT_CANCELED_THERE.to_owned() } else { failure.message };
                    }
                };
                let mut downloaded = match self.download_all(&entry.project_id, &resources, None, &cutout_work, request.cancel, &mut None).await {
                    Ok(outputs) => outputs,
                    Err(failure) => return Err(post_submit_failure(submission, failure)),
                };
                if let Some(output_node) = entry.output_node_id.as_deref().filter(|id| !id.is_empty()) {
                    self.record_charges(&entry.project_id, output_node, &resources, &mut downloaded).await;
                }
                let (Some(mut output), Some(resource)) = (downloaded.into_iter().next(), resources.first()) else {
                    break 'uncut CUTOUT_EMPTY.to_owned();
                };
                let charge = entry.credits.or_else(|| output.meta.get("credits").and_then(Value::as_i64)).unwrap_or(remaining).max(0);
                spent += charge;
                remaining = remaining.saturating_sub(charge);
                match (picture.meta.get("credits").and_then(Value::as_i64), output.meta.get("credits").and_then(Value::as_i64)) {
                    (Some(own), Some(cutout)) => output.meta.insert("credits".into(), json!(own + cutout)),
                    _ => output.meta.shift_remove("credits"),
                };
                cut.push(output);
                made.push((entry.project_id.clone(), resource.clone()));
                continue 'pictures;
            };
            picture.meta.insert("warning".into(), json!(bound_message(kept_background(&[(index + 1, why.clone())], total))));
            cut.push(picture);
            made.push((submission.project_id.clone(), resource));
            kept.push((index + 1, why));
            stopped.get_or_insert(index + 1);
        }
        let credits = base.map(|base| base + spent);
        if kept.is_empty() {
            return Ok((cut, credits, None));
        }
        let notice = if left.is_empty() { String::new() } else { left_on_canvas(submission, &left) };
        let warning = ending_with(kept_background(&kept, total), &notice);
        submission.cutouts.retain(|cutout| !left.iter().any(|open| open.submit_id == cutout.submit_id));
        let pictures = cut.iter().zip(made).map(|(output, (project_id, resource))| HandedPicture { project_id, resource, meta: output.meta.clone() }).collect();
        submission.handover = Some(Handover { pictures, credits, warning: warning.clone() });
        self.record_submission(persist_key, submission).await?;
        Ok((cut, credits, Some(warning)))
    }

    /// A cutout Dreamina says ended without a picture: its nodes come off the canvas and its record says it failed, so no
    /// recovery asks again.
    async fn drop_cutout(&self, persist_key: &str, submission: &mut DreaminaSubmission, position: usize) {
        let Some(entry) = submission.cutouts.get_mut(position) else { return };
        entry.failed = true;
        let (project, node, output) = (entry.project_id.clone(), std::mem::take(&mut entry.node_id), entry.output_node_id.take());
        for node in [Some(node), output].into_iter().flatten().filter(|id| !id.is_empty()) {
            self.discard(&project, &node).await;
        }
        let _ = self.record_submission(persist_key, submission).await;
    }

    /// Marks each downloaded result with the credits Dreamina recorded for it on `node`; one with no record
    /// keeps its share of the generation's price.
    async fn record_charges(&self, project: &str, node: &str, resources: &[String], outputs: &mut [MediaOutput]) {
        let args = vec![arg("node"), arg("show"), format!("--project-id={project}"), format!("--node-id={node}")];
        let reply = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, None).await;
        let recorded: HashMap<&str, i64> = reply.data()["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|entry| entry["node"]["resources"].as_array().into_iter().flatten())
            .filter_map(|resource| Some((resource["resourceId"].as_str()?, resource["creditsAmount"].as_i64()?)))
            .collect();
        for (output, resource) in outputs.iter_mut().zip(resources) {
            if let Some(credits) = recorded.get(resource.as_str()) {
                output.meta.insert("credits".into(), json!(credits));
            }
        }
    }

    /// Every result in its own folder of `work`; see [`Self::download`].
    async fn download_all(
        &self,
        project: &str,
        resources: &[String],
        duration_seconds: Option<f64>,
        work: &Path,
        cancel: &CancellationToken,
        retry_until: &mut Option<mixdog_rt::time::Instant>,
    ) -> Result<Vec<MediaOutput>, MediaFailure> {
        let mut outputs = Vec::with_capacity(resources.len());
        for (index, resource) in resources.iter().enumerate() {
            let (bytes, mime) = self.download(project, resource, &work.join(index.to_string()), cancel, retry_until).await?;
            outputs.push(MediaOutput::new(bytes, mime, duration_seconds));
        }
        Ok(outputs)
    }

    /// Uploads the references and saves the node; `CanvasGone` when the canvas no longer exists.
    #[allow(clippy::too_many_arguments)]
    async fn place(
        self: &Arc<Self>,
        project: &str,
        node: &str,
        request: &DreaminaRequest<'_>,
        mode: &Value,
        flags: &[String],
        work: &Path,
        place_options: &PlaceOptions,
    ) -> Result<Placed, MediaFailure> {
        let files = request
            .references
            .iter()
            .map(|image| ("image", image.mime(), image.bytes()))
            .chain(request.clips.iter().map(|clip| (clip.kind, clip.mime.as_str(), &clip.bytes[..])));
        let mut refs = Vec::new();
        for (index, (media, mime, bytes)) in files.enumerate() {
            let path = work.join(format!("reference-{}.{}", index + 1, extension(mime)));
            let Some(resource) = self.reference(project, (media, bytes), path, request.cancel).await? else {
                return Ok(Placed::CanvasGone);
            };
            refs.push(format!("--ref=res:{resource}"));
        }
        let prompt = request.prompt.trim();
        let mut args = vec![
            arg("node"),
            arg("create"),
            arg(request.kind),
            format!("--project-id={project}"),
            format!("--node-id={node}"),
            format!("--mode={}", mode["name"].as_str().unwrap_or_default()),
            format!("--model={}", request.model),
            format!("--prompt={prompt}"),
            format!("--title={}", mixdog_js::slice_utf16(prompt, 60)),
        ];
        // Speech runs in one of its model's scenarios, in the chosen voice.
        if let Some(scenario) = mode["scenario"].as_str().filter(|scenario| !scenario.is_empty()) {
            args.push(format!("--scenario={scenario}"));
        }
        if let Some(voice) = request.options.get("voice").and_then(Value::as_str).filter(|voice| request.kind == "audio" && !voice.is_empty()) {
            args.push(format!("--voice-id={voice}"));
        }
        args.extend(flags.iter().cloned());
        args.extend(refs);
        if request.cancel.is_cancelled() {
            return Err(canceled());
        }
        let reply = self.cli.run(args, place_options.timeout, Some(request.cancel.clone())).await;
        if request.cancel.is_cancelled() {
            if place_options.background_discard {
                self.discard_in_background(project.to_owned(), node.to_owned());
            } else {
                self.discard(project, node).await;
            }
            return Err(canceled());
        }
        if gone(&reply) {
            return Ok(Placed::CanvasGone);
        }
        if !reply.ok() {
            // A save whose reply was lost may still have placed the node under the id chosen for it.
            if place_options.background_discard {
                self.discard_in_background(project.to_owned(), node.to_owned());
            } else {
                self.discard(project, node).await;
            }
            // A reference uploaded before may be one the canvas no longer holds: the next save uploads them again.
            self.forget_uploads(project);
            return Err(step_failure("save the generation", &reply));
        }
        Ok(Placed::Done)
    }

    /// Waits for a paid submission to end, forwarding any progress reported by the provider; see [`Self::follow`].
    async fn observe(&self, run: Followed<'_>, cancel: &CancellationToken, progress: &(dyn Fn(f64) + Send + Sync)) -> Result<Value, MediaFailure> {
        let said = run.said;
        self.follow(run, cancel, progress).await.map_err(|why| why.failure(said))
    }

    /// Follows a paid submission to its end, one query at a time and each in its turn among all the runs followed: every
    /// [`FOLLOW_PAUSE_FIRST`] while its job holds a lane slot, a picture by [`picture_pause`], else after ever longer pauses.
    /// A run Dreamina just took is first asked about after such a pause, one it did not say so of at once. A query that goes unanswered,
    /// or a run Dreamina holds no record of, is asked about again on those longer pauses too; while Dreamina asks for a
    /// sign-in, the job says it waits for one. A submission answered with an error that left no record and an untouched
    /// node never ran, which ends the following. From its job's [`SubmissionHook::overdue_at`] a query without a result
    /// ends the following as timed out, unless its progress moved or Dreamina waits for the user to sign in; a run asked
    /// about late ends with its first query. At its job's [`SubmissionHook::follow_until`] it is asked about once more and
    /// then no longer followed. Canceling here stops waiting without claiming the paid run itself was canceled.
    async fn follow(&self, run: Followed<'_>, cancel: &CancellationToken, progress: &(dyn Fn(f64) + Send + Sync)) -> Result<Value, Unfollowed> {
        let Followed { key, submit, project, .. } = run;
        let began = mixdog_rt::time::Instant::now();
        let job = held(&SUBMITTED_HOOKS).get(key).cloned();
        let until = job.as_ref().and_then(|job| job.follow_until());
        let late = job.as_ref().is_some_and(|job| job.asked_late());
        let mut signing_in = SignInWait { job: job.clone(), said: false };
        let mut pause = match run.said_at.filter(|_| run.said.is_some()) {
            // A run submitted a moment ago may not be on record yet: an error it was answered with is judged only later.
            Some(at) => FOLLOW_PAUSE_FIRST.saturating_sub(Duration::from_millis(u64::try_from(super::store::now_ms() - at).unwrap_or(0))),
            // A query now would only repeat that it was taken.
            None if run.taken && !self.asks_at_once.load(Ordering::Relaxed) => {
                if run.picture {
                    PICTURES_FROM
                } else {
                    FOLLOW_PAUSE_FIRST
                }
            }
            None => Duration::ZERO,
        };
        let mut recorded = false;
        // The progress last reported, once a query was answered.
        let mut seen: Option<Option<f64>> = None;
        loop {
            let overdue_at = job.as_ref().and_then(|job| job.overdue_at());
            let left = overdue_at.map(|at| at.saturating_duration_since(mixdog_rt::time::Instant::now())).filter(|left| !left.is_zero());
            if !pause.is_zero() {
                tokio::select! {
                    () = cancel.cancelled() => return Err(Unfollowed::Canceled),
                    () = mixdog_rt::time::sleep(left.map_or(pause, |left| pause.min(left))) => {}
                }
            }
            let turn = tokio::select! {
                () = cancel.cancelled() => return Err(Unfollowed::Canceled),
                permit = self.followers.acquire() => permit.ok(),
            };
            let now = mixdog_rt::time::Instant::now();
            let last = until.is_some_and(|until| now >= until);
            let overdue = late || overdue_at.is_some_and(|at| now >= at);
            let args = vec![arg("operation"), arg("wait"), arg(submit), format!("--project-id={project}"), format!("--timeout={QUERY_ONCE}")];
            let reply = self.cli.run(args, QUERY_PROCESS_TIMEOUT, Some(cancel.clone())).await;
            drop(turn);
            if cancel.is_cancelled() {
                return Err(Unfollowed::Canceled);
            }
            let signed_out = reply.exit == EXIT_LOGIN_REQUIRED;
            signing_in.say(signed_out && !late);
            let mut moved = false;
            let reported = operation_progress(&reply);
            if let Some(reported) = reported {
                progress(reported);
                moved = seen.is_some_and(|before| before != Some(reported));
            }
            seen = Some(reported.or(seen.flatten()));
            if let Some(job) = job.as_ref().filter(|_| moved) {
                job.moved();
            }
            let unknown = absent(&reply);
            let answered = reply.data().is_object();
            if answered && unknown.is_none() && !recorded {
                recorded = true;
                if let Some(job) = &job {
                    job.taken();
                }
            }
            if unknown.is_some()
                && let Some(said) = run.said
            {
                if self.never_ran(&run, said, began, cancel).await {
                    if let Some(job) = job.as_ref().filter(|_| said.contains(RISK_REJECTED)) {
                        job.refused_before(said);
                    }
                    return Err(Unfollowed::Refused);
                }
                if cancel.is_cancelled() {
                    return Err(Unfollowed::Canceled);
                }
            }
            // Dreamina's recovery guide: a submission it holds no record of still counts as accepted, unless it says the run
            // could be submitted again, which is for the user to settle.
            if unknown == Some(true) {
                return Err(Unfollowed::Unknown);
            }
            // It answers a run that goes on without an error too.
            let goes_on = reply.data()["state"].as_str().is_some_and(|state| STATES_GOING_ON.contains(&state));
            if reply.ok() && unknown.is_none() && !goes_on {
                // A job of several runs is given its time again with each that ends within it.
                if let Some(job) = job.as_ref().filter(|_| !overdue) {
                    job.moved();
                }
                return Ok(reply.data().clone());
            }
            let unanswered = unknown.is_none() && !answered;
            if last {
                return Err(Unfollowed::Unfinished(unanswered.then(|| reply.error_text())));
            }
            if late && signed_out {
                return Err(Unfollowed::SignedOut);
            }
            if overdue && !signed_out && (late || !moved) {
                if let Some(job) = &job {
                    job.timed_out();
                }
                return Err(Unfollowed::TimedOut);
            }
            let released = job.as_ref().is_some_and(|job| job.released());
            pause = if released || unanswered || unknown.is_some() {
                next_pause(pause)
            } else if run.picture {
                picture_pause(began.elapsed()).unwrap_or_else(|| next_pause(pause))
            } else {
                FOLLOW_PAUSE_FIRST
            };
        }
    }

    /// Whether the submission Dreamina answered with the error `said` and holds no record of made nothing. No record alone
    /// may be an expired one, so a generation's own node must still be empty. The other runs work on a node that is never
    /// empty: theirs is taken as refused only for the error known to run nothing.
    async fn never_ran(&self, run: &Followed<'_>, said: &str, began: mixdog_rt::time::Instant, cancel: &CancellationToken) -> bool {
        match run.node {
            Some(node) => self.is_empty_node(run.project, node, began, cancel).await,
            None => said.contains(RISK_REJECTED),
        }
    }

    /// Whether `node` is listed as empty on its canvas. One listing taken after `began` answers for every run asked about
    /// within [`FOLLOW_PAUSE_FIRST`] of it; one that cannot be read, or misses the node, answers no.
    async fn is_empty_node(&self, project: &str, node: &str, began: mixdog_rt::time::Instant, cancel: &CancellationToken) -> bool {
        let Ok(_listing) = self.listing.acquire().await else { return false };
        if let Some((read_at, nodes)) = held(&self.empty_nodes).get(project)
            && *read_at >= began
            && read_at.elapsed() < FOLLOW_PAUSE_FIRST
        {
            return nodes.contains(node);
        }
        let read_at = mixdog_rt::time::Instant::now();
        let mut nodes: HashSet<String> = HashSet::new();
        let mut offset = 0;
        while offset <= NODE_OFFSET_MOST {
            let args = vec![
                arg("node"),
                arg("ls"),
                format!("--project-id={project}"),
                arg("--status=empty"),
                format!("--limit={NODE_PAGE}"),
                format!("--offset={offset}"),
            ];
            let reply = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, Some(cancel.clone())).await;
            let Some(items) = reply.data()["items"].as_array().filter(|_| reply.ok()) else { return false };
            nodes.extend(items.iter().filter(|item| item["status"] == "empty").filter_map(|item| item["nodeId"].as_str()).map(str::to_owned));
            if items.is_empty() || reply.data()["hasMore"] != true {
                break;
            }
            offset += items.len();
        }
        let empty = nodes.contains(node);
        held(&self.empty_nodes).insert(project.to_owned(), (read_at, nodes));
        empty
    }

    /// Lets go of a run Dreamina refused: its record goes, and its nodes, which hold nothing, come off the canvas.
    async fn drop_refused(&self, persist_key: &str, sub: &DreaminaSubmission) {
        self.forget_submission(persist_key).await;
        clear_submitted(persist_key);
        for (project, node) in cleanup_nodes_for(sub, false) {
            self.discard(&project, &node).await;
        }
    }

    /// Waits while the job's lane sends nothing after a refusal, until this submission may go. Answers, when it waited, what
    /// it may spend now ([`Self::spending_limit`]).
    async fn lane_turn(&self, key: &str, options: &Value, cancel: &CancellationToken) -> Result<Option<i64>, MediaFailure> {
        let Some(job) = held(&SUBMITTED_HOOKS).get(key).cloned() else { return Ok(None) };
        let mut waited = false;
        while let Some(mut wait) = job.lane_wait() {
            waited = true;
            let over = async {
                match wait.until {
                    Some(until) => mixdog_rt::time::sleep_until(until).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = cancel.cancelled() => return Err(canceled()),
                _ = wait.changed.changed() => {}
                () = over => {}
            }
        }
        if waited { self.spending_limit(options).await.map(Some) } else { Ok(None) }
    }

    /// Fetches a finished result, again after ever longer pauses while that fails in passing, until `retry_until`:
    /// [`DOWNLOAD_RETRY`] after the first such failure since a fetch last went through. Each try has a folder of its own,
    /// so what a failed one left is never read, even where it could not be removed. Canceling ends the pauses and a
    /// repeated fetch, not the first one.
    async fn download(
        &self,
        project: &str,
        resource: &str,
        work: &Path,
        cancel: &CancellationToken,
        retry_until: &mut Option<mixdog_rt::time::Instant>,
    ) -> Result<(Vec<u8>, String), MediaFailure> {
        let mut pause = Duration::ZERO;
        let mut folder = work.join("result");
        let mut tries = 1;
        loop {
            let created = folder.clone();
            on_disk(self.io, move |lane| mixdog_fsio::create_dir_all(lane, &created))
                .await
                .map_err(|error| MediaFailure::new(format!("The Dreamina result could not be received: {error}"), "MEDIA_UPSTREAM_FAILED"))?;
            let args = vec![arg("resource"), arg("download"), arg(resource), format!("--project-id={project}"), format!("--output={}", folder.display())];
            let reply = self.cli.run(args, TRANSFER_TIMEOUT, (tries > 1).then(|| cancel.clone())).await;
            let reported = PathBuf::from(reply.data()["path"].as_str().unwrap_or_default());
            if reply.ok() && !reported.as_os_str().is_empty() {
                *retry_until = None;
                let mime = result_mime(reply.data()["contentType"].as_str().unwrap_or_default(), &reported);
                let bytes = read_result_bounded(self.io, folder, reported, MAX_GENERATED_MEDIA_BYTES).await?;
                return Ok((bytes, mime));
            }
            if tries > 1 && cancel.is_cancelled() {
                return Err(already_submitted());
            }
            let mut failure = step_failure("download the result", &reply);
            if !fetch_failed_in_passing(&reply) {
                // A CLI that gave no answer says nothing about the result.
                failure.definite = reply.exit != EXIT_LOGIN_REQUIRED && reply.body.get("error").is_some();
                return Err(failure);
            }
            let now = mixdog_rt::time::Instant::now();
            let until = *retry_until.get_or_insert(now + DOWNLOAD_RETRY);
            if now >= until {
                return Err(failure);
            }
            let _ = on_disk(self.io, move |lane| mixdog_fsio::remove_dir_all(lane, &folder)).await;
            pause = next_pause(pause).min(until - now);
            tokio::select! {
                () = cancel.cancelled() => return Err(already_submitted()),
                () = mixdog_rt::time::sleep(pause) => {}
            }
            tries += 1;
            folder = work.join(format!("result-{tries}"));
        }
    }

    fn discard_in_background(self: &Arc<Self>, project: String, node: String) {
        let this = self.clone();
        tokio::spawn(async move { this.discard(&project, &node).await });
    }

    /// Takes a node off the canvas. A refused deletion leaves it there; it holds nothing Mixdog needs.
    async fn discard(&self, project: &str, node: &str) {
        let at = [format!("--project-id={project}"), format!("--node-id={node}"), format!("--update-id={}", uuid::Uuid::new_v4())];
        let confirm = self.cli.run([vec![arg("node"), arg("delete"), arg("confirm")], at.to_vec()].concat(), DEFAULT_PROCESS_TIMEOUT, None).await;
        let Some(token) = confirm.data()["deleteConfirmationToken"].as_str().filter(|token| confirm.ok() && !token.is_empty()) else { return };
        let _ = self
            .cli
            .run([vec![arg("node"), arg("delete")], at.to_vec(), vec![format!("--delete-token={token}")]].concat(), DEFAULT_PROCESS_TIMEOUT, None)
            .await;
    }
}

/// Reads a CLI-reported download path only if it resolves inside `folder` and stays within `max_bytes`,
/// streaming in bounded chunks so an oversized file is caught before the canvas node is deleted.
pub(super) async fn read_result_bounded(io: DurabilityIo, folder: PathBuf, reported: PathBuf, max_bytes: usize) -> Result<Vec<u8>, MediaFailure> {
    enum ReadOutcome {
        Ok(Vec<u8>),
        OutsideDir,
        TooLarge,
    }
    let outcome = on_disk(io, move |lane| {
        let canonical_dir = mixdog_fsio::canonicalize(lane, &folder)?;
        let candidate = if reported.is_absolute() { reported } else { folder.join(&reported) };
        let canonical_path = mixdog_fsio::canonicalize(lane, &candidate)?;
        if !canonical_path.starts_with(&canonical_dir) || canonical_path == canonical_dir {
            return Ok(ReadOutcome::OutsideDir);
        }
        let file = mixdog_fsio::File::open(lane, &canonical_path)?;
        let meta = file.metadata(lane)?;
        if !meta.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "result path is not a regular file"));
        }
        if meta.len() > max_bytes as u64 {
            return Ok(ReadOutcome::TooLarge);
        }
        let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
        let mut limited = file.take(max_bytes as u64 + 1);
        limited.read_to_end(&mut bytes)?;
        if bytes.len() > max_bytes {
            return Ok(ReadOutcome::TooLarge);
        }
        Ok(ReadOutcome::Ok(bytes))
    })
    .await
    .map_err(|error| MediaFailure::new(format!("The Dreamina result could not be read: {error}"), "MEDIA_UPSTREAM_FAILED"))?;
    match outcome {
        ReadOutcome::Ok(bytes) => Ok(bytes),
        ReadOutcome::OutsideDir => {
            Err(MediaFailure::new("Dreamina reported a result path outside the run's result directory.", "MEDIA_UPSTREAM_FAILED").definite())
        }
        ReadOutcome::TooLarge => {
            Err(MediaFailure::new("Dreamina result exceeds the media size limit, so it is kept on the Dreamina canvas.", "MEDIA_RESULT_TOO_LARGE").definite())
        }
    }
}
