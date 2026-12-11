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

use async_trait::async_trait;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use mixdog_js::locale_compare_en_numeric;
use mixdog_rt::{DurabilityIo, InLane, LaneToken};
use mixdog_statefile::{Opts, read_content, write_json};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use super::catalog::{CatalogFailure, Model, Projected};
use super::jobs::{GeneratedMedia, MAX_GENERATED_MEDIA_BYTES, MediaClip, MediaFailure, MediaOutput};
use super::references::ImageReference;
use crate::lane::on_lane;
use crate::tidy::process::{DEFAULT_PROCESS_TIMEOUT, Processes, RunOptions};

pub const DREAMINA_LANE: &str = "dreamina";
/// Failure code when cancellation arrived after Dreamina already accepted a paid submission.
pub(super) const MEDIA_ALREADY_SUBMITTED: &str = "MEDIA_ALREADY_SUBMITTED";
/// Failure code returned by `Dreamina::price` when quoting would require uploading uncached attached files.
pub(super) const MEDIA_PRICE_DEFERRED: &str = "MEDIA_PRICE_DEFERRED";
/// Failure code returned by `Dreamina::price` when preview pricing exceeds its deadline.
pub(super) const MEDIA_PRICE_TIMEOUT: &str = "MEDIA_PRICE_TIMEOUT";
/// Internal option carrying the `MediaJobs` id so a submitted run can be persisted for restart recovery.
pub(super) const JOB_ID_OPTION: &str = "__mixdogJobId";
/// Internal option carrying a persisted [`DreaminaSubmission`] to resume after an app restart.
pub(super) const RESUME_OPTION: &str = "__mixdogDreaminaResume";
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

/// The CLI's exits for a missing sign-in, for an operation whose outcome is not known yet, and for
/// the refusals that ran nothing (an invalid request, a missing approval, a policy block).
pub(super) const EXIT_LOGIN_REQUIRED: i32 = 11;
const EXIT_INCOMPLETE: i32 = 20;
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
/// Device sign-in wait (`auth wait --timeout`) and its process budget: one non-looping wait while the user completes OAuth.
const SIGN_IN_WAIT_WINDOW: &str = "10m";
const SIGN_IN_WAIT_PROCESS_TIMEOUT: Duration = Duration::from_secs(11 * 60);
/// One `operation wait` window (the CLI's `--timeout`) and the process budget around it; a generation
/// still running when the window closes is waited for again so provider progress updates surface.
const OBSERVE_WAIT_WINDOW: &str = "15s";
const OBSERVE_WAIT_PROCESS_TIMEOUT: Duration = Duration::from_secs(90);

const NOT_INSTALLED: &str = "The Dreamina CLI (dreamina-canvas) is not installed.";
const NOT_CONNECTED: &str = "Dreamina is not connected. Connect it in Extensions → Connectors.";
const SIGN_IN_AGAIN: &str = "Dreamina needs you to sign in again. Reconnect it in Extensions → Connectors.";

/// Prompt-only modes first, then frames, then any references.
const IMAGE_MODES: [&str; 2] = ["t2i", "i2i"];
const VIDEO_MODES: [&str; 3] = ["t2v", "first_last_frame", "m2v"];
const AUDIO_MODES: [&str; 2] = ["tts", "music"];
/// Studio option → the CLI flag that carries it.
const OPTION_FLAGS: [(&str, &str); 6] = [
    ("aspectRatio", "--ratio"),
    ("resolution", "--resolution"),
    ("quality", "--quality"),
    ("background", "--background"),
    ("duration", "--duration"),
    ("count", "--count"),
];
/// The modes a video's references can run in, as a choice Studio offers.
const REFERENCE_MODES: [&str; 2] = ["first_last_frame", "m2v"];
/// The value that leaves a setting the model does not require to Dreamina.
const AUTO: &str = "auto";
/// The alphabet of the CLI's own node ids.
const NODE_ID_CHARS: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
/// The wording a price is measured with: Dreamina prices images and videos by model, mode and options, not by words.
const PRICE_PROMPT: &str = "price check";
/// Speech models the service lists but refuses to save a node for ("no supported execution route").
const UNROUTABLE_MODELS: [&str; 4] = ["elevenlabs_v3", "elevenlabs_v4", "minimax_speech_2.8_hd", "minimax_speech_2.8_turbo"];
/// The voices one `voice list` page holds at most.
const VOICE_PAGE: usize = 100;

/// Reworks of a finished image or video, run as models of the Dreamina lane with it as their one source:
/// a smart upscale, a cutout from the background, smoother motion, a depth video, or the final render of
/// a draft.
pub const EDIT_UPSCALE: &str = "edit:upscale";
pub const EDIT_CUTOUT: &str = "edit:cutout";
pub const EDIT_INTERPOLATE: &str = "edit:interpolate";
pub const EDIT_DEPTH: &str = "edit:depth";
pub const EDIT_PROMOTE: &str = "edit:promote";

/// One rework: the model naming it, the kind it reworks and makes, the CLI step, and the Studio options it
/// takes with the CLI flag each sets, the first being the one it cannot run without. What each option accepts
/// is the installed CLI's to say ([`Contract`]).
struct Edit {
    model: &'static str,
    kind: &'static str,
    step: &'static str,
    settings: &'static [(&'static str, &'static str)],
}

const EDITS: [Edit; 5] = [
    Edit {
        model: EDIT_UPSCALE,
        kind: "image",
        step: "upscale",
        settings: &[("resolution", "--resolution"), ("mode", "--mode"), ("detail", "--detail"), ("upscaleModel", "--model")],
    },
    Edit { model: EDIT_CUTOUT, kind: "image", step: "cutout", settings: &[] },
    Edit { model: EDIT_UPSCALE, kind: "video", step: "upscale", settings: &[("resolution", "--resolution"), ("upscaleModel", "--model")] },
    Edit { model: EDIT_INTERPOLATE, kind: "video", step: "interpolate", settings: &[("fps", "--fps")] },
    Edit { model: EDIT_DEPTH, kind: "video", step: "depth-capture", settings: &[("resolution", "--resolution")] },
];

/// The upscale that takes no size: the service's plain upscale, as against its smart (`pro`) one.
const NORMAL_UPSCALE: &str = "normal";
const PRO_UPSCALE: &str = "pro";

pub fn is_edit(model: &str) -> bool {
    model == EDIT_PROMOTE || EDITS.iter().any(|edit| edit.model == model)
}

/// The kind a rework of `model` makes from a source of `kind`, when it reworks that kind at all.
pub fn edit_kind(model: &str, kind: &str) -> Option<&'static str> {
    if model == EDIT_PROMOTE {
        return (kind == "video").then_some("video");
    }
    EDITS.iter().find(|edit| edit.model == model && edit.kind == kind).map(|edit| edit.kind)
}

/// The reworks a Dreamina model of `kind` lists in its `controls`, as the media tool lists them: each model
/// with what its options accept on the installed CLI, and a draft's promotion for a video.
pub fn edit_offers(kind: &str, controls: &Value) -> Vec<Value> {
    let reworks = controls["reworks"].as_array().into_iter().flatten().cloned();
    let promote = (kind == "video").then(|| json!({ "model": EDIT_PROMOTE }));
    reworks.chain(promote).collect()
}

/// The image upscale a Dreamina image model's `controls` offer as a Studio edit: `{ resolutions, modes?, detail?,
/// models? }`, the sizes its smart upscale reaches, the plain upscale beside it, its detail strength and the
/// upscale models it can name instead.
pub fn upscale_edit(controls: &Value) -> Option<Value> {
    let offer = controls["reworks"].as_array()?.iter().find(|offer| offer["model"] == EDIT_UPSCALE)?;
    let mut edit = Map::new();
    edit.insert("resolutions".into(), offer.get("resolution").filter(|values| values.is_array()).cloned().unwrap_or_else(|| json!([])));
    for (option, key) in [("mode", "modes"), ("detail", "detail"), ("upscaleModel", "models")] {
        if let Some(accepted) = offer.get(option) {
            edit.insert(key.into(), accepted.clone());
        }
    }
    Some(Value::Object(edit))
}

/// What the installed CLI says it takes, read from its own `schema`: the word its model and voice lists answer
/// to (`ls` from CLI 1.5, `list` before) and, per rework in [`EDITS`] order, what each option accepts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Contract {
    models: &'static str,
    voices: &'static str,
    /// `{ model, <option>: [values] | { min, max, default? }, … }`; null for a rework the CLI lacks.
    reworks: Vec<Value>,
}

/// The command at `path` in a `schema` tree.
fn schema_command<'a>(tree: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(tree, |node, name| node["subcommands"].as_array()?.iter().find(|sub| sub["name"] == *name))
}

/// What a schema flag accepts, as its constraints open: a list (`2K|4K|8K; …`) or a range (`1..100; …`) with
/// the flag's default; `None` for one whose values the schema leaves to another query.
fn schema_values(flag: &Value) -> Option<Value> {
    let head = flag["constraints"].as_str()?.split(';').next()?.trim();
    if let Some((min, max)) = head.split_once("..") {
        let mut range = json!({ "min": min.trim().parse::<i64>().ok()?, "max": max.trim().parse::<i64>().ok()? });
        if let Some(default) = flag["default"].as_str().and_then(|value| value.trim().parse::<i64>().ok()) {
            range["default"] = json!(default);
        }
        return Some(range);
    }
    let values: Vec<&str> = head.split('|').map(str::trim).collect();
    values.iter().all(|value| !value.is_empty() && !value.contains(char::is_whitespace)).then(|| json!(values))
}

impl Contract {
    /// The contract a `schema` tree states; `models` comes from the post-edit specification of each rework
    /// whose `--model` the schema leaves open (`model <step> --kind post_edit`), by rework index.
    fn from_schema(tree: &Value, models: &HashMap<usize, Vec<String>>) -> Result<Self, String> {
        let listing = |group: &str| ["ls", "list"].into_iter().find(|verb: &&str| schema_command(tree, &[group, *verb]).is_some());
        let unknown = |group: &str| format!("The installed Dreamina CLI has no `{group} ls` or `{group} list` that Mixdog can read; update Mixdog.");
        let models_verb = listing("model").ok_or_else(|| unknown("model"))?;
        let voices_verb = listing("voice").ok_or_else(|| unknown("voice"))?;
        let reworks = EDITS
            .iter()
            .enumerate()
            .map(|(index, edit)| {
                let Some(command) = schema_command(tree, &["node", edit.step, edit.kind]) else { return Value::Null };
                let mut offer = Map::new();
                offer.insert("model".into(), json!(edit.model));
                for (option, name) in edit.settings {
                    let Some(declared) = command["flags"].as_array().into_iter().flatten().find(|flag| flag["name"] == name.trim_start_matches('-')) else {
                        continue;
                    };
                    let named = || if *name == "--model" { models.get(&index).map(|names| json!(names)) } else { None };
                    let accepted = schema_values(declared).or_else(named);
                    if let Some(accepted) = accepted {
                        offer.insert((*option).into(), accepted);
                    }
                }
                Value::Object(offer)
            })
            .collect();
        Ok(Self { models: models_verb, voices: voices_verb, reworks })
    }

    /// The reworks of `kind` the CLI runs, as a model's controls list them.
    fn offers(&self, kind: &str) -> Vec<Value> {
        EDITS.iter().zip(&self.reworks).filter(|(edit, offer)| edit.kind == kind && !offer.is_null()).map(|(_, offer)| offer.clone()).collect()
    }

    fn offer(&self, edit: &Edit) -> Option<&Value> {
        EDITS
            .iter()
            .position(|known| known.model == edit.model && known.kind == edit.kind)
            .and_then(|index| self.reworks.get(index))
            .filter(|offer| !offer.is_null())
    }
}

/// Whether `accepted` (a list or a range) holds `value`.
fn accepts_value(accepted: &Value, value: &str) -> bool {
    match accepted {
        Value::Array(values) => values.iter().any(|listed| value_text(listed) == value),
        Value::Object(range) => value.parse::<i64>().is_ok_and(|number| {
            range.get("min").and_then(Value::as_i64).is_none_or(|min| number >= min) && range.get("max").and_then(Value::as_i64).is_none_or(|max| number <= max)
        }),
        _ => false,
    }
}

/// `accepted` in words: `2K, 4K` or `1 to 100`.
fn accepted_words(accepted: &Value) -> String {
    match accepted {
        Value::Object(range) => format!("{} to {}", range.get("min").map(value_text).unwrap_or_default(), range.get("max").map(value_text).unwrap_or_default()),
        _ => accepted.as_array().into_iter().flatten().map(value_text).collect::<Vec<_>>().join(", "),
    }
}

/// The flags a rework's options become on the installed CLI, refused as it would refuse them: each value one it
/// accepts, the first option given except for a plain upscale, which takes no size, detail or upscale model, and
/// a named upscale model instead of a detail strength. A smart upscale is asked for by name when the CLI has both.
fn rework_flags(edit: &Edit, offer: &Value, options: &Value) -> Result<Vec<String>, String> {
    let chosen = |option: &str| options.get(option).map(value_text).unwrap_or_default();
    // A setting of another rework is refused here: sent on, it would be ignored and the run charged all the same.
    let elsewhere = EDITS.iter().flat_map(|other| other.settings.iter().map(|(option, _)| *option));
    for option in elsewhere {
        if !chosen(option).is_empty() && !edit.settings.iter().any(|(own, _)| *own == option) {
            return Err(format!("A {} {} takes no {option}.", edit.kind, edit.step));
        }
    }
    let plain = chosen("mode") == NORMAL_UPSCALE;
    if !chosen("detail").is_empty() && !chosen("upscaleModel").is_empty() {
        return Err("An upscale takes a detail strength or an upscale model, not both.".to_owned());
    }
    let mut flags = Vec::new();
    for (index, (option, name)) in edit.settings.iter().enumerate() {
        let value = chosen(option);
        let accepted = offer.get(*option);
        if value.is_empty() {
            if *option == "mode" && accepted.is_some_and(|modes| accepts_value(modes, PRO_UPSCALE)) {
                flags.push(format!("{name}={PRO_UPSCALE}"));
            } else if index == 0 && !plain {
                let words = accepted.map(accepted_words).unwrap_or_default();
                return Err(format!("This rework takes {option} {words}."));
            }
            continue;
        }
        let Some(accepted) = accepted else {
            return Err(format!("The installed Dreamina CLI takes no {option} for this rework."));
        };
        if plain && *option != "mode" {
            return Err(format!("A {NORMAL_UPSCALE} upscale takes no {option}; it keeps its own size."));
        }
        if !accepts_value(accepted, &value) {
            return Err(format!("This rework takes {option} {}.", accepted_words(accepted)));
        }
        flags.push(format!("{name}={value}"));
    }
    Ok(flags)
}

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

/// One CLI call: the JSON envelope it printed (`{ ok, data | error, … }`) and how it ended.
#[derive(Debug, Clone, Default)]
pub struct CliReply {
    pub exit: i32,
    pub timed_out: bool,
    pub body: Value,
    /// What the CLI printed when it gave no envelope (a failed start included).
    pub output: String,
}

const REDACTED: &str = "[REDACTED]";

static DREAMINA_JSON_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)"((?:credit_?confirmation_?|delete_?confirmation_?|session_?|auth_?|device_?|user_?|csrf_?)?(?:token|code|secret|cookie|session(?:_?id)?|authorization|verification_?uri(?:_?complete)?))"\s*:\s*"(?:[^"\\]|\\.)*""#)
        .expect("constant pattern")
});
static DREAMINA_CLI_FLAG_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(--?(?:credit-token|delete-token|device-code|user-code|session-id|session|token|cookie|auth|secret|api-key)(?:=|\s+))[^\s"'&;]+"#)
        .expect("constant pattern")
});
static DREAMINA_LABEL_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b((?:device|user|verification|confirmation|session|auth)[ _-]?(?:code|token|id)\s*[:=]\s*)[^\s"',;}\]]+"#).expect("constant pattern")
});
static DREAMINA_QUERY_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([?&](?:code|user_?code|device_?code|token|access_?token|refresh_?token|id_?token|session|session_?id|sid|ticket|auth|sig|signature|key|secret|state|credential)=)[^&\s"'<>#]+"#)
        .expect("constant pattern")
});
static DREAMINA_HEADER_SECRET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?im)^((?:authorization|cookie|set-cookie|x-api-key|x-auth-token)\s*:\s*).+$"#).expect("constant pattern"));
static DREAMINA_URL_USERINFO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(https?://)[^\s/@]+:[^\s/@]+@"#).expect("constant pattern"));
static DREAMINA_SESSION_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)(https?://[^/\s"'<>]+)/(?:auth|login|oauth|device|session|callback)(?:/|\?|#)[^\s"'<>]*"#).expect("constant pattern"));

/// Scrubs OAuth tokens, confirmation/device codes, cookies, auth headers, and session URLs before
/// CLI output or diagnostics reach the renderer or log.
pub(super) fn redact_cli_text(text: &str) -> String {
    let scrubbed = mixdog_ai::oauth::scrub::scrub_oauth_secrets(text, &[]);
    let scrubbed = DREAMINA_JSON_SECRET.replace_all(&scrubbed, |caps: &regex::Captures<'_>| format!("\"{}\":\"{REDACTED}\"", &caps[1]));
    let scrubbed = DREAMINA_CLI_FLAG_SECRET.replace_all(&scrubbed, format!("${{1}}{REDACTED}").as_str());
    let scrubbed = DREAMINA_LABEL_SECRET.replace_all(&scrubbed, format!("${{1}}{REDACTED}").as_str());
    let scrubbed = DREAMINA_QUERY_SECRET.replace_all(&scrubbed, format!("${{1}}{REDACTED}").as_str());
    let scrubbed = DREAMINA_HEADER_SECRET.replace_all(&scrubbed, format!("${{1}}{REDACTED}").as_str());
    let scrubbed = DREAMINA_URL_USERINFO.replace_all(&scrubbed, format!("${{1}}{REDACTED}@").as_str());
    DREAMINA_SESSION_URL.replace_all(&scrubbed, format!("${{1}}/{REDACTED}").as_str()).into_owned()
}

impl CliReply {
    pub fn ok(&self) -> bool {
        self.body.get("ok") == Some(&Value::Bool(true))
    }

    pub fn data(&self) -> &Value {
        &self.body["data"]
    }

    fn code(&self) -> Option<i64> {
        self.body.pointer("/error/code").and_then(Value::as_i64)
    }

    /// The error's summary and its verified causes, or what the CLI printed, redacted and bounded. Each part
    /// is redacted before they are joined and capped, so a cause that opens with a header line is still scrubbed
    /// as one and no secret is cut in half before redaction.
    pub fn error_text(&self) -> String {
        let text = if let Some(error) = self.body.get("error") {
            let causes = error["diagnostics"].as_array().into_iter().flatten().filter_map(|cause| cause["detail"].as_str());
            let parts: Vec<String> =
                std::iter::once(error["message"].as_str().unwrap_or_default()).chain(causes).filter(|part| !part.is_empty()).map(redact_cli_text).collect();
            parts.join(" ")
        } else if self.output.is_empty() {
            format!("{CLI_NAME} gave no answer (exit {}).", self.exit)
        } else {
            redact_cli_text(&self.output)
        };
        mixdog_js::slice_utf16(&text, MAX_ERROR_CHARS)
    }
}

/// The `dreamina-canvas` process, behind a seam tests replace.
#[async_trait]
pub trait DreaminaCli: Send + Sync {
    async fn installed(&self) -> bool;
    /// `dreamina-canvas --format json --non-interactive <args>`; `cancel` ends it early.
    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply;
    /// Runs the known official Dreamina installer command for this platform.
    async fn install(&self, terminal: &str, command: &str) -> Result<(), String>;
}

/// The update the CLI recommends on any reply (`meta.updateRecommendation`).
fn recommendation(reply: &CliReply) -> Option<&Value> {
    reply.body.pointer("/meta/updateRecommendation").filter(|value| value.is_object())
}

/// The installed CLI, run under the shared process manager.
pub struct ProcessCli {
    processes: Processes,
    /// `~/bin`, where the CLI's installer puts it: read when this process's PATH does not reach it.
    home_bin: Option<PathBuf>,
    cwd: PathBuf,
}

impl ProcessCli {
    pub fn new(processes: Processes, home: Option<PathBuf>, cwd: PathBuf) -> Self {
        Self { processes, home_bin: home.map(|home| home.join("bin")), cwd }
    }

    async fn locate(&self) -> Option<PathBuf> {
        if let Some(found) = self.processes.which(CLI_NAME, None).await {
            return Some(found);
        }
        let candidate = self.home_bin.as_ref()?.join(if cfg!(windows) { "dreamina-canvas.exe" } else { CLI_NAME });
        let probe = candidate.clone();
        on_disk(self.processes.durability(), move |lane| mixdog_fsio::exists(lane, &probe)).await.unwrap_or(false).then_some(candidate)
    }
}

/// The last printed line that is a reply envelope.
fn envelope(text: &str) -> Option<Value> {
    text.lines()
        .rev()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .find_map(|line| serde_json::from_str::<Value>(line).ok().filter(|value| value.get("ok").is_some()))
}

fn first_output(error: &str, stderr: &str, stdout: &str) -> String {
    [error, stderr.trim(), stdout.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .map(|text| mixdog_js::slice_utf16(&redact_cli_text(text), MAX_ERROR_CHARS))
        .unwrap_or_default()
}

pub(super) fn format_install_error(code: i32, error: &str, stderr: &str, stdout: &str) -> String {
    bound_message(format!("The Dreamina CLI installer did not finish (exit {code}): {}", first_output(error, stderr, stdout)))
}

#[async_trait]
impl DreaminaCli for ProcessCli {
    async fn installed(&self) -> bool {
        self.locate().await.is_some()
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        let Some(bin) = self.locate().await else {
            return CliReply { exit: -1, output: NOT_INSTALLED.to_owned(), ..CliReply::default() };
        };
        let mut argv = vec!["--format".to_owned(), "json".to_owned(), "--non-interactive".to_owned()];
        argv.extend(args);
        let mut options = RunOptions::new(&self.cwd);
        options.timeout = timeout;
        options.cancel = cancel.as_ref();
        let result = self.processes.run(&bin.to_string_lossy(), &argv, options).await;
        let body = envelope(&result.stdout).or_else(|| envelope(&result.stderr)).unwrap_or(Value::Null);
        let output = if body.is_null() { first_output(&result.error, &result.stderr, &result.stdout) } else { String::new() };
        CliReply { exit: result.code, timed_out: result.timed_out, body, output }
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        if !UPDATE_COMMANDS.contains(&(terminal, command)) {
            return Err("Refused to run an unrecognized Dreamina update command.".to_owned());
        }
        let (program, args) =
            if cfg!(windows) { ("powershell", vec!["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", command]) } else { ("bash", vec!["-c", command]) };
        let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        let mut options = RunOptions::new(&self.cwd);
        options.timeout = TRANSFER_TIMEOUT;
        let result = self.processes.run(program, &args, options).await;
        if result.code == 0 && !result.timed_out {
            return Ok(());
        }
        Err(format_install_error(result.code, &result.error, &result.stderr, &result.stdout))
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
    /// Account identity last observed for this connection, to detect external CLI account switches.
    account_key: String,
}

impl Default for Saved {
    fn default() -> Self {
        Self { connected: false, credit_limit: DEFAULT_CREDIT_LIMIT, project_id: String::new(), canvas_url: String::new(), account_key: String::new() }
    }
}

impl Saved {
    fn from_json(value: &Value) -> Self {
        Self {
            connected: value["connected"].as_bool().unwrap_or(false),
            credit_limit: value["creditLimit"].as_i64().filter(|limit| *limit > 0).unwrap_or(DEFAULT_CREDIT_LIMIT),
            project_id: value["projectId"].as_str().unwrap_or_default().to_owned(),
            canvas_url: value["canvasUrl"].as_str().unwrap_or_default().to_owned(),
            account_key: value["accountKey"].as_str().unwrap_or_default().to_owned(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "connected": self.connected,
            "creditLimit": self.credit_limit,
            "projectId": self.project_id,
            "canvasUrl": self.canvas_url,
            "accountKey": self.account_key,
        })
    }
}

/// Persisted identity of a paid background-cutout rework run for one output of a transparent image generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CutoutSubmission {
    pub index: usize,
    pub submit_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

/// Persisted identity of a paid Dreamina run so a restart can resume observing it or tell the user where it lives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DreaminaSubmission {
    /// `"node"`, `"rework"`, or `"promotion"`.
    pub kind: String,
    pub submit_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub canvas_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cutouts: Vec<CutoutSubmission>,
    /// A transparent picture the generation made itself (`--background`): no cutout follows it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background_made: bool,
}

fn lock_state_file(file: &Path) -> std::io::Result<mixdog_statefile::LockHold> {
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

pub(super) fn submissions_path(media_dir: &Path) -> PathBuf {
    media_dir.join(RUNS_FILE)
}

pub(super) fn read_submissions_checked(media_dir: &Path) -> Result<HashMap<String, DreaminaSubmission>, String> {
    let path = submissions_path(media_dir);
    match super::store::read_state(&path, Value::is_object) {
        Ok(Some(Value::Object(map))) => {
            Ok(map.into_iter().filter_map(|(key, value)| serde_json::from_value::<DreaminaSubmission>(value).ok().map(|sub| (key, sub))).collect())
        }
        Ok(None) => Ok(HashMap::new()),
        Ok(Some(_)) => Err("dreamina submission journal is not a JSON object".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) fn read_submissions(media_dir: &Path) -> HashMap<String, DreaminaSubmission> {
    read_submissions_checked(media_dir).unwrap_or_default()
}

pub(super) fn mutate_submissions(media_dir: &Path, change: impl FnOnce(&mut Map<String, Value>) -> bool) -> std::io::Result<()> {
    let path = submissions_path(media_dir);
    let _hold = lock_state_file(&path)?;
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

/// Atomic submission/cancel coordinator registered by `MediaJobs` for one Dreamina run.
pub(super) trait SubmissionHook: Send + Sync {
    /// Atomically marks the job submitted under the jobs lock if not already cancelled; returns `false` if cancelled.
    fn try_mark_submitted(&self) -> bool;
    /// Clears the submitted mark when the CLI refuses the run before spending credits.
    fn clear_submitted(&self);
}

static SUBMITTED_HOOKS: LazyLock<Mutex<HashMap<String, Arc<dyn SubmissionHook>>>> = LazyLock::new(Mutex::default);

/// Keeps a `MediaJobs` submission observer registered for the lifetime of one Dreamina run.
pub(super) struct SubmittedHookGuard {
    key: String,
}

impl Drop for SubmittedHookGuard {
    fn drop(&mut self) {
        held(&SUBMITTED_HOOKS).remove(&self.key);
    }
}

pub(super) fn register_submitted_hook(job_id: &str, hook: Arc<dyn SubmissionHook>) -> SubmittedHookGuard {
    let key = job_id.to_owned();
    held(&SUBMITTED_HOOKS).insert(key.clone(), hook);
    SubmittedHookGuard { key }
}

fn try_mark_submitted(key: &str, cancel: &CancellationToken) -> bool {
    let hook = held(&SUBMITTED_HOOKS).get(key).cloned();
    match hook {
        Some(hook) => hook.try_mark_submitted(),
        None => !cancel.is_cancelled(),
    }
}

fn clear_submitted(key: &str) {
    let hook = held(&SUBMITTED_HOOKS).get(key).cloned();
    if let Some(hook) = hook {
        hook.clear_submitted();
    }
}

#[cfg(test)]
pub(super) fn try_mark_submitted_for_test(key: &str) -> bool {
    let hook = held(&SUBMITTED_HOOKS).get(key).cloned();
    match hook {
        Some(hook) => hook.try_mark_submitted(),
        None => true,
    }
}

struct PendingCleanup {
    dreamina: Arc<Dreamina>,
    nodes: Vec<(String, String)>,
}

static PENDING_CLEANUPS: LazyLock<Mutex<HashMap<String, PendingCleanup>>> = LazyLock::new(Mutex::default);

fn register_pending_cleanup(job_id: &str, dreamina: Arc<Dreamina>, nodes: Vec<(String, String)>) {
    held(&PENDING_CLEANUPS).insert(job_id.to_owned(), PendingCleanup { dreamina, nodes });
}

/// Discards remote canvas nodes and clears the persisted submission record after all local outputs are durably saved.
pub(super) async fn finalize_saved(job_id: &str) {
    let pending = held(&PENDING_CLEANUPS).remove(job_id);
    if let Some(PendingCleanup { dreamina, nodes }) = pending {
        for (project, node) in nodes {
            if !project.is_empty() && !node.is_empty() {
                dreamina.discard(&project, &node).await;
            }
        }
        dreamina.forget_submission(job_id).await;
    }
}

/// Drops an in-memory post-save cleanup handle without touching remote canvas nodes or recovery records.
pub(super) fn drop_pending_cleanup(job_id: &str) {
    held(&PENDING_CLEANUPS).remove(job_id);
}

fn cleanup_nodes_for(sub: &DreaminaSubmission, keep_draft_node: bool) -> Vec<(String, String)> {
    let mut nodes = Vec::new();
    for cutout in &sub.cutouts {
        if !cutout.node_id.is_empty() {
            nodes.push((cutout.project_id.clone(), cutout.node_id.clone()));
        }
        if let Some(output) = cutout.output_node_id.as_deref().filter(|id| !id.is_empty()) {
            nodes.push((cutout.project_id.clone(), output.to_owned()));
        }
    }
    match sub.kind.as_str() {
        "node" => {
            if !keep_draft_node && !sub.node_id.is_empty() {
                nodes.push((sub.project_id.clone(), sub.node_id.clone()));
            }
        }
        "rework" => {
            if !sub.node_id.is_empty() {
                nodes.push((sub.project_id.clone(), sub.node_id.clone()));
            }
            if let Some(output) = sub.output_node_id.as_deref().filter(|id| !id.is_empty()) {
                nodes.push((sub.project_id.clone(), output.to_owned()));
            }
        }
        "promotion" => {
            if let Some(output) = sub.output_node_id.as_deref().filter(|id| !id.is_empty()) {
                nodes.push((sub.project_id.clone(), output.to_owned()));
            }
        }
        _ => {}
    }
    nodes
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

type CanvasFlight = Shared<BoxFuture<'static, Result<String, String>>>;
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
    cli: Arc<dyn DreaminaCli>,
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
    /// The resource each reference became on a canvas, by canvas, type and content: a picture or clip used
    /// again there is not sent again, and uploads of the same one at once share the first.
    uploads: Mutex<UploadCache>,
    /// Ensures orphaned scratch directories left by a killed process are reaped once per startup.
    swept: OnceCell<()>,
}

/// One generation as the lane hands it over.
pub struct DreaminaRequest<'a> {
    pub kind: &'a str,
    pub model: &'a str,
    pub prompt: &'a str,
    pub options: &'a Value,
    pub references: Vec<ImageReference>,
    /// Video and audio clips: a rework's source, or references a generation follows.
    pub clips: &'a [MediaClip],
    pub cancel: &'a CancellationToken,
    pub progress: &'a (dyn Fn(f64) + Send + Sync),
}

fn counts_of(images: usize, clips: &[MediaClip]) -> Counts {
    let count = |kind: &str| clips.iter().filter(|clip| clip.kind == kind).count();
    Counts { image: images, video: count("video"), audio: count("audio") }
}

impl DreaminaRequest<'_> {
    fn counts(&self) -> Counts {
        counts_of(self.references.len(), self.clips)
    }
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

fn canceled() -> MediaFailure {
    MediaFailure::new("canceled", "MEDIA_CANCELED")
}

fn price_timeout() -> MediaFailure {
    MediaFailure::new("Dreamina took too long to check the price.", MEDIA_PRICE_TIMEOUT)
}

pub(super) fn already_submitted() -> MediaFailure {
    MediaFailure::new(
        "Dreamina already started this generation, so Mixdog stopped waiting instead of canceling it. The result will stay on your Dreamina canvas.",
        MEDIA_ALREADY_SUBMITTED,
    )
}

pub(super) fn submission_location(sub: &DreaminaSubmission) -> String {
    let node = sub.output_node_id.as_deref().filter(|id| !id.is_empty()).unwrap_or(sub.node_id.as_str());
    let mut detail =
        if !node.is_empty() { format!("project {}, node {node}", sub.project_id) } else { format!("project {}, submission {}", sub.project_id, sub.submit_id) };
    if let Some(cutout_node) = sub
        .cutouts
        .last()
        .and_then(|cutout| cutout.output_node_id.as_deref().filter(|id| !id.is_empty()).or((!cutout.node_id.is_empty()).then_some(cutout.node_id.as_str())))
        && cutout_node != node
    {
        detail.push_str(&format!(", cutout node {cutout_node}"));
    }
    if sub.canvas_url.is_empty() {
        format!("your Dreamina canvas ({detail})")
    } else {
        format!("your Dreamina canvas ({}, {detail})", redact_cli_text(&sub.canvas_url))
    }
}

pub(super) fn append_submission_location(sub: &DreaminaSubmission, message: String) -> String {
    let location = submission_location(sub);
    let suffix = format!(". The result is kept on {location}.");
    if message.contains(&location) {
        if message.encode_utf16().count() <= MAX_ERROR_CHARS {
            return message;
        }
        let suffix_len = suffix.encode_utf16().count();
        if suffix_len >= MAX_ERROR_CHARS {
            return mixdog_js::slice_utf16(&suffix, MAX_ERROR_CHARS);
        }
        let prefix_budget = MAX_ERROR_CHARS.saturating_sub(suffix_len + 3);
        let sliced = mixdog_js::slice_utf16(message.trim(), prefix_budget);
        return format!("{}...{suffix}", sliced.trim_end());
    }
    let trimmed = message.trim().trim_end_matches('.');
    let combined = format!("{trimmed}{suffix}");
    if combined.encode_utf16().count() <= MAX_ERROR_CHARS {
        return combined;
    }
    let suffix_len = suffix.encode_utf16().count();
    if suffix_len >= MAX_ERROR_CHARS {
        return mixdog_js::slice_utf16(&suffix, MAX_ERROR_CHARS);
    }
    let prefix_budget = MAX_ERROR_CHARS.saturating_sub(suffix_len + 3);
    let sliced = mixdog_js::slice_utf16(trimmed, prefix_budget);
    format!("{}...{suffix}", sliced.trim_end())
}

fn post_submit_failure(sub: &DreaminaSubmission, failure: MediaFailure) -> MediaFailure {
    MediaFailure { message: append_submission_location(sub, failure.message), ..failure }
}

pub(super) fn already_submitted_at(sub: &DreaminaSubmission) -> MediaFailure {
    let message = format!(
        "Dreamina already started and charged this generation, so Mixdog stopped waiting instead of canceling it. Find the result on {}.",
        submission_location(sub)
    );
    MediaFailure::new(mixdog_js::slice_utf16(&message, MAX_ERROR_CHARS), MEDIA_ALREADY_SUBMITTED)
}

fn lost_submission_failure(sub: &DreaminaSubmission) -> MediaFailure {
    let message = format!(
        "This generation was already charged on Dreamina before the restart, and Dreamina could no longer resume it here. Find the result on {}.",
        submission_location(sub)
    );
    MediaFailure::new(mixdog_js::slice_utf16(&message, MAX_ERROR_CHARS), MEDIA_ALREADY_SUBMITTED)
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

fn flag<'a>(mode: &'a Value, name: &str) -> Option<&'a Value> {
    mode["flags"].as_array()?.iter().find(|entry| entry["flag"] == name)
}

fn listed(flag: &Value) -> Vec<String> {
    flag["values"].as_array().map(|values| values.iter().map(value_text).filter(|value| !value.is_empty()).collect()).unwrap_or_default()
}

/// Whether `value` asks for no flag: "auto" on one the model does not require and does not list itself.
fn leaves_to_dreamina(flag: &Value, value: &str) -> bool {
    value == AUTO && flag["required"] != true && !listed(flag).iter().any(|listed| listed == AUTO)
}

/// How many references of `media` (image, video or audio) a mode takes at most.
fn capacity(mode: &Value, media: &str) -> i64 {
    let refs = &mode["references"];
    let typed = refs["types"].as_array().into_iter().flatten().find(|entry| entry["mediaType"] == media);
    typed.map_or(0, |entry| entry["max"].as_i64().unwrap_or(0).min(refs["max"].as_i64().unwrap_or(0)))
}

/// Whether a mode takes exactly these references: as many in all as it allows, of each type as many as
/// that type allows, and only one of the types of each set it keeps apart (`mutuallyExclusiveTypes`, and from
/// CLI 1.5 each of `mutuallyExclusiveTypeGroups`).
fn accepts(mode: &Value, counts: Counts) -> bool {
    let refs = &mode["references"];
    let total = counts.total() as i64;
    if total < refs["min"].as_i64().unwrap_or(0) || total > refs["max"].as_i64().unwrap_or(0) {
        return false;
    }
    let mut apart = std::iter::once(&refs["mutuallyExclusiveTypes"]).chain(refs["mutuallyExclusiveTypeGroups"].as_array().into_iter().flatten());
    if apart.any(|group| group.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|media| counts.of(media) > 0).count() > 1) {
        return false;
    }
    ["image", "video", "audio"].into_iter().all(|media| {
        let given = counts.of(media) as i64;
        given == 0
            || refs["types"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|entry| entry["mediaType"] == media && entry["min"].as_i64().unwrap_or(0) <= given && given <= entry["max"].as_i64().unwrap_or(0))
    })
}

/// Whether Studio offers a mode: an image or a video mode with no scenario of its own, or any audio
/// mode (an audio model's scenarios are what it does).
fn offered(row: &Value, mode: &Value) -> bool {
    row["type"] == "audio" || mode.get("scenario").is_none_or(Value::is_null)
}

/// Whether an audio mode reads the words in a voice from the model's list: one that names the voice (by
/// `--voice-name` up to CLI 1.4, by a required `--voice-id` from 1.5), or plain speech that takes no references
/// a voice could come from.
fn reads_in_voice(row: &Value, mode: &Value) -> bool {
    row["type"] == "audio"
        && (flag(mode, "--voice-name").is_some()
            || flag(mode, "--voice-id").is_some_and(|voice| voice["required"] == true)
            || mode["references"]["max"].as_i64().unwrap_or(0) == 0)
}

fn voice_only(row: &Value) -> bool {
    let modes: Vec<&Value> = row["modes"].as_array().into_iter().flatten().filter(|mode| offered(row, mode)).collect();
    !modes.is_empty() && modes.iter().all(|mode| reads_in_voice(row, mode))
}

/// The mode a generation with these references runs in: the reference mode the user chose when it
/// takes them, else one reference image is a video's first frame, two its first and last frames, more
/// (or any video or audio clip) a multi-reference generation. Speech in a chosen voice reads the text in
/// it; without one, the voice comes from the references or the words.
pub fn mode_for<'a>(row: &'a Value, counts: Counts, chosen: Option<&str>, voiced: bool) -> Option<&'a Value> {
    let modes = row["modes"].as_array()?;
    let order: &[&str] = match row["type"].as_str() {
        Some("video") => &VIDEO_MODES,
        Some("audio") => &AUDIO_MODES,
        _ => &IMAGE_MODES,
    };
    let pick = |fits: &dyn Fn(&&Value) -> bool| {
        if let Some(chosen) = chosen.filter(|_| counts.total() > 0)
            && let Some(mode) = modes.iter().filter(|mode| fits(mode)).find(|mode| mode["name"] == chosen)
        {
            return Some(mode);
        }
        order.iter().find_map(|name| modes.iter().filter(|mode| fits(mode)).find(|mode| mode["name"] == *name)).or_else(|| modes.iter().find(|mode| fits(mode)))
    };
    let fits = |mode: &&Value| offered(row, mode) && accepts(mode, counts);
    // A chosen voice goes first to a mode that reads in it, else to one for which a voice is optional.
    pick(&|mode| fits(mode) && reads_in_voice(row, mode) == voiced).or_else(|| pick(&|mode| voiced && fits(mode) && flag(mode, "--voice-id").is_some()))
}

/// The value a forbidden combination names for one parameter (`string_value`, `int_value`, …).
fn combination_value(entry: &Value) -> String {
    entry.as_object().into_iter().flatten().find(|(key, _)| key.ends_with("_value")).map(|(_, value)| value_text(value)).unwrap_or_default()
}

/// The combination of chosen flags the mode refuses, worded for the tile.
fn forbidden(mode: &Value, flags: &[String]) -> Option<String> {
    let combinations = match &mode["forbiddenParamCombinations"] {
        Value::Array(list) => list.iter().collect(),
        Value::Object(_) => vec![&mode["forbiddenParamCombinations"]],
        _ => Vec::new(),
    };
    combinations.into_iter().find_map(|combination| {
        let pairs: Vec<(String, String)> =
            combination.as_object()?.iter().map(|(param, entry)| (param.clone(), combination_value(entry))).filter(|(_, value)| !value.is_empty()).collect();
        let chosen = |param: &str, value: &str| flags.iter().any(|flag| *flag == format!("--{param}={value}"));
        (!pairs.is_empty() && pairs.iter().all(|(param, value)| chosen(param, value))).then(|| {
            let named: Vec<String> = pairs.iter().map(|(param, value)| format!("{param} {value}")).collect();
            format!("This model does not take {} with these references.", named.join(" and "))
        })
    })
}

/// The durations a mode offers: a list of lengths, or a continuous range.
fn durations(flag: &Value) -> Option<(&'static str, Value)> {
    if let Some(values) = flag["values"].as_array() {
        let lengths: Vec<i64> = values.iter().filter_map(|value| value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())).collect();
        return (!lengths.is_empty()).then(|| ("durations", json!(lengths)));
    }
    let (min, max) = (flag["min"].as_i64()?, flag["max"].as_i64()?);
    match flag["step"].as_i64().filter(|step| *step > 1) {
        Some(step) => Some(("durations", json!((min..=max).step_by(step as usize).collect::<Vec<_>>()))),
        None => Some(("durationRange", json!([min, max]))),
    }
}

/// A model's Studio controls: what its prompt-only mode offers, the most references of each type any of
/// its modes takes and how many its omni reference takes in all, the ways a video takes its pictures with
/// the most frames it pins, and the voices speech reads in.
fn controls(row: &Value) -> Value {
    let modes: Vec<&Value> = row["modes"].as_array().into_iter().flatten().filter(|mode| offered(row, mode)).collect();
    let mut controls = Map::new();
    if let Some(base) = mode_for(row, Counts::default(), None, false).or_else(|| modes.first().copied()) {
        for (option, name) in OPTION_FLAGS {
            let Some(declared) = flag(base, name) else { continue };
            if option == "duration" {
                if let Some((key, value)) = durations(declared) {
                    controls.insert(key.into(), value);
                }
                continue;
            }
            if option == "count" {
                if let Some(max) = declared["max"].as_i64().filter(|max| *max > 1) {
                    controls.insert("maxCount".into(), json!(max));
                }
                continue;
            }
            let mut values = listed(declared);
            if !values.is_empty() {
                // A setting the model does not require is Dreamina's own choice until one is picked, as on its site.
                if leaves_to_dreamina(declared, AUTO) {
                    values.insert(0, AUTO.to_owned());
                }
                controls.insert(option.into(), json!(values));
            }
        }
    }
    // A model that names no background of its own makes no transparent pictures: one asked for is cut out from
    // its background once made, at the price of a cutout.
    if row["type"] == "image" && !controls.contains_key("background") {
        controls.insert("background".into(), json!(["auto", "transparent"]));
        controls.insert("backgroundByCutout".into(), json!(true));
    }
    if let Some(reworks) = row.get("reworks").filter(|reworks| reworks.as_array().is_some_and(|reworks| !reworks.is_empty())) {
        controls.insert("reworks".into(), reworks.clone());
    }
    let most = |media: &str| modes.iter().map(|mode| capacity(mode, media)).max().unwrap_or(0);
    controls.insert("maxReferences".into(), json!(most("image")));
    for (key, media) in [("maxVideoReferences", "video"), ("maxAudioReferences", "audio")] {
        if most(media) > 0 {
            controls.insert(key.into(), json!(most(media)));
        }
    }
    // Omni reference may take fewer files in all than its types add up to: Seedance 2.0 takes 9, 3 and 3 within 12.
    let within = modes.iter().filter(|mode| mode["name"] == "m2v").find_map(|mode| {
        let total = mode["references"]["max"].as_i64().unwrap_or(0);
        let types: i64 = ["image", "video", "audio"].into_iter().map(|media| capacity(mode, media)).sum();
        (total < types).then_some(total)
    });
    if let Some(total) = within {
        controls.insert("maxTotalReferences".into(), json!(total));
    }
    let reference_modes: Vec<&str> = REFERENCE_MODES.into_iter().filter(|name| modes.iter().any(|mode| mode["name"] == *name)).collect();
    if row["type"] == "video" && !reference_modes.is_empty() {
        controls.insert("referenceModes".into(), json!(reference_modes));
        let frames = modes.iter().filter(|mode| mode["name"] == "first_last_frame").map(|mode| capacity(mode, "image")).max().unwrap_or(0);
        if frames > 0 {
            controls.insert("maxFrames".into(), json!(frames));
        }
    }
    if let Some(voices) = row.get("voices").filter(|voices| voices.as_array().is_some_and(|voices| !voices.is_empty())) {
        controls.insert("voices".into(), voices.clone());
    }
    // Speech that reads only in a listed voice has no choice of none, even if its voice list failed to load.
    if !modes.is_empty() && modes.iter().all(|mode| reads_in_voice(row, mode)) {
        controls.insert("voiceRequired".into(), json!(true));
    }
    Value::Object(controls)
}

/// A voice's tags as words: its gender, age and language as the service files them.
fn voice_tag(value: &str) -> Option<&'static str> {
    Some(match value {
        "男" => "Male",
        "女" => "Female",
        "幼儿" => "Child",
        "少年" => "Teen",
        "青年" => "Young adult",
        "中年" => "Middle-aged",
        "老年" => "Senior",
        "英文" => "English",
        "中文" => "Chinese",
        "日文" => "Japanese",
        "韩文" => "Korean",
        _ => return None,
    })
}

/// One `voice list` entry as Studio lists it: `{ id, label }`, the label its name and readable tags.
fn voice_entry(voice: &Value) -> Option<Value> {
    let id = voice["voiceId"].as_str().filter(|id| !id.is_empty())?;
    let name = voice["voiceName"].as_str().filter(|name| !name.is_empty()).unwrap_or(id);
    let tags = voice["tags"].as_object().into_iter().flatten().filter_map(|(_, value)| value.as_str().and_then(voice_tag));
    let label = std::iter::once(name).chain(tags).collect::<Vec<_>>().join(" · ");
    Some(json!({ "id": id, "label": label }))
}

/// Takes the resolutions only a VIP plan renders off every mode of the rows.
fn without_vip_resolutions(rows: &mut [Value]) {
    for mode in rows.iter_mut().filter_map(|row| row["modes"].as_array_mut()).flatten() {
        let vip: Vec<String> = match &mode["vipResolutions"] {
            Value::Array(values) => values.iter().map(value_text).collect(),
            Value::String(value) => vec![value.trim().to_owned()],
            _ => continue,
        };
        let Some(flags) = mode["flags"].as_array_mut() else { continue };
        for entry in flags.iter_mut().filter(|entry| entry["flag"] == "--resolution") {
            if let Some(values) = entry["values"].as_array_mut() {
                values.retain(|value| !vip.contains(&value_text(value)));
            }
        }
    }
}

/// The models a post-edit specification (`model <step> --kind post_edit`) lets a rework name (`model_name`).
fn post_edit_models(reply: &CliReply) -> Option<Vec<String>> {
    if !reply.ok() {
        return None;
    }
    let names: Vec<String> = reply.data()["matches"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| entry["postEdit"]["params"].as_array().into_iter().flatten())
        .filter(|param| param["name"] == "model_name")
        .flat_map(|param| param["rule"]["stringValues"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned))
        .collect();
    (!names.is_empty()).then_some(names)
}

/// The CLI's model rows as Studio models, each under its line: the lines in the order the CLI first lists
/// them, each newest first.
pub fn project(rows: &[Value]) -> Projected {
    let mut projected = Projected::default();
    for row in rows {
        let Some(id) = row["model"].as_str().filter(|id| !id.is_empty()) else { continue };
        let label = row["displayName"].as_str().filter(|label| !label.is_empty()).unwrap_or(id).to_owned();
        let model = Model { id: id.to_owned(), label, controls: controls(row), description: None, request_model: None, brand: None };
        match row["type"].as_str() {
            Some("image") => projected.image.push(model),
            Some("video") => projected.video.push(model),
            Some("audio") => projected.audio.push(model),
            _ => {}
        }
    }
    for models in [&mut projected.image, &mut projected.video, &mut projected.audio] {
        name_lines(models);
        newest_first(models);
    }
    projected
}

/// A model's line as its name gives it, the CLI naming no maker: the words before its version, without the
/// service's own name ("Dreamina Seedance 2.5 Flash" is Seedance), or the whole name when it has no version.
fn named_line(label: &str) -> String {
    let words: Vec<&str> = label.split_whitespace().collect();
    let words = words.strip_prefix(&["Dreamina"]).filter(|rest| !rest.is_empty()).unwrap_or(&words);
    let line: Vec<&str> = words.iter().copied().take_while(|word| version_word(word).is_none()).collect();
    if line.is_empty() { words.join(" ") } else { line.join(" ") }
}

/// A word of a model's name as the version it is, without its "v" ("v3" is 3); `None` for any other word.
fn version_word(word: &str) -> Option<&str> {
    let digits = word.strip_prefix(['v', 'V']).unwrap_or(word);
    digits.starts_with(|c: char| c.is_ascii_digit()).then_some(digits)
}

/// Every model's line, a line that extends a shorter one of the same kind being that one: "Nano Banana Pro"
/// is a Nano Banana, "Grok Imagine Video 1.5" a Grok Imagine.
fn name_lines(models: &mut [Model]) {
    let named: Vec<String> = models.iter().map(|model| named_line(&model.label)).collect();
    for (model, line) in models.iter_mut().zip(&named) {
        let shortest = named.iter().filter(|other| line.starts_with(&format!("{other} "))).min_by_key(|other| other.len());
        model.brand = Some(shortest.unwrap_or(line).clone());
    }
}

/// Each line's models together where the CLI first lists the line, newest first. Dreamina gives no release
/// dates, so a line's versions order its releases; a name without one follows the ones with one.
fn newest_first(models: &mut [Model]) {
    let mut lines: Vec<Option<String>> = Vec::new();
    for model in models.iter() {
        if !lines.contains(&model.brand) {
            lines.push(model.brand.clone());
        }
    }
    let line = |model: &Model| lines.iter().position(|known| *known == model.brand);
    models.sort_by(|a, b| line(a).cmp(&line(b)).then_with(|| locale_compare_en_numeric(named_version(&b.label), named_version(&a.label))));
}

/// The version a model's name carries; empty without one.
fn named_version(label: &str) -> &str {
    label.split_whitespace().find_map(version_word).unwrap_or_default()
}

/// The flags a generation's options become in `mode`. A flag the mode does not declare is set by its
/// sources (a video's first frame sets its shape); a value the mode does not offer is refused.
pub(super) fn option_flags(mode: &Value, kind: &str, options: &Value) -> Result<Vec<String>, String> {
    let mut flags = Vec::new();
    for (option, name) in OPTION_FLAGS {
        if option == "duration" && kind == "image" {
            continue;
        }
        let Some(declared) = flag(mode, name) else { continue };
        let value = options.get(option).map(value_text).unwrap_or_default();
        if value.is_empty() || leaves_to_dreamina(declared, &value) {
            continue;
        }
        let offered = listed(declared);
        let in_range = || {
            let number = value.parse::<i64>().ok();
            number.is_some_and(|number| declared["min"].as_i64().is_none_or(|min| number >= min) && declared["max"].as_i64().is_none_or(|max| number <= max))
        };
        let allowed = if offered.is_empty() { in_range() } else { offered.contains(&value) };
        if !allowed {
            return Err(format!("{value} is not offered for {} by this model.", name.trim_start_matches('-')));
        }
        flags.push(format!("{name}={value}"));
    }
    match forbidden(mode, &flags) {
        Some(refusal) => Err(refusal),
        None => Ok(flags),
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
fn refusal(run: &CliReply, item: &Value, what: &str, limit: i64) -> Option<MediaFailure> {
    if run.ok() {
        let message = item["error"]["message"].as_str().filter(|_| item["state"] != "unknown")?;
        if is_credit_ceiling_refusal(run, item) {
            return Some(credit_limit_failure(what, reported_credit_cost(run, item, limit), limit));
        }
        Some(MediaFailure::new(bound_message(format!("Dreamina refused {what}: {}", redact_cli_text(message))), "MEDIA_UPSTREAM_FAILED"))
    } else if run.exit == EXIT_LOGIN_REQUIRED {
        Some(step_failure(&format!("start {what}"), run))
    } else if EXITS_NOT_RUN.contains(&run.exit) {
        if is_credit_ceiling_refusal(run, item) {
            return Some(credit_limit_failure(what, reported_credit_cost(run, item, limit), limit));
        }
        Some(step_failure(&format!("start {what}"), run))
    } else {
        None
    }
}

impl Dreamina {
    pub fn new(cli: Arc<dyn DreaminaCli>, data_dir: &Path, io: DurabilityIo) -> Arc<Self> {
        let folder = data_dir.join("media");
        let dreamina = Arc::new(Self {
            cli,
            file: folder.join("dreamina.json"),
            scratch: folder.join("dreamina"),
            io,
            save_lock: tokio::sync::Semaphore::new(1),
            saved: Arc::default(),
            catalog: Mutex::default(),
            sign_in: Mutex::default(),
            update_available: Mutex::default(),
            creating: Mutex::default(),
            prices: Mutex::default(),
            pricing: Mutex::default(),
            flight_seq: AtomicU64::new(1),
            session_gen: AtomicU64::new(1),
            price_budget_ms: AtomicU64::new(PRICE_BUDGET.as_millis() as u64),
            catalog_retry_cooldown_ms: AtomicU64::new(PARTIAL_CATALOG_RETRY_COOLDOWN.as_millis() as u64),
            drafts: Mutex::default(),
            contract: Mutex::default(),
            uploads: Mutex::default(),
            swept: OnceCell::new(),
        });
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let this = dreamina.clone();
            handle.spawn(async move {
                this.ensure_scratch_swept().await;
            });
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

    async fn record_submission(&self, key: &str, submission: &DreaminaSubmission) -> Result<(), MediaFailure> {
        let (dir, key) = (self.media_dir(), key.to_owned());
        let value = serde_json::to_value(submission)
            .map_err(|error| MediaFailure::new(bound_message(format!("Could not record Dreamina recovery state: {error}")), "MEDIA_STORAGE_ERROR"))?;
        on_disk(self.io, move |_| {
            mutate_submissions(&dir, |map| {
                map.insert(key, value);
                true
            })
        })
        .await
        .map_err(|error| MediaFailure::new(bound_message(format!("Could not save Dreamina recovery state before running: {error}")), "MEDIA_STORAGE_ERROR"))
    }

    async fn forget_submission(&self, key: &str) {
        let (dir, key) = (self.media_dir(), key.to_owned());
        let _ = on_disk(self.io, move |_| mutate_submissions(&dir, |map| map.shift_remove(&key).is_some())).await;
    }

    #[cfg(test)]
    pub(super) async fn pending_submissions(&self) -> HashMap<String, DreaminaSubmission> {
        let dir = self.media_dir();
        on_disk(self.io, move |_| Ok(read_submissions(&dir))).await.unwrap_or_default()
    }

    fn price_budget(&self) -> Duration {
        Duration::from_millis(self.price_budget_ms.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(super) fn set_price_budget(&self, budget: Duration) {
        self.price_budget_ms.store(budget.as_millis().max(1) as u64, Ordering::Relaxed);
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

    async fn update_if_gen(&self, expected_gen: u64, change: impl FnOnce(&mut Saved)) -> Result<Saved, String> {
        self.update_checked(Some(expected_gen), change).await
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

    /// Detects an external CLI account switch and clears saved canvas/project, prices, drafts, and uploads.
    async fn sync_account(&self, account_data: &Value) {
        let key = account_key_of(account_data);
        if key.is_empty() {
            return;
        }
        let saved = self.saved().await;
        if saved.account_key == key {
            return;
        }
        let switched = !saved.account_key.is_empty();
        if switched {
            self.clear_session_caches();
        }
        let _ = self
            .update(|s| {
                if switched {
                    s.project_id.clear();
                    s.canvas_url.clear();
                }
                s.account_key = key;
            })
            .await;
    }

    /// What the connector shows: the CLI, its sign-in and account, and Mixdog's live connection state.
    pub async fn status(&self) -> Value {
        self.ensure_scratch_swept().await;
        let saved = self.saved().await;
        let (sign_in, failure) = self.sign_in_view();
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
        if let Some(update) = update {
            view["update"] = json!({
                "version": update["recommendedVersion"],
                "summary": update["releaseSummary"],
                "installable": installer.is_some(),
            });
        }
        *held(&self.update_available) = update.and(installer);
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
            self.sync_account(data).await;
            view["account"] = json!({ "name": data["displayName"], "credits": data["availableCredits"] });
            if data["availableCredits"].is_null() || data["availableCredits"].as_str().is_some_and(|s| s.trim().is_empty()) {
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

    /// `{ connected?, creditLimit?, update?, signOut? }`: connects (installing the CLI first when the computer has
    /// none, and signing in when the CLI holds no sign-in), disconnects, sets the most credits one generation may spend, installs the known CLI
    /// update when one was announced, or signs the CLI out, which ends the connection; signing out and
    /// connecting together signs another account in. Answers the new status.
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
        match input.get("connected").and_then(Value::as_bool) {
            Some(true) => self.connect().await?,
            Some(false) => self.disconnect().await?,
            None => {}
        }
        Ok(self.status().await)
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
        *held(&self.contract) = None;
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
            return Err(CatalogFailure { code: Some("MEDIA_LANE_UNAUTHENTICATED".to_owned()), timed_out: false, message: Some(NOT_CONNECTED.to_owned()) });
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
            return Err(CatalogFailure { code: Some("MEDIA_LANE_UNAUTHENTICATED".to_owned()), timed_out: false, message: Some(NOT_CONNECTED.to_owned()) });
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
        let merged = read.map(|mut partial| {
            if let Some(previous) = catalog.rows.as_ref() {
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
                partial.rows.retain(|row| {
                    !(row["type"] == "audio" && row["model"].as_str().is_some_and(|model| missing_voice_models.contains(model)) && voice_only(row))
                });
            }
            let warning = (missing_kind || !missing_voice_models.is_empty() || partial.failed_specs)
                .then(|| "Some Dreamina models or voices could not be loaded yet. Reload models to retry.".to_owned());
            (partial.rows, warning)
        });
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
        if account.ok() {
            self.sync_account(account.data()).await;
            // An account that could not be read keeps every resolution: Dreamina still refuses what the plan lacks.
            if non_vip {
                without_vip_resolutions(&mut rows);
            }
        }
        Ok(CatalogRead { rows, failed_kinds, failed_voice_models, non_vip, failed_specs })
    }

    /// The installed CLI's contract: the one the last catalog read found, else read now.
    async fn contract(&self) -> Result<Arc<Contract>, MediaFailure> {
        if let Some(known) = held(&self.contract).clone() {
            return Ok(known);
        }
        self.read_contract().await.map(|(contract, _)| contract).map_err(|failure| {
            let code = failure.code.unwrap_or_else(|| "MEDIA_CATALOG_UNAVAILABLE".to_owned());
            MediaFailure::new(failure.message.unwrap_or_else(|| "The Dreamina CLI did not say what it takes.".to_owned()), &code)
        })
    }

    /// Reads what the installed CLI takes from its own `schema`, with the upscale models a rework's post-edit
    /// specification names where the schema leaves its `--model` open, and keeps it for the reworks that follow
    /// unless a specification failed (`true`): that one is asked again by the next read.
    async fn read_contract(&self) -> Result<(Arc<Contract>, bool), CatalogFailure> {
        let schema = self.call(&["schema"]).await;
        if !schema.ok() {
            return Err(CatalogFailure { code: None, timed_out: schema.timed_out, message: Some(schema.error_text()) });
        }
        let tree = schema.data();
        let open: Vec<usize> = EDITS
            .iter()
            .enumerate()
            .filter(|(_, edit)| {
                schema_command(tree, &["node", edit.step, edit.kind]).is_some_and(|command| {
                    command["flags"].as_array().into_iter().flatten().any(|flag| flag["name"] == "model" && schema_values(flag).is_none())
                })
            })
            .map(|(index, _)| index)
            .collect();
        let specs = futures::future::join_all(open.iter().map(|index| {
            let edit = &EDITS[*index];
            async move { self.call(&["model", edit.step, "--kind", "post_edit", "--type", edit.kind]).await }
        }))
        .await;
        let failed = specs.iter().any(|reply| !reply.ok());
        let models: HashMap<usize, Vec<String>> = open.into_iter().zip(specs).filter_map(|(index, reply)| Some((index, post_edit_models(&reply)?))).collect();
        let contract = Contract::from_schema(tree, &models).map_err(|message| CatalogFailure { code: None, timed_out: false, message: Some(message) })?;
        let contract = Arc::new(contract);
        if !failed {
            *held(&self.contract) = Some(contract.clone());
        }
        Ok((contract, failed))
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
                let shared: CanvasFlight =
                    async move { task.await.unwrap_or_else(|_| Err("Dreamina canvas creation ended unexpectedly.".to_owned())) }.boxed().shared();
                *creating = Some((id, shared.clone()));
                shared
            }
        };
        flight.await.map_err(|message| MediaFailure::new(message, "MEDIA_UPSTREAM_FAILED"))
    }

    async fn create_canvas(&self, generation: u64) -> Result<String, String> {
        let reply = self.call(&["canvas", "create", CANVAS_NAME]).await;
        if !reply.ok() {
            return Err(bound_message(format!("Dreamina could not create its canvas: {}", reply.error_text())));
        }
        let project = reply.data()["project"]["projectId"].as_str().filter(|id| !id.is_empty()).ok_or("Dreamina created a canvas without an id.")?.to_owned();
        let canvas_url = reply.data()["project"]["webUrl"].as_str().map(str::trim).filter(|url| !url.is_empty()).unwrap_or_default().to_owned();
        self.update_if_gen(generation, |saved| {
            saved.project_id.clone_from(&project);
            saved.canvas_url = canvas_url;
        })
        .await?;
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
    pub async fn generate(self: &Arc<Self>, request: DreaminaRequest<'_>) -> Result<GeneratedMedia, MediaFailure> {
        self.ensure_scratch_swept().await;
        let saved = self.saved().await;
        let work = ScratchGuard::new(&self.scratch, self.io);
        let outcome = if let Some(submission) = request.options.get(RESUME_OPTION).and_then(|v| serde_json::from_value::<DreaminaSubmission>(v.clone()).ok()) {
            self.resume_submission(&request, submission, &saved, work.path()).await
        } else if !saved.connected {
            Err(MediaFailure::new(NOT_CONNECTED, "MEDIA_LANE_UNAUTHENTICATED"))
        } else if is_edit(request.model) {
            self.run_edit(&request, saved.credit_limit, work.path()).await
        } else {
            self.run_node(&request, &saved.account_key, saved.credit_limit, work.path()).await
        };
        work.cleanup().await;
        outcome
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
        let managed = request.options.get(JOB_ID_OPTION).and_then(Value::as_str).is_some_and(|id| !id.is_empty());
        let persist_key = request.options.get(JOB_ID_OPTION).and_then(Value::as_str).filter(|id| !id.is_empty()).unwrap_or(&sub.submit_id).to_owned();
        if request.cancel.is_cancelled() {
            return Err(already_submitted_at(&sub));
        }
        if !saved.connected {
            return Err(lost_submission_failure(&sub));
        }
        let operation = match self.observe(&sub.submit_id, &sub.project_id, request.cancel, request.progress).await {
            Ok(operation) => operation,
            Err(_) if request.cancel.is_cancelled() => return Err(already_submitted_at(&sub)),
            Err(_) => return Err(lost_submission_failure(&sub)),
        };
        let resources = match succeeded(&operation) {
            Ok(resources) => resources,
            Err(failure) => {
                let state = operation["state"].as_str().unwrap_or("").to_ascii_lowercase();
                if matches!(state.as_str(), "failed" | "canceled" | "cancelled" | "rejected") {
                    for (project, node) in cleanup_nodes_for(&sub, sub.kind == "promotion") {
                        self.discard(&project, &node).await;
                    }
                    self.forget_submission(&persist_key).await;
                    return Err(failure);
                }
                return Err(lost_submission_failure(&sub));
            }
        };
        let Ok(mut outputs) = self.download_all(&sub.project_id, &resources, sub.duration_seconds, work).await else {
            return Err(lost_submission_failure(&sub));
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
        let mut keep_draft_node = false;
        if sub.kind == "node" {
            if request.kind == "image" && request.options["background"] == "transparent" && !sub.background_made {
                let spent_so_far = credits.unwrap_or(0);
                let (cut, spent) =
                    self.cut_out(outputs, request, saved.credit_limit.saturating_sub(spent_so_far), work, &persist_key, &mut sub).await.map_err(|failure| {
                        MediaFailure::new(
                            append_submission_location(&sub, format!("Dreamina made the picture but could not remove its background. {}", failure.message)),
                            MEDIA_ALREADY_SUBMITTED,
                        )
                    })?;
                outputs = cut;
                credits = credits.map(|base| base + spent);
            }
            let promotions = if request.kind == "video" && outputs.len() == 1 { self.draft_promotions(request.model).await } else { None };
            if let (Some(resolutions), Some(output)) = (promotions, outputs.first_mut())
                && !sub.node_id.is_empty()
            {
                output.meta.insert("dreaminaDraft".into(), json!({ "projectId": sub.project_id, "nodeId": sub.node_id, "resolutions": resolutions }));
                keep_draft_node = true;
            }
        }
        let cleanup_nodes = cleanup_nodes_for(&sub, keep_draft_node);
        if managed {
            register_pending_cleanup(&persist_key, self.clone(), cleanup_nodes);
        } else {
            for (project, node) in cleanup_nodes {
                self.discard(&project, &node).await;
            }
            self.forget_submission(&persist_key).await;
        }
        Ok(GeneratedMedia { outputs, revised_prompt: None, usage: None, credits })
    }

    /// Reworks the one source (an image reference or a video clip): saves it as a node of its own, runs
    /// the rework on that node with the credit limit as the approved ceiling, follows it, downloads what it
    /// made and takes both nodes off the canvas. Dreamina names no price for a rework before it runs; the
    /// ceiling is what bounds it. A draft's promotion works on the draft's own node instead.
    async fn run_edit(self: &Arc<Self>, request: &DreaminaRequest<'_>, limit: i64, work: &Path) -> Result<GeneratedMedia, MediaFailure> {
        if request.model == EDIT_PROMOTE {
            return self.run_promotion(request, limit, work).await;
        }
        let edit = EDITS
            .iter()
            .find(|edit| edit.model == request.model && edit.kind == request.kind)
            .ok_or_else(|| MediaFailure::new(format!("Dreamina cannot rework a {} that way.", request.kind), "MEDIA_OPTION_UNSUPPORTED"))?;
        let source = match (request.kind, request.references.as_slice(), request.clips) {
            ("image", [image], []) => Source::Image(image),
            ("video", [], [clip]) if clip.kind == "video" => Source::Clip(clip),
            _ => return Err(MediaFailure::new(format!("A Dreamina rework takes exactly one {}.", request.kind), "MEDIA_TOO_MANY_REFERENCES")),
        };
        self.rework(edit, &source, request.options, request, limit, work).await
    }

    /// Runs the rework `edit` on `source` with `options` under the credit limit; the source is saved under
    /// the title of `request`'s prompt.
    async fn rework(
        self: &Arc<Self>,
        edit: &Edit,
        source: &Source<'_>,
        options: &Value,
        request: &DreaminaRequest<'_>,
        limit: i64,
        work: &Path,
    ) -> Result<GeneratedMedia, MediaFailure> {
        let (cancel, progress) = (request.cancel, request.progress);
        let contract = self.contract().await?;
        let offer = contract
            .offer(edit)
            .ok_or_else(|| MediaFailure::new(format!("The installed Dreamina CLI has no {} for a {}.", edit.step, edit.kind), "MEDIA_OPTION_UNSUPPORTED"))?;
        let flags = rework_flags(edit, offer, options).map_err(|message| MediaFailure::new(message, "MEDIA_OPTION_UNSUPPORTED"))?;
        let node = node_id();
        let at = node.as_str();
        let title = source_title(request.prompt);
        let title = title.as_str();
        let project = self.on_canvas(|project| async move { self.import(&project, at, source, title, cancel, work).await }).await?;
        if cancel.is_cancelled() {
            self.discard(&project, &node).await;
            return Err(canceled());
        }
        let submit = uuid::Uuid::new_v4().to_string();
        let duration_seconds = match source {
            Source::Clip(clip) if matches!(edit.model, EDIT_UPSCALE | EDIT_INTERPOLATE | EDIT_DEPTH) => {
                clip.asset.as_ref().and_then(|asset| asset["durationSeconds"].as_f64())
            }
            _ => None,
        };
        let managed = request.options.get(JOB_ID_OPTION).and_then(Value::as_str).is_some_and(|id| !id.is_empty());
        let persist_key = request.options.get(JOB_ID_OPTION).and_then(Value::as_str).filter(|id| !id.is_empty()).unwrap_or(&submit);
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
            background_made: false,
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
            vec![arg("node"), arg(edit.step), arg(edit.kind), format!("--project-id={project}"), format!("--node-id={node}")],
            flags,
            vec![format!("--submit-id={submit}"), format!("--credit-ceiling={limit}")],
        ]
        .concat();
        let run = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, None).await;
        let item = &run.data()["items"][0];
        let output = item["nodeId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
        if let Some(refused) = refusal(&run, item, "the rework", limit) {
            self.forget_submission(persist_key).await;
            clear_submitted(persist_key);
            self.discard(&project, &node).await;
            return Err(refused);
        }
        let credits = item["authorizedCredits"].as_i64().or_else(|| run.data()["totalMaxCredits"].as_i64());
        submission.output_node_id = output.clone();
        submission.credits = credits;
        let _ = self.record_submission(persist_key, &submission).await;
        let finished = match self.observe(&submit, &project, cancel, progress).await {
            Ok(finished) => finished,
            Err(failure) => {
                if !managed {
                    self.forget_submission(persist_key).await;
                }
                return Err(if cancel.is_cancelled() { already_submitted_at(&submission) } else { post_submit_failure(&submission, failure) });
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
        let mut outputs = match self.download_all(&project, &resources, duration_seconds, work).await {
            Ok(outputs) => outputs,
            Err(failure) => {
                if !managed {
                    self.forget_submission(persist_key).await;
                }
                return Err(post_submit_failure(&submission, failure));
            }
        };
        if let Some(output) = &output {
            self.record_charges(&project, output, &resources, &mut outputs).await;
        }
        let cleanup_nodes = cleanup_nodes_for(&submission, false);
        if managed {
            register_pending_cleanup(persist_key, self.clone(), cleanup_nodes);
        } else {
            for (project, node) in cleanup_nodes {
                self.discard(&project, &node).await;
            }
            self.forget_submission(persist_key).await;
        }
        Ok(GeneratedMedia { outputs, revised_prompt: None, usage: None, credits })
    }

    /// Renders a draft in full: the draft's node, kept on the canvas when it was made, is promoted to the
    /// chosen resolution with the credit limit as the approved ceiling. The draft stays, to be promoted
    /// again; the final video's node is taken off once it is read.
    async fn run_promotion(self: &Arc<Self>, request: &DreaminaRequest<'_>, limit: i64, work: &Path) -> Result<GeneratedMedia, MediaFailure> {
        let [clip] = request.clips else {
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
        let managed = request.options.get(JOB_ID_OPTION).and_then(Value::as_str).is_some_and(|id| !id.is_empty());
        let persist_key = request.options.get(JOB_ID_OPTION).and_then(Value::as_str).filter(|id| !id.is_empty()).unwrap_or(&submit);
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
            background_made: false,
        };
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
        if let Some(refused) = refusal(&run, data, "the promotion", limit) {
            self.forget_submission(persist_key).await;
            clear_submitted(persist_key);
            return Err(refused);
        }
        let credits = data["authorizedCredits"].as_i64().or_else(|| data["totalMaxCredits"].as_i64());
        let output = data["nodeId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
        submission.output_node_id = output.clone();
        submission.credits = credits;
        let _ = self.record_submission(persist_key, &submission).await;
        let finished = match self.observe(&submit, project, request.cancel, request.progress).await {
            Ok(finished) => finished,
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
        let outputs = match self.download_all(project, &resources, duration_seconds, work).await {
            Ok(outputs) => outputs,
            Err(failure) => {
                if !managed {
                    self.forget_submission(persist_key).await;
                }
                return Err(post_submit_failure(&submission, failure));
            }
        };
        let cleanup_nodes = cleanup_nodes_for(&submission, false);
        if managed {
            register_pending_cleanup(persist_key, self.clone(), cleanup_nodes);
        } else {
            for (project, node) in cleanup_nodes {
                self.discard(&project, &node).await;
            }
            self.forget_submission(persist_key).await;
        }
        Ok(GeneratedMedia { outputs, revised_prompt: None, usage: None, credits })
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
                let request = DreaminaRequest { kind, model, prompt, options, references: Vec::new(), clips: &[], cancel: &cancel, progress: &|_: f64| {} };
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
        let rows = self.models().await.map_err(|failure| {
            let code = failure.code.unwrap_or_else(|| "MEDIA_CATALOG_UNAVAILABLE".to_owned());
            MediaFailure::new(failure.message.unwrap_or_else(|| "The Dreamina model list is unavailable.".to_owned()), &code)
        })?;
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
    async fn placed(self: &Arc<Self>, node: &str, request: &DreaminaRequest<'_>, mode: &Value, flags: &[String], work: &Path) -> Result<String, MediaFailure> {
        self.placed_with(node, request, mode, flags, work, PlaceOptions::generation(), None).await
    }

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

    async fn run_node(self: &Arc<Self>, request: &DreaminaRequest<'_>, account_key: &str, limit: i64, work: &Path) -> Result<GeneratedMedia, MediaFailure> {
        let counts = request.counts();
        let (mode, flags) = self.plan(request.kind, request.model, counts, request.options).await?;
        let key = price_key(account_key, request.kind, request.model, &mode, &flags, counts, request.prompt);
        let node = node_id();
        let project = self.placed(&node, request, &mode, &flags, work).await?;
        let total = match self.quote(&project, &node, request.cancel, DEFAULT_PROCESS_TIMEOUT).await {
            Ok(total) => total,
            Err(failure) => {
                self.discard(&project, &node).await;
                return Err(failure);
            }
        };
        held(&self.prices).insert(key, (total, Instant::now()));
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
        let at = [format!("--project-id={project}"), format!("--node-id={node}")];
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
        let submit = uuid::Uuid::new_v4().to_string();
        let duration_seconds = (request.kind != "image").then(|| request.options["duration"].as_f64()).flatten();
        let managed = request.options.get(JOB_ID_OPTION).and_then(Value::as_str).is_some_and(|id| !id.is_empty());
        let persist_key = request.options.get(JOB_ID_OPTION).and_then(Value::as_str).filter(|id| !id.is_empty()).unwrap_or(&submit);
        let mut submission = DreaminaSubmission {
            kind: "node".to_owned(),
            submit_id: submit.clone(),
            project_id: project.clone(),
            node_id: node.clone(),
            output_node_id: None,
            credits: Some(total),
            duration_seconds,
            canvas_url: self.saved().await.canvas_url,
            cutouts: Vec::new(),
            background_made: request.kind == "image" && request.options["background"] == "transparent" && !cut_out,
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
        if let Some(refused) = refusal(&run, item, "the generation", limit) {
            self.forget_submission(persist_key).await;
            clear_submitted(persist_key);
            self.discard(&project, &node).await;
            return Err(refused);
        }
        let operation = match self.observe(&submit, &project, request.cancel, request.progress).await {
            Ok(operation) => operation,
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
        let mut outputs = match self.download_all(&project, &resources, duration_seconds, work).await {
            Ok(outputs) => outputs,
            Err(failure) => {
                if !managed {
                    self.forget_submission(persist_key).await;
                }
                return Err(post_submit_failure(&submission, failure));
            }
        };
        self.record_charges(&project, &node, &resources, &mut outputs).await;
        let mut credits = total;
        if cut_out {
            // Until every picture is cut out, the generation's node is what keeps them; only a cancel or post-submit error stops that.
            let (cut, spent) = match self.cut_out(outputs, request, limit.saturating_sub(total), work, persist_key, &mut submission).await {
                Ok(result) => result,
                Err(failure) => {
                    if !managed {
                        self.forget_submission(persist_key).await;
                    }
                    return Err(MediaFailure::new(
                        append_submission_location(&submission, format!("Dreamina made the picture but could not remove its background. {}", failure.message)),
                        MEDIA_ALREADY_SUBMITTED,
                    ));
                }
            };
            outputs = cut;
            credits += spent;
        }
        // A draft keeps its node, the one thing a promotion works on. The CLI promotes a node, not one of
        // its results, so only a draft that made one video can be promoted.
        let promotions = if request.kind == "video" && outputs.len() == 1 { self.draft_promotions(request.model).await } else { None };
        let mut keep_draft_node = false;
        if let (Some(resolutions), Some(output)) = (promotions, outputs.first_mut()) {
            output.meta.insert("dreaminaDraft".into(), json!({ "projectId": project, "nodeId": node, "resolutions": resolutions }));
            keep_draft_node = true;
        }
        let cleanup_nodes = cleanup_nodes_for(&submission, keep_draft_node);
        if managed {
            register_pending_cleanup(persist_key, self.clone(), cleanup_nodes);
        } else {
            for (project, node) in cleanup_nodes {
                self.discard(&project, &node).await;
            }
            self.forget_submission(persist_key).await;
        }
        Ok(GeneratedMedia { outputs, revised_prompt: None, usage: None, credits: Some(credits) })
    }

    /// Each picture cut out from its background under what remains of the per-run credit limit, and what the
    /// cutouts cost together. Each cutout's submission identity is persisted in `submission.cutouts` BEFORE
    /// invoking the CLI so a restart resumes it instead of charging a second cutout.
    async fn cut_out(
        self: &Arc<Self>,
        pictures: Vec<MediaOutput>,
        request: &DreaminaRequest<'_>,
        remaining_budget: i64,
        work: &Path,
        persist_key: &str,
        submission: &mut DreaminaSubmission,
    ) -> Result<(Vec<MediaOutput>, i64), MediaFailure> {
        let edit = EDITS.iter().find(|edit| edit.model == EDIT_CUTOUT).expect("the cutout is a rework");
        let mut cut = Vec::with_capacity(pictures.len());
        let mut spent = 0;
        let mut remaining = remaining_budget;
        let mut stopped = false;
        for (index, picture) in pictures.into_iter().enumerate() {
            let cutout_work = work.join(format!("cutout-{index}"));
            if let Some(existing_pos) = submission.cutouts.iter().position(|c| c.index == index) {
                let existing = submission.cutouts[existing_pos].clone();
                if existing.failed {
                    stopped = true;
                    cut.push(picture);
                    continue;
                }
                let finished = match self.observe(&existing.submit_id, &existing.project_id, request.cancel, request.progress).await {
                    Ok(finished) => finished,
                    Err(_) if request.cancel.is_cancelled() => return Err(already_submitted_at(submission)),
                    Err(failure) => return Err(post_submit_failure(submission, failure)),
                };
                let resources = match succeeded(&finished) {
                    Ok(resources) => resources,
                    Err(failure) => {
                        let state = finished["state"].as_str().unwrap_or("").to_ascii_lowercase();
                        if matches!(state.as_str(), "failed" | "canceled" | "cancelled" | "rejected") {
                            if !existing.node_id.is_empty() {
                                self.discard(&existing.project_id, &existing.node_id).await;
                            }
                            if let Some(output) = existing.output_node_id.as_deref().filter(|id| !id.is_empty()) {
                                self.discard(&existing.project_id, output).await;
                            }
                            if let Some(entry) = submission.cutouts.get_mut(existing_pos) {
                                entry.failed = true;
                                entry.node_id.clear();
                                entry.output_node_id = None;
                            }
                            let _ = self.record_submission(persist_key, submission).await;
                            mixdog_rt::node_console_error!("[media] dreamina cutout stopped; the pictures left stay as made: {}", failure.message);
                            stopped = true;
                            cut.push(picture);
                            continue;
                        }
                        return Err(post_submit_failure(submission, failure));
                    }
                };
                let mut downloaded = match self.download_all(&existing.project_id, &resources, None, &cutout_work).await {
                    Ok(outputs) => outputs,
                    Err(failure) => return Err(post_submit_failure(submission, failure)),
                };
                if let Some(output_node) = existing.output_node_id.as_deref().filter(|id| !id.is_empty()) {
                    self.record_charges(&existing.project_id, output_node, &resources, &mut downloaded).await;
                }
                let Some(mut output) = downloaded.into_iter().next() else {
                    stopped = true;
                    cut.push(picture);
                    continue;
                };
                let charge = existing.credits.or_else(|| output.meta.get("credits").and_then(Value::as_i64)).unwrap_or(remaining).max(0);
                spent += charge;
                remaining = remaining.saturating_sub(charge);
                match (picture.meta.get("credits").and_then(Value::as_i64), output.meta.get("credits").and_then(Value::as_i64)) {
                    (Some(own), Some(cutout)) => output.meta.insert("credits".into(), json!(own + cutout)),
                    _ => output.meta.shift_remove("credits"),
                };
                cut.push(output);
                continue;
            }
            if stopped || remaining <= 0 {
                cut.push(picture);
                continue;
            }
            let cutout_node = node_id();
            let at = cutout_node.as_str();
            let title = source_title(request.prompt);
            let title = title.as_str();
            let source = Source::Made(&picture);
            let source_ref = &source;
            let cutout_work_ref = cutout_work.as_path();
            let cutout_project =
                match self.on_canvas(|project| async move { self.import(&project, at, source_ref, title, request.cancel, cutout_work_ref).await }).await {
                    Ok(project) => project,
                    Err(failure) if request.cancel.is_cancelled() => return Err(failure),
                    Err(failure) => {
                        mixdog_rt::node_console_error!("[media] dreamina cutout stopped; the pictures left stay as made: {}", failure.message);
                        stopped = true;
                        cut.push(picture);
                        continue;
                    }
                };
            if request.cancel.is_cancelled() {
                self.discard(&cutout_project, &cutout_node).await;
                return Err(canceled());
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
                return Err(canceled());
            }
            let args = vec![
                arg("node"),
                arg(edit.step),
                arg(edit.kind),
                format!("--project-id={cutout_project}"),
                format!("--node-id={cutout_node}"),
                format!("--submit-id={cutout_submit}"),
                format!("--credit-ceiling={remaining}"),
            ];
            let run = self.cli.run(args, DEFAULT_PROCESS_TIMEOUT, None).await;
            let item = &run.data()["items"][0];
            let output_node = item["nodeId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
            if let Some(refused) = refusal(&run, item, "the rework", remaining) {
                submission.cutouts.pop();
                let _ = self.record_submission(persist_key, submission).await;
                self.discard(&cutout_project, &cutout_node).await;
                mixdog_rt::node_console_error!("[media] dreamina cutout stopped; the pictures left stay as made: {}", refused.message);
                stopped = true;
                cut.push(picture);
                continue;
            }
            let cutout_credits = item["authorizedCredits"].as_i64().or_else(|| run.data()["totalMaxCredits"].as_i64());
            if let Some(entry) = submission.cutouts.last_mut() {
                entry.output_node_id = output_node.clone();
                entry.credits = cutout_credits;
            }
            let _ = self.record_submission(persist_key, submission).await;
            let finished = match self.observe(&cutout_submit, &cutout_project, request.cancel, request.progress).await {
                Ok(finished) => finished,
                Err(_) if request.cancel.is_cancelled() => return Err(already_submitted_at(submission)),
                Err(failure) => return Err(post_submit_failure(submission, failure)),
            };
            let resources = match succeeded(&finished) {
                Ok(resources) => resources,
                Err(failure) => {
                    let state = finished["state"].as_str().unwrap_or("").to_ascii_lowercase();
                    if matches!(state.as_str(), "failed" | "canceled" | "cancelled" | "rejected") {
                        self.discard(&cutout_project, &cutout_node).await;
                        if let Some(output) = output_node.as_deref() {
                            self.discard(&cutout_project, output).await;
                        }
                        if let Some(entry) = submission.cutouts.last_mut() {
                            entry.failed = true;
                            entry.node_id.clear();
                            entry.output_node_id = None;
                        }
                        let _ = self.record_submission(persist_key, submission).await;
                        mixdog_rt::node_console_error!("[media] dreamina cutout stopped; the pictures left stay as made: {}", failure.message);
                        stopped = true;
                        cut.push(picture);
                        continue;
                    }
                    return Err(post_submit_failure(submission, failure));
                }
            };
            let mut downloaded = match self.download_all(&cutout_project, &resources, None, &cutout_work).await {
                Ok(outputs) => outputs,
                Err(failure) => return Err(post_submit_failure(submission, failure)),
            };
            if let Some(output) = output_node.as_deref() {
                self.record_charges(&cutout_project, output, &resources, &mut downloaded).await;
            }
            let Some(mut output) = downloaded.into_iter().next() else {
                stopped = true;
                cut.push(picture);
                continue;
            };
            let charge = cutout_credits.or_else(|| output.meta.get("credits").and_then(Value::as_i64)).unwrap_or(remaining).max(0);
            spent += charge;
            remaining = remaining.saturating_sub(charge);
            match (picture.meta.get("credits").and_then(Value::as_i64), output.meta.get("credits").and_then(Value::as_i64)) {
                (Some(own), Some(cutout)) => output.meta.insert("credits".into(), json!(own + cutout)),
                _ => output.meta.shift_remove("credits"),
            };
            cut.push(output);
        }
        Ok((cut, spent))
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

    /// Every result in its own folder of `work`.
    async fn download_all(&self, project: &str, resources: &[String], duration_seconds: Option<f64>, work: &Path) -> Result<Vec<MediaOutput>, MediaFailure> {
        let mut outputs = Vec::with_capacity(resources.len());
        for (index, resource) in resources.iter().enumerate() {
            let (bytes, mime) = self.download(project, resource, &work.join(index.to_string())).await?;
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

    /// Waits for a paid submission to end, window after window, forwarding any progress reported by the
    /// provider. Canceling here stops waiting without claiming the paid run itself was canceled.
    async fn observe(&self, submit: &str, project: &str, cancel: &CancellationToken, progress: &(dyn Fn(f64) + Send + Sync)) -> Result<Value, MediaFailure> {
        loop {
            let args = vec![arg("operation"), arg("wait"), arg(submit), format!("--project-id={project}"), format!("--timeout={OBSERVE_WAIT_WINDOW}")];
            let reply = self.cli.run(args, OBSERVE_WAIT_PROCESS_TIMEOUT, Some(cancel.clone())).await;
            if cancel.is_cancelled() {
                return Err(already_submitted());
            }
            if let Some(reported) = operation_progress(&reply) {
                progress(reported);
            }
            if reply.ok() {
                return Ok(reply.data().clone());
            }
            if reply.exit != EXIT_INCOMPLETE && !reply.timed_out {
                return Err(step_failure("follow the generation", &reply));
            }
        }
    }

    async fn download(&self, project: &str, resource: &str, work: &Path) -> Result<(Vec<u8>, String), MediaFailure> {
        let folder = work.join("result");
        let created = folder.clone();
        on_disk(self.io, move |lane| mixdog_fsio::create_dir_all(lane, &created))
            .await
            .map_err(|error| MediaFailure::new(format!("The Dreamina result could not be received: {error}"), "MEDIA_UPSTREAM_FAILED"))?;
        let args = vec![arg("resource"), arg("download"), arg(resource), format!("--project-id={project}"), format!("--output={}", folder.display())];
        let reply = self.cli.run(args, TRANSFER_TIMEOUT, None).await;
        let reported = PathBuf::from(reply.data()["path"].as_str().unwrap_or_default());
        if !reply.ok() || reported.as_os_str().is_empty() {
            return Err(step_failure("download the result", &reply));
        }
        let mime = result_mime(reply.data()["contentType"].as_str().unwrap_or_default(), &reported);
        let bytes = read_result_bounded(self.io, folder, reported, MAX_GENERATED_MEDIA_BYTES).await?;
        Ok((bytes, mime))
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
        ReadOutcome::OutsideDir => Err(MediaFailure::new("Dreamina reported a result path outside the run's result directory.", "MEDIA_UPSTREAM_FAILED")),
        ReadOutcome::TooLarge => {
            Err(MediaFailure::new("Dreamina result exceeds the media size limit, so it is kept on the Dreamina canvas.", "MEDIA_RESULT_TOO_LARGE"))
        }
    }
}
