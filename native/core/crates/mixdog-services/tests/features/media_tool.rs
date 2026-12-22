//! The model-facing media tool over a scripted media graph: what each action answers, how a lane, a model and the options are
//! chosen and refused, what is started, and what is copied where.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::tool::{BackgroundAsk, CallBackground, CallOptions, SurfaceKind, ToolPart};
use mixdog_protocol::ThreadId;
use mixdog_services::media::MediaFailure;
use mixdog_services::media::tool::{GalleryCall, MediaGraph, MediaToolService};
use mixdog_tools::orch::service::{ServiceCall, ToolService};
use mixdog_tools::orch::util::PortError;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Graph {
    lanes: Mutex<Vec<Value>>,
    lanes_asked: Mutex<Vec<Option<(String, String)>>>,
    jobs: Mutex<HashMap<String, Vec<Value>>>,
    started: Mutex<Vec<Value>>,
    job_started: tokio::sync::Notify,
    start_answer: Mutex<Option<Result<Value, MediaFailure>>>,
    /// How long a start takes before it answers, on the runtime's clock.
    start_takes: Mutex<Option<Duration>>,
    canceled: Mutex<Vec<String>>,
    cancel_answer: Mutex<Option<Value>>,
    original: Mutex<Option<PathBuf>>,
    assets: Mutex<HashMap<String, Value>>,
    remembered: Mutex<HashMap<String, Value>>,
    pins: Mutex<HashMap<String, Value>>,
    account_provider: Mutex<String>,
    /// Job id -> how many times `get` has been asked: the n-th ask answers the n-th snapshot, the last one stays.
    asked: Mutex<HashMap<String, usize>>,
    priced: Mutex<Vec<Value>>,
    table: Mutex<Vec<Value>>,
    page: Mutex<Value>,
    boards: Mutex<Vec<Value>>,
    gallery_calls: Mutex<Vec<GalleryCall>>,
    dreamina: Mutex<Option<Value>>,
}

#[async_trait]
impl MediaGraph for Graph {
    async fn lanes(&self, account: Option<(&str, &str)>) -> Result<Vec<Value>, String> {
        self.lanes_asked.lock().unwrap().push(account.map(|(p, a)| (p.to_owned(), a.to_owned())));
        Ok(self.lanes.lock().unwrap().clone())
    }
    fn account_provider(&self, _: &str) -> String {
        self.account_provider.lock().unwrap().clone()
    }
    async fn start(&self, input: &Value) -> Result<Value, MediaFailure> {
        let takes = *self.start_takes.lock().unwrap();
        if let Some(takes) = takes {
            mixdog_rt::time::sleep(takes).await;
        }
        self.started.lock().unwrap().push(input.clone());
        self.job_started.notify_one();
        self.start_answer
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| Ok(json!({"id": "j1", "status": "running", "kind": input["kind"], "lane": input["lane"], "model": input["model"]})))
    }
    fn get(&self, id: &str) -> Option<Value> {
        let jobs = self.jobs.lock().unwrap();
        let snapshots = jobs.get(id)?;
        let mut asked = self.asked.lock().unwrap();
        let n = asked.entry(id.to_owned()).or_insert(0);
        let snapshot = snapshots[(*n).min(snapshots.len() - 1)].clone();
        *n += 1;
        Some(snapshot)
    }
    async fn cancel(&self, id: &str) -> Value {
        self.cancel_now(id)
    }
    fn cancel_now(&self, id: &str) -> Value {
        self.canceled.lock().unwrap().push(id.to_owned());
        self.cancel_answer.lock().unwrap().take().unwrap_or_else(|| json!({"id": id, "canceled": true}))
    }
    async fn original_path(&self, _: &str) -> Option<PathBuf> {
        self.original.lock().unwrap().clone()
    }
    async fn remembered(&self, kind: &str) -> Option<Value> {
        self.remembered.lock().unwrap().get(kind).cloned()
    }
    async fn pin(&self, kind: &str) -> Option<Value> {
        self.pins.lock().unwrap().get(kind).cloned()
    }
    async fn asset_for(&self, id: &str) -> Option<Value> {
        self.assets
            .lock()
            .unwrap()
            .values()
            .find(|a| a.get("jobId").and_then(Value::as_str) == Some(id) || a.get("id").and_then(Value::as_str) == Some(id))
            .cloned()
    }
    async fn job_assets(&self, job: &str) -> Vec<Value> {
        let mut made: Vec<Value> = self.assets.lock().unwrap().values().filter(|a| a.get("jobId").and_then(Value::as_str) == Some(job)).cloned().collect();
        made.sort_by_key(|a| a.get("outputIndex").and_then(Value::as_u64).unwrap_or(0));
        made
    }
    async fn price(&self, input: &Value) -> Result<Value, MediaFailure> {
        self.priced.lock().unwrap().push(input.clone());
        Ok(json!({"credits": 85}))
    }
    fn jobs(&self) -> Vec<Value> {
        self.table.lock().unwrap().clone()
    }
    async fn gallery(&self, call: GalleryCall) -> Result<Value, String> {
        self.gallery_calls.lock().unwrap().push(call.clone());
        Ok(match call {
            GalleryCall::Assets { .. } => self.page.lock().unwrap().clone(),
            GalleryCall::Delete(ids) => json!({"ids": ids}),
            GalleryCall::Boards { limit, offset } => {
                let all = self.boards.lock().unwrap();
                let start = offset.filter(|v| v.is_finite()).map_or(0, |v| v.trunc().max(0.0) as usize);
                let count = limit.filter(|v| v.is_finite() && *v != 0.0).map_or(60, |v| v.trunc().clamp(1.0, 200.0) as usize);
                let page: Vec<Value> = all.iter().skip(start).take(count).cloned().collect();
                json!({"total": all.len(), "boards": page})
            }
            GalleryCall::CreateBoard(name) => json!({"id": "b-new", "name": name, "createdAt": 3}),
            GalleryCall::RenameBoard { id, name } => json!({"id": id, "name": name, "createdAt": 1}),
            GalleryCall::DeleteBoard(id) => json!({"id": id, "removed": true}),
            GalleryCall::SetBoard { ids, board } => json!({"ids": ids, "boardId": board.unwrap_or_default()}),
        })
    }
    async fn dreamina(&self) -> Option<Value> {
        self.dreamina.lock().unwrap().clone()
    }
}

fn lanes() -> Vec<Value> {
    vec![
        json!({"id": "openai-oauth", "label": "OpenAI Images", "authType": "oauth", "authenticated": true, "kinds": ["image"],
            "image": {"defaultModel": "gpt-image-2", "models": [{"id": "gpt-image-2", "label": "GPT Image 2", "description": "ChatGPT engine", "controls": {"maxReferences": 5, "background": ["auto", "transparent", "opaque"]}}]}, "video": null}),
        json!({"id": "xai", "label": "Grok Imagine", "authType": "api-key", "authenticated": true, "kinds": ["image", "video"],
            "image": {"defaultModel": "grok-imagine-image", "models": [{"id": "grok-imagine-image", "label": "Grok Imagine Image", "controls": {"aspectRatio": ["auto", "16:9", "1:1"], "resolution": ["1k", "2k"], "maxReferences": 5}}]},
            "video": {"defaultModel": "grok-imagine-video", "models": [{"id": "grok-imagine-video", "label": "Grok Imagine Video", "controls": {"aspectRatio": ["auto", "16:9"], "resolution": ["480p", "720p"], "durationRange": [1, 15], "maxReferences": 0}}]}}),
        json!({"id": "gemini", "label": "Google Gemini", "authType": "api-key", "authenticated": false, "kinds": [], "image": null, "video": null}),
    ]
}

struct Rig {
    graph: Arc<Graph>,
    service: MediaToolService,
    dir: tempfile::TempDir,
}

fn rig() -> Rig {
    let graph = Arc::new(Graph::default());
    *graph.lanes.lock().unwrap() = lanes();
    {
        let mut remembered = graph.remembered.lock().unwrap();
        remembered.insert("image".into(), json!({"lane": "openai-oauth", "model": "gpt-image-2"}));
        remembered.insert("video".into(), json!({"lane": "xai", "model": "grok-imagine-video"}));
    }
    let service = MediaToolService::new(graph.clone(), mixdog_rt::testing::tokens().durability_io, Arc::new(|session| format!("source-of-{session}")))
        .with_timing(Arc::new(|| 1_000_000), Duration::from_millis(1));
    Rig { graph, service, dir: tempfile::tempdir().unwrap() }
}

impl Rig {
    async fn run(&self, args: Value) -> (Value, bool) {
        self.run_cancelable(args, &CancellationToken::new()).await
    }

    async fn run_cancelable(&self, args: Value, cancel: &CancellationToken) -> (Value, bool) {
        let envelope = self.service.execute(&args, self.dir.path(), "sess_1", cancel).await;
        let text = envelope["content"][0]["text"].as_str().unwrap().to_owned();
        (serde_json::from_str(&text).unwrap(), envelope["isError"] == json!(true))
    }

    fn job(&self, id: &str, snapshots: Vec<Value>) {
        self.graph.jobs.lock().unwrap().insert(id.to_owned(), snapshots);
    }

    fn source_file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.path().join("source").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn started(&self) -> Vec<Value> {
        self.graph.started.lock().unwrap().clone()
    }
}

async fn failed(r: &Rig, args: Value) -> Value {
    let (body, is_error) = r.run(args).await;
    assert!(is_error, "{body}");
    assert_eq!(body["ok"], false);
    body
}

// ---- list ----

#[tokio::test]
async fn listing_without_a_kind_shows_the_signed_in_lanes_with_their_default_models_and_names_the_rest() {
    let r = rig();
    let (body, is_error) = r.run(json!({"action": "list"})).await;
    assert!(!is_error);
    assert_eq!(
        body,
        json!({"ok": true, "lanes": [
            {"id": "openai-oauth", "label": "OpenAI Images", "authType": "oauth", "kinds": ["image"], "image": "gpt-image-2"},
            {"id": "xai", "label": "Grok Imagine", "authType": "api-key", "kinds": ["image", "video"], "image": "grok-imagine-image", "video": "grok-imagine-video"},
        ], "signedOut": ["gemini"]})
    );
}

#[tokio::test]
async fn listing_a_kind_names_each_lanes_models_and_what_a_generate_without_a_lane_would_use() {
    let r = rig();
    r.graph.remembered.lock().unwrap().clear();
    let (unset, _) = r.run(json!({"action": "list", "kind": "image"})).await;
    assert!(unset.get("default").is_none(), "with no pin and no last-used model, list must not fabricate a default: {unset}");
    assert_eq!(unset["lanes"].as_array().map(Vec::len), Some(2));

    r.graph.remembered.lock().unwrap().insert("image".into(), json!({"lane": "xai", "model": "grok-imagine-image"}));
    let (body, _) = r.run(json!({"action": "list", "kind": "image"})).await;
    assert_eq!(
        body,
        json!({"ok": true, "kind": "image", "lanes": [
            {"id": "openai-oauth", "label": "OpenAI Images", "defaultModel": "gpt-image-2", "models": ["gpt-image-2"]},
            {"id": "xai", "label": "Grok Imagine", "defaultModel": "grok-imagine-image", "models": ["grok-imagine-image"]},
        ], "default": {
            "lane": "xai",
            "model": "grok-imagine-image",
            "laneSource": "remembered",
            "controls": {"aspectRatio": ["auto", "16:9", "1:1"], "resolution": ["1k", "2k"], "maxReferences": 5}
        }, "signedOut": ["gemini"]})
    );
    assert!(body.get("remembered").is_none());
    r.graph.pins.lock().unwrap().insert("image".into(), json!({"lane": "openai-oauth"}));
    let (pinned, _) = r.run(json!({"action": "list", "kind": "image"})).await;
    assert_eq!(
        pinned["default"],
        json!({
            "lane": "openai-oauth",
            "model": "gpt-image-2",
            "laneSource": "pinned",
            "controls": {"maxReferences": 5, "background": ["auto", "transparent", "opaque"]},
            "description": "ChatGPT engine"
        }),
        "a pin outranks the remembered choice and reports laneSource: pinned with its controls"
    );
    assert!(pinned.get("remembered").is_none());
    let (video, _) = r.run(json!({"action": "list", "kind": "video"})).await;
    assert_eq!(video["lanes"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        (video["default"]["lane"].as_str(), video["default"]["laneSource"].as_str()),
        (Some("xai"), Some("only")),
        "when only one signed-in lane supports video, list reports it as laneSource: only"
    );
    r.graph.remembered.lock().unwrap().insert("video".into(), json!({"lane": "xai", "model": "grok-imagine-video"}));
    let (video_set, _) = r.run(json!({"action": "list", "kind": "video"})).await;
    assert_eq!(video_set["default"]["lane"], "xai");
    assert_eq!(video_set["default"]["laneSource"], "remembered");
    assert_eq!(video_set["default"]["controls"]["durationRange"], json!([1, 15]));
    let bad = failed(&r, json!({"action": "list", "kind": "3d"})).await;
    assert_eq!(bad["error"], "kind must be one of image, video, audio");
}

#[tokio::test]
async fn listing_a_model_shows_its_controls_on_every_lane_that_has_it_or_says_what_is_available() {
    let r = rig();
    let (body, _) = r.run(json!({"action": "list", "kind": "image", "model": "grok-imagine-image"})).await;
    assert_eq!(body["models"][0]["lane"], "xai");
    assert_eq!(body["models"][0]["controls"]["resolution"], json!(["1k", "2k"]));
    let (described, _) = r.run(json!({"action": "list", "kind": "image", "model": "gpt-image-2"})).await;
    assert_eq!(described["models"][0]["description"], "ChatGPT engine");
    let missing = failed(&r, json!({"action": "list", "kind": "image", "model": "nope"})).await;
    assert_eq!(missing["error"], "model \"nope\" is not available for image on a signed-in lane");
    assert_eq!(missing["available"], json!(["openai-oauth/gpt-image-2", "xai/grok-imagine-image"]));
}

#[tokio::test]
async fn a_lane_whose_catalog_failed_or_fell_back_is_reported_beside_the_list() {
    let r = rig();
    {
        let mut all = r.graph.lanes.lock().unwrap();
        all[2]["catalogError"] = json!("Google Gemini (API key): Authentication failed.");
        all[2]["catalogErrorCode"] = json!("MEDIA_AUTH_REJECTED");
        all[1]["catalogWarning"] = json!("Using the last successful model catalog.");
    }
    let (body, _) = r.run(json!({"action": "list"})).await;
    assert_eq!(body["catalogErrors"], json!([{"lane": "gemini", "error": "Google Gemini (API key): Authentication failed.", "code": "MEDIA_AUTH_REJECTED"}]));
    assert_eq!(body["catalogWarnings"], json!([{"lane": "xai", "warning": "Using the last successful model catalog."}]));
}

// ---- generate: what is asked for, what is refused ----

#[tokio::test]
async fn a_generate_names_its_kind_and_prompt_or_is_refused() {
    let r = rig();
    assert_eq!(failed(&r, json!({"action": "generate"})).await["error"], "generate requires kind: image | video | audio");
    assert_eq!(
        failed(&r, json!({"action": "generate", "kind": "image", "prompt": "  "})).await["error"],
        "generate requires prompt: the subject, the treatment, the mood, the framing, and what must not appear"
    );
    assert_eq!(
        failed(&r, json!({"action": "zap"})).await["error"],
        "Unsupported media action \"zap\"; use list, generate, price, status, cancel, jobs, assets, delete_assets, boards, create_board, rename_board, delete_board, set_board, dreamina"
    );
    assert!(r.started().is_empty());
}

#[tokio::test]
async fn a_generate_runs_the_job_waits_for_it_and_copies_the_asset_to_the_path_with_its_extension() {
    let r = rig();
    *r.graph.original.lock().unwrap() = Some(r.source_file("a.png", b"PNGDATA"));
    r.job(
        "j1",
        vec![
            json!({"id": "j1", "status": "queued", "startedAt": null}),
            json!({"id": "j1", "status": "running"}),
            json!({"id": "j1", "status": "done", "assetId": "asset-1", "startedAt": 1_000_000, "endedAt": 1_004_000}),
        ],
    );
    let (body, is_error) = r.run(json!({"action": " Generate ", "kind": "image", "prompt": "a lamp", "path": "out/lamp"})).await;
    assert!(!is_error, "{body}");
    let output = r.dir.path().join("out").join("lamp.png");
    assert_eq!(std::fs::read(&output).unwrap(), b"PNGDATA");
    assert_eq!(body["output"], output.to_string_lossy().as_ref());
    assert_eq!(
        (
            body["lane"].clone(),
            body["model"].clone(),
            body["laneSource"].clone(),
            body["assetId"].clone(),
            body["elapsedMs"].clone(),
            body["referenceCount"].clone()
        ),
        (json!("openai-oauth"), json!("gpt-image-2"), json!("remembered"), json!("asset-1"), json!(4000), json!(0))
    );
    assert_eq!(body["options"], json!({}));
    assert_eq!(
        r.started(),
        vec![
            json!({"lane": "openai-oauth", "kind": "image", "model": "gpt-image-2", "prompt": "a lamp", "options": {}, "references": [], "sessionId": "sess_1", "sourceType": "source-of-sess_1", "recordLastUsed": true})
        ]
    );
}

#[tokio::test]
async fn a_mismatched_extension_is_replaced_with_the_real_format_and_mime_is_returned() {
    let r = rig();
    *r.graph.original.lock().unwrap() = Some(r.source_file("a.jpg", b"\xFF\xD8\xFF\xE0\x00\x10JFIF"));
    r.job("j1", vec![json!({"id": "j1", "status": "done", "assetId": "a"})]);
    let (body, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "x.png"})).await;
    assert!(!is_error, "{body}");
    let jpg = r.dir.path().join("x.jpg");
    assert!(jpg.exists(), "{body}");
    assert!(!r.dir.path().join("x.png").exists());
    assert_eq!(body["output"], jpg.to_string_lossy().as_ref());
    assert_eq!(body["mime"], "image/jpeg");

    let (jpeg_kept, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "photo.jpeg"})).await;
    assert!(!is_error, "{jpeg_kept}");
    assert_eq!(jpeg_kept["output"], r.dir.path().join("photo.jpeg").to_string_lossy().as_ref());
    assert_eq!(jpeg_kept["mime"], "image/jpeg");

    *r.graph.original.lock().unwrap() = Some(r.source_file("b.webp", b"RIFF\x00\x00\x00\x00WEBP"));
    let (webp, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "y.png"})).await;
    assert!(!is_error, "{webp}");
    assert_eq!(webp["output"], r.dir.path().join("y.webp").to_string_lossy().as_ref());
    assert_eq!(webp["mime"], "image/webp");
}

#[tokio::test]
async fn without_waiting_a_generate_returns_the_job_and_how_to_poll_it() {
    let r = rig();
    let (body, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "out/pic", "wait": false})).await;
    assert!(!is_error);
    assert_eq!((body["job"].as_str(), body["status"].as_str(), body["lane"].as_str()), (Some("j1"), Some("running"), Some("openai-oauth")));
    assert_eq!(body["nextAction"], "Poll media status job:j1 path:out/pic; the file is written when status is done.");
    assert!(!r.dir.path().join("out").exists(), "nothing is written before the job is done");
}

#[tokio::test]
async fn without_a_path_the_result_stays_in_the_gallery_and_nothing_is_written() {
    let r = rig();
    let (polled, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "wait": false})).await;
    assert!(!is_error, "{polled}");
    assert_eq!(polled["nextAction"], "Poll media status job:j1; the result joins the Studio gallery when status is done (pass path to write it).");
    r.job("j1", vec![json!({"id": "j1", "status": "done", "assetId": "a1"})]);
    let (body, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p"})).await;
    assert!(!is_error, "{body}");
    assert_eq!((body["assetId"].clone(), body["status"].clone()), (json!("a1"), json!("done")), "a finished run says so without a file");
    assert!(body.get("output").is_none(), "{body}");
    assert!(std::fs::read_dir(r.dir.path()).unwrap().next().is_none(), "nothing is written in the project");
}

#[tokio::test]
async fn a_job_that_fails_is_an_error_naming_the_job() {
    let r = rig();
    r.job("j1", vec![json!({"id": "j1", "status": "failed", "error": "upstream said no"})]);
    let error = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    assert_eq!((error["error"].as_str(), error["job"].as_str()), (Some("generation failed on openai-oauth/gpt-image-2: upstream said no"), Some("j1")));
    r.job("j1", vec![json!({"id": "j1", "status": "cancelled"})]);
    assert_eq!(
        failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await["error"],
        "generation failed on openai-oauth/gpt-image-2: cancelled"
    );
}

/// The tool on a graph that answers on the runtime's clock, its own wall clock standing still.
fn timed(r: &Rig) -> MediaToolService {
    MediaToolService::new(r.graph.clone(), mixdog_rt::testing::tokens().durability_io, Arc::new(|_| String::new()))
        .with_timing(Arc::new(|| 1_000_000), Duration::from_secs(1))
}

#[tokio::test(start_paused = true)]
async fn a_wait_deadline_returns_running_with_next_action_and_not_an_error() {
    let r = rig();
    r.job("j1", vec![json!({"id": "j1", "status": "running"})]);
    let envelope = timed(&r)
        .execute(&json!({"action": "generate", "kind": "image", "prompt": "p", "path": "out/pic"}), r.dir.path(), "s", &CancellationToken::new())
        .await;
    assert_ne!(envelope["isError"], json!(true), "{envelope}");
    let body: Value = serde_json::from_str(envelope["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!((body["ok"].clone(), body["status"].clone(), body["job"].clone()), (json!(true), json!("running"), json!("j1")));
    let next = body["nextAction"].as_str().unwrap();
    assert!(next.contains("job:j1") && next.contains("path:out/pic"), "{next}");
    assert!(r.graph.canceled.lock().unwrap().is_empty(), "deadline must not cancel the running job");
}

#[tokio::test(start_paused = true)]
async fn a_generate_call_answers_with_its_job_within_its_bound_counted_from_the_call() {
    let r = rig();
    r.job("j1", vec![json!({"id": "j1", "status": "running"})]);
    *r.graph.start_takes.lock().unwrap() = Some(Duration::from_secs(170));
    let began = mixdog_rt::time::Instant::now();
    let (tool, cancel) = (timed(&r), CancellationToken::new());
    let request = json!({"action": "generate", "kind": "image", "prompt": "p"});
    let call = tool.execute(&request, r.dir.path(), "s", &cancel);
    let envelope = mixdog_rt::time::timeout(Duration::from_secs(3600), call).await.expect("the call answers although the wall clock stands still");
    let body: Value = serde_json::from_str(envelope["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!((body["ok"].clone(), body["status"].clone(), body["job"].clone()), (json!(true), json!("running"), json!("j1")), "{body}");
    assert!(began.elapsed() <= Duration::from_secs(181), "the start's 170s count against the 180s bound: {:?}", began.elapsed());
}

#[tokio::test(start_paused = true)]
async fn a_generate_call_whose_start_never_answers_ends_within_its_bound() {
    let r = rig();
    *r.graph.start_takes.lock().unwrap() = Some(Duration::from_secs(365 * 24 * 3600));
    let began = mixdog_rt::time::Instant::now();
    let (tool, cancel) = (timed(&r), CancellationToken::new());
    let request = json!({"action": "generate", "kind": "image", "prompt": "p"});
    let call = tool.execute(&request, r.dir.path(), "s", &cancel);
    let envelope = mixdog_rt::time::timeout(Duration::from_secs(3600), call).await.expect("the call ends");
    assert_eq!(envelope["isError"], json!(true), "{envelope}");
    let body: Value = serde_json::from_str(envelope["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["code"], "MEDIA_TIMEOUT", "{body}");
    assert!(began.elapsed() <= Duration::from_secs(180), "{:?}", began.elapsed());
    assert!(r.started().is_empty(), "nothing was started");
}

// ---- generate: on in the background ----

/// A call as the turn's tool makes it in `session` with its way to the background: the reply, the task whose end it told, and
/// whether it failed.
async fn answer(tool: &MediaToolService, r: &Rig, session: &str, args: Value, background: &CallBackground) -> (Value, Option<Value>, bool) {
    let cwd = AbsPath::new(r.dir.path().to_path_buf()).unwrap();
    let (thread, cancel) = (ThreadId::from(session), CancellationToken::new());
    let call = ServiceCall { thread: &thread, surface: SurfaceKind::Lead, cwd: &cwd, args: &args, cancel: &cancel };
    let options = CallOptions { background: Some(background.clone()), ..CallOptions::default() };
    match tool.answer(call, &options).await {
        Ok(output) => {
            let [ToolPart::Text(text)] = output.parts.as_slice() else { panic!("one text") };
            (serde_json::from_str(text).unwrap(), output.meta, false)
        }
        Err(PortError::Failed { message, .. }) => (serde_json::from_str(&message).unwrap(), None, true),
        Err(other) => panic!("{other:?}"),
    }
}

/// A graph whose job `j1` runs until a test says how it ended, and whose saved picture is a PNG.
fn running_job() -> Rig {
    let r = rig();
    *r.graph.original.lock().unwrap() = Some(r.source_file("a.png", b"PNGDATA"));
    r.job("j1", vec![json!({"id": "j1", "status": "running", "kind": "image"})]);
    r
}

fn end(r: &Rig, status: &str) {
    r.job("j1", vec![json!({"id": "j1", "status": status, "kind": "image", "assetId": (status == "done").then_some("a1"), "error": "upstream said no"})]);
}

fn draw(extra: Value) -> Value {
    let mut args = json!({"action": "generate", "kind": "image", "prompt": "p", "path": "out/pic"});
    args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    args
}

/// Hours later the call still answers with what it would have in the foreground, its file written.
#[tokio::test(start_paused = true)]
async fn a_generation_past_its_wait_asks_for_the_background_and_runs_on() {
    for (extra, asks, after) in [(json!({}), BackgroundAsk::WaitOver, 180), (json!({"wait": false}), BackgroundAsk::AtOnce, 0)] {
        let r = running_job();
        let (tool, background) = (timed(&r), CallBackground::default());
        let began = mixdog_rt::time::Instant::now();
        let later = async {
            assert_eq!(background.asked().await, asks);
            assert_eq!(began.elapsed().as_secs(), after);
            let under_way: Value = serde_json::from_str(&background.under_way()).unwrap();
            assert_eq!(
                (under_way["job"].as_str(), under_way["status"].as_str(), under_way["lane"].as_str()),
                (Some("j1"), Some("running"), Some("openai-oauth"))
            );
            assert!(under_way.get("nextAction").is_none(), "{under_way}");
            background.handed_on("task_call_1");
            mixdog_rt::time::sleep(Duration::from_secs(3 * 3600)).await;
            end(&r, "done");
        };
        let ((body, _, failed), ()) = tokio::join!(answer(&tool, &r, "s", draw(extra), &background), later);
        assert!(!failed, "{body}");
        let output = r.dir.path().join("out").join("pic.png");
        assert_eq!(std::fs::read(&output).unwrap(), b"PNGDATA");
        assert_eq!(body["output"], output.to_string_lossy().as_ref());
        assert_eq!(
            (body["status"].as_str(), body["kind"].as_str(), body["model"].as_str(), body["assetId"].as_str()),
            (Some("done"), Some("image"), Some("gpt-image-2"), Some("a1"))
        );
        assert!(r.graph.canceled.lock().unwrap().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_generation_that_fails_in_the_background_says_why() {
    let r = running_job();
    let (tool, background) = (timed(&r), CallBackground::default());
    let later = async {
        background.asked().await;
        background.handed_on("task_call_1");
        end(&r, "failed");
    };
    let ((body, _, failed), ()) = tokio::join!(answer(&tool, &r, "s", draw(json!({"wait": false})), &background), later);
    assert!(failed);
    assert_eq!(
        (body["error"].as_str(), body["job"].as_str(), body["kind"].as_str()),
        (Some("generation failed on openai-oauth/gpt-image-2: upstream said no"), Some("j1"), Some("image"))
    );
}

/// A `status` that finds a background generation ended answers as the call does, its file written once, and carries the task's
/// completion: the session then drops the notification. While it runs, or from another session, it tells no end.
#[tokio::test(start_paused = true)]
async fn a_status_that_finds_a_background_generation_ended_is_its_announcement() {
    let r = running_job();
    let (tool, background, own) = (timed(&r), CallBackground::default(), CallBackground::default());
    let status = |session: &'static str, extra: Value| {
        let mut args = json!({"action": "status", "job": "j1"});
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        answer(&tool, &r, session, args, &own)
    };
    let asked = async {
        background.asked().await;
        background.handed_on("task_call_1");
        let (running, told, _) = status("s", json!({})).await;
        assert_eq!((running["status"].as_str(), told), (Some("running"), None));
        end(&r, "done");
        let completed = Some(json!({"code": "task-completion", "executionId": "task_call_1", "status": "completed"}));
        let output = r.dir.path().join("out").join("pic.png");
        let (ended, told, _) = status("s", json!({})).await;
        assert_eq!((ended["output"].as_str(), &told), (Some(output.to_string_lossy().as_ref()), &completed));
        assert!(background.is_told(), "the task's own end is not announced beside the answer");
        let (again, told, failed) = status("s", json!({"path": "out/pic"})).await;
        assert!(!failed, "the call wrote that file: {again}");
        assert_eq!(told, completed);
        let (other, told, _) = status("other", json!({})).await;
        assert_eq!((other["status"].as_str(), told), (Some("done"), None));
    };
    let ((body, _, failed), ()) = tokio::join!(answer(&tool, &r, "s", draw(json!({"wait": false})), &background), asked);
    assert!(!failed, "{body}");
}

#[tokio::test(start_paused = true)]
async fn a_cancel_of_a_background_generations_job_is_its_announcement() {
    let r = running_job();
    let (tool, background, own) = (timed(&r), CallBackground::default(), CallBackground::default());
    let cancel = async {
        background.asked().await;
        background.handed_on("task_call_1");
        *r.graph.cancel_answer.lock().unwrap() = Some(json!({"id": "j1", "canceled": false, "error": "the record is locked"}));
        let (body, told, _) = answer(&tool, &r, "s", json!({"action": "cancel", "job": "j1"}), &own).await;
        assert_eq!((&body["canceled"], told, background.is_told()), (&json!(false), None, false), "the task still announces its end");
        let (body, told, _) = answer(&tool, &r, "s", json!({"action": "cancel", "job": "j1"}), &own).await;
        assert!(background.is_told(), "the task's own end is not announced beside the answer");
        assert_eq!(body["canceled"], true);
        assert_eq!(told, Some(json!({"code": "task-completion", "executionId": "task_call_1", "status": "cancelled"})));
        end(&r, "canceled");
    };
    let ((body, _, failed), ()) = tokio::join!(answer(&tool, &r, "s", draw(json!({"wait": false})), &background), cancel);
    assert!(failed, "{body}");
}

/// The path a running generation will write is taken from the start: a second generation to it is refused before anything is
/// paid for, whatever way the path is written, unless it may overwrite the file. The first one's end frees the path.
#[tokio::test(start_paused = true)]
async fn a_generation_to_a_path_a_running_one_will_write_is_refused_before_it_starts() {
    let r = running_job();
    let (tool, background) = (timed(&r), CallBackground::default());
    let start = async |args: Value| {
        let envelope = tool.execute(&args, r.dir.path(), "other", &CancellationToken::new()).await;
        let body: Value = serde_json::from_str(envelope["content"][0]["text"].as_str().unwrap()).unwrap();
        (body["code"].as_str().map(str::to_owned), r.started().len())
    };
    let meanwhile = async {
        background.asked().await;
        for path in ["out/pic", "out/../out/pic.png"] {
            assert_eq!(start(draw(json!({"path": path, "wait": false}))).await, (Some("MEDIA_TARGET_EXISTS".to_owned()), 1), "{path}");
        }
        assert_eq!(start(draw(json!({"path": "out/other", "wait": false}))).await, (None, 2));
        assert_eq!(start(draw(json!({"overwrite": true, "wait": false}))).await, (None, 3));
        end(&r, "done");
    };
    let ((body, _, failed), ()) = tokio::join!(answer(&tool, &r, "s", draw(json!({"wait": false})), &background), meanwhile);
    assert!(!failed, "{body}");
    assert_eq!(start(draw(json!({"wait": false}))).await, (None, 4));
}

/// A call that ends because the process does, stopped or dropped, cancels no job: by its record the next process collects the
/// result that may be paid for.
#[tokio::test]
async fn a_call_that_ends_with_the_process_leaves_its_job() {
    let r = running_job();
    let tool = timed(&r).with_closing(|| true);
    let stop = CancellationToken::new();
    let request = json!({"action": "generate", "kind": "image", "prompt": "p"});
    let mut dropped = Box::pin(tool.execute(&request, r.dir.path(), "s", &stop));
    tokio::select! {
        _ = r.graph.job_started.notified() => {}
        _ = &mut dropped => panic!("generation should still be waiting for the job"),
    }
    stop.cancel();
    drop(dropped);
    let stopped = tool.execute(&request, r.dir.path(), "s", &stop).await;
    assert_eq!(stopped["isError"], json!(true), "{stopped}");
    assert!(r.graph.canceled.lock().unwrap().is_empty());
}

#[tokio::test]
async fn failed_job_preserves_error_code_resets_at_and_image_refusal_in_generate_and_status() {
    let r = rig();
    let refusal = json!({"blockers": [{"reference": 0, "name": "ref.png", "message": "bad image"}], "message": "Nothing was sent."});
    r.job(
        "j1",
        vec![json!({
            "id": "j1",
            "status": "failed",
            "error": "usage limit reached",
            "errorCode": "MEDIA_USAGE_LIMIT",
            "resetsAt": "2026-11-26T03:36:00.000Z",
            "imageRefusal": refusal
        })],
    );
    let gen_err = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    assert_eq!(gen_err["code"], "MEDIA_USAGE_LIMIT");
    assert_eq!(gen_err["resetsAt"], "2026-11-26T03:36:00.000Z");
    assert_eq!(gen_err["imageRefusal"], refusal);

    let (status_body, is_error) = r.run(json!({"action": "status", "job": "j1"})).await;
    assert!(!is_error);
    assert_eq!(status_body["ok"], false);
    assert_eq!(status_body["code"], "MEDIA_USAGE_LIMIT");
    assert_eq!(status_body["resetsAt"], "2026-11-26T03:36:00.000Z");
    assert_eq!(status_body["imageRefusal"], refusal);
}

#[tokio::test]
async fn responses_are_compact_json_without_prompt_echo_and_keep_changed_revised_prompt() {
    let r = rig();
    *r.graph.original.lock().unwrap() = Some(r.source_file("a.png", b"\x89PNG\r\n\x1a\nDATA"));
    let prompt = "a unique prompt marker 987654321";

    let list_env = r.service.execute(&json!({"action": "list", "kind": "image"}), r.dir.path(), "sess_1", &CancellationToken::new()).await;
    let list_text = list_env["content"][0]["text"].as_str().unwrap();
    assert!(!list_text.contains('\n'), "list reply must be compact JSON: {list_text}");

    r.job("j1", vec![json!({"id": "j1", "status": "done", "assetId": "a1", "revisedPrompt": prompt})]);
    let env = r
        .service
        .execute(&json!({"action": "generate", "kind": "image", "prompt": prompt, "path": "out/same"}), r.dir.path(), "sess_1", &CancellationToken::new())
        .await;
    let raw = env["content"][0]["text"].as_str().unwrap();
    assert!(!raw.contains('\n'), "generate reply must be compact JSON: {raw}");
    assert!(!raw.contains(prompt), "generate reply must not echo the prompt: {raw}");
    let same: Value = serde_json::from_str(raw).unwrap();
    assert!(same.get("prompt").is_none());
    assert!(same.get("revisedPrompt").is_none(), "unchanged revisedPrompt must be omitted");

    r.job("j1", vec![json!({"id": "j1", "status": "done", "assetId": "a2", "revisedPrompt": "provider refined prompt"})]);
    let (changed, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": prompt, "path": "out/revised"})).await;
    assert!(!is_error, "{changed}");
    assert!(changed.get("prompt").is_none());
    assert_eq!(changed["revisedPrompt"], "provider refined prompt");
}

#[tokio::test]
async fn a_cancel_while_waiting_cancels_the_job() {
    let r = rig();
    r.job("j1", vec![json!({"id": "j1", "status": "running"})]);
    let stop = CancellationToken::new();
    stop.cancel();
    let (body, is_error) = r.run_cancelable(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"}), &stop).await;
    assert!(is_error);
    assert_eq!(body["error"], "generation canceled");
    assert_eq!(*r.graph.canceled.lock().unwrap(), vec!["j1"]);
}

#[tokio::test]
async fn dropping_a_cancelled_waiting_call_still_cancels_the_media_job() {
    let r = rig();
    let stop = CancellationToken::new();
    let mut running = Box::pin(r.run_cancelable(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"}), &stop));
    tokio::select! {
        _ = r.graph.job_started.notified() => {}
        _ = &mut running => panic!("generation should still be waiting for the job"),
    }
    stop.cancel();
    drop(running);
    assert_eq!(*r.graph.canceled.lock().unwrap(), vec!["j1"]);
}

#[tokio::test]
async fn a_start_that_the_graph_refuses_keeps_its_message_and_code() {
    let r = rig();
    *r.graph.start_answer.lock().unwrap() = Some(Err(MediaFailure::new("no credits", "MEDIA_BILLING_BLOCKED")));
    let body = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    assert_eq!((body["error"].as_str(), body["code"].as_str()), (Some("no credits"), Some("MEDIA_BILLING_BLOCKED")));
}

// ---- generate: choosing the lane and model ----

#[tokio::test]
async fn the_lane_is_the_named_one_else_the_pinned_one_else_the_remembered_one_else_asks_when_unset() {
    let r = rig();
    r.graph.remembered.lock().unwrap().clear();
    r.job("j1", vec![json!({"id": "j1", "status": "failed", "error": "stop here"})]);
    let rig = &r;
    let run = |args: Value| async move { failed(rig, args).await["error"].as_str().unwrap().to_owned() };
    assert!(run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "xai"})).await.contains("xai/grok-imagine-image"));

    r.graph.remembered.lock().unwrap().insert("image".into(), json!({"lane": "xai", "model": "grok-imagine-image"}));
    assert!(run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await.contains("xai/grok-imagine-image"), "the remembered lane");
    assert_eq!(r.started().last().unwrap()["lane"], "xai");

    r.graph.remembered.lock().unwrap().insert("image".into(), json!({"lane": "xai", "model": "unlisted"}));
    run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    assert_eq!(r.started().last().unwrap()["model"], "grok-imagine-image", "a remembered model counts only while the lane lists it");

    // A remembered lane that is no longer signed in returns a named error (never falls through or overwrites).
    let before = r.started().len();
    r.graph.remembered.lock().unwrap().insert("image".into(), json!({"lane": "gemini"}));
    let signed_out = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    assert_eq!(signed_out["error"], "The last-used image generator (Google Gemini (gemini)) cannot run now: not signed in.");
    assert!(signed_out.get("lanes").is_none(), "signed-out last-used error does not ask for a replacement");
    assert_eq!(r.started().len(), before, "must not start a generation when the remembered lane is signed out");

    // Nothing set with 2+ signed-in image lanes -> ask-first coded refusal with short lane list.
    r.graph.remembered.lock().unwrap().clear();
    let needs = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    assert_eq!(needs["code"], json!("MEDIA_DEFAULT_NOT_SET"));
    let msg = needs["error"].as_str().unwrap();
    assert!(msg.contains("Ask the user") && msg.contains("ask_user") && msg.contains("then call again with the chosen"), "{msg}");
    assert_eq!(r.started().len(), before, "must not start a generation when default is unset");
    assert_eq!(
        needs["lanes"],
        json!([
            {"id": "openai-oauth", "label": "OpenAI Images", "defaultModel": "gpt-image-2"},
            {"id": "xai", "label": "Grok Imagine", "defaultModel": "grok-imagine-image"},
        ]),
        "short lane list carries id, label, and defaultModel only in catalog order"
    );

    // Nothing set for video with only one signed-in lane (xai) -> uses that sole lane directly.
    let (vid_only, is_error) = r.run(json!({"action": "generate", "kind": "video", "prompt": "p", "path": "o", "wait": false})).await;
    assert!(!is_error, "{vid_only}");
    assert_eq!((vid_only["lane"].as_str(), vid_only["laneSource"].as_str()), (Some("xai"), Some("only")));
    assert_eq!(r.started().len(), before + 1);
}

#[tokio::test]
async fn a_lane_or_model_that_cannot_serve_the_request_is_refused_with_what_could() {
    let r = rig();
    let lane = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "gemini"})).await;
    assert_eq!(lane["error"], "lane \"gemini\" is not signed in or does not generate image");
    assert_eq!(lane["lanes"].as_array().map(Vec::len), Some(2));
    let model = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "xai", "model": "nope"})).await;
    assert_eq!(model["error"], "model \"nope\" is not available on xai for image");
    assert_eq!(model["available"], json!(["grok-imagine-image"]));
    r.graph.lanes.lock().unwrap().truncate(0);
    let none = failed(&r, json!({"action": "generate", "kind": "video", "prompt": "p", "path": "o"})).await;
    assert_eq!(none["error"], "No signed-in lane generates video (Settings → Providers). Use user-supplied files or continue without media.");
    assert_eq!(none["lanes"], json!([]));
    *r.graph.lanes.lock().unwrap() = lanes();
    r.graph.lanes.lock().unwrap()[1]["catalogError"] = json!("Grok Imagine (API key): Authentication failed.");
    let broken = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "xai"})).await;
    assert_eq!(broken["error"], "Grok Imagine (API key): Authentication failed.", "a lane with a broken catalog says so");
}

#[tokio::test]
async fn a_pinned_default_applies_unless_the_call_names_a_lane_or_model_and_a_pinned_account_scopes_the_lanes() {
    let r = rig();
    r.job("j1", vec![json!({"id": "j1", "status": "failed", "error": "stop"})]);
    r.graph.pins.lock().unwrap().insert("image".into(), json!({"lane": "xai", "model": "grok-imagine-image", "account": "acct-1"}));
    *r.graph.account_provider.lock().unwrap() = "grok-oauth".into();
    failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    let started = r.started();
    assert_eq!((started[0]["lane"].clone(), started[0]["account"].clone()), (json!("xai"), json!("acct-1")));
    assert_eq!(r.graph.lanes_asked.lock().unwrap()[0], Some(("grok-oauth".to_owned(), "acct-1".to_owned())));
    failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "openai-oauth"})).await;
    assert_eq!(r.started()[1]["lane"], "openai-oauth", "a named lane beats the pin");
    assert!(r.started()[1].get("account").is_none());
    let (body, _) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "wait": false})).await;
    assert_eq!(body["laneSource"], "pinned");
    r.graph.pins.lock().unwrap().insert("image".into(), json!({"lane": "gemini"}));
    let refused = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    assert_eq!(
        refused["error"], "The Settings default for image (Google Gemini (gemini)) cannot run now: not signed in.",
        "a signed-out pin names the Settings default and never falls back"
    );
    r.graph.pins.lock().unwrap().insert("image".into(), json!({"lane": "xai", "model": "grok-imagine-image"}));
    r.graph.lanes.lock().unwrap()[1]["kinds"] = json!([]);
    r.graph.lanes.lock().unwrap()[1]["catalogError"] = json!("Token expired");
    r.graph.lanes.lock().unwrap()[1]["catalogErrorCode"] = json!("AUTH_EXPIRED");
    let broken_pin = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    assert_eq!(
        broken_pin["error"],
        "The Settings default for image (Grok Imagine (xai/grok-imagine-image)) cannot run now: its model list could not be loaded (Token expired)."
    );
    assert_eq!(broken_pin["code"], json!("AUTH_EXPIRED"));
}

#[tokio::test]
async fn model_only_call_prefers_pinned_lane_or_unique_lane_and_refuses_ambiguity() {
    let r = rig();
    r.graph.pins.lock().unwrap().insert("image".into(), json!({"lane": "openai-oauth"}));

    // Saved default = openai-oauth: model-only for gpt-image-2 must run on openai-oauth.
    let (pinned_model, is_error) =
        r.run(json!({"action": "generate", "kind": "image", "model": "gpt-image-2", "prompt": "p", "path": "o", "wait": false})).await;
    assert!(!is_error, "{pinned_model}");
    assert_eq!((pinned_model["lane"].as_str(), pinned_model["laneSource"].as_str()), (Some("openai-oauth"), Some("pinned")));

    // Model not on pinned lane, unique on xai -> runs on xai.
    let (unique_model, is_error) =
        r.run(json!({"action": "generate", "kind": "image", "model": "grok-imagine-image", "prompt": "p", "path": "o", "wait": false})).await;
    assert!(!is_error, "{unique_model}");
    assert_eq!((unique_model["lane"].as_str(), unique_model["laneSource"].as_str()), (Some("xai"), Some("requested")));

    // Model present on two signed-in lanes (neither pinned nor remembered) -> refused listing each lane/model pair.
    r.graph.lanes.lock().unwrap().push(json!({
        "id": "openrouter", "label": "OpenRouter", "authType": "api-key", "authenticated": true, "kinds": ["image"],
        "image": {"defaultModel": "shared-model", "models": [{"id": "shared-model", "label": "Shared", "controls": {}}]}, "video": null
    }));
    r.graph.lanes.lock().unwrap()[1]["image"]["models"].as_array_mut().unwrap().push(json!({"id": "shared-model", "label": "Shared", "controls": {}}));
    let ambiguous = failed(&r, json!({"action": "generate", "kind": "image", "model": "shared-model", "prompt": "p", "path": "o"})).await;
    assert_eq!(ambiguous["available"], json!(["xai/shared-model", "openrouter/shared-model"]));

    // Model-only prefers the last-used (remembered) lane when no pin covers it.
    r.graph.pins.lock().unwrap().clear();
    r.graph.remembered.lock().unwrap().insert("image".into(), json!({"lane": "xai", "model": "grok-imagine-image"}));
    let (rem_model, is_error) = r.run(json!({"action": "generate", "kind": "image", "model": "shared-model", "prompt": "p", "path": "o", "wait": false})).await;
    assert!(!is_error, "{rem_model}");
    assert_eq!((rem_model["lane"].as_str(), rem_model["laneSource"].as_str()), (Some("xai"), Some("remembered")));

    // Dreamina is excluded from non-pinned/non-remembered model-only resolution (no false ambiguity).
    r.graph.remembered.lock().unwrap().clear();
    r.graph.lanes.lock().unwrap().push(json!({
        "id": "dreamina", "label": "Dreamina", "authType": "connector", "authenticated": true, "kinds": ["image"],
        "image": {"defaultModel": "seedream_4.5", "models": [
            {"id": "seedream_4.5", "label": "Seedream 4.5", "controls": {}},
            {"id": "grok-imagine-image", "label": "Overlap", "controls": {}}
        ]}, "video": null
    }));
    let (not_ambiguous, is_error) =
        r.run(json!({"action": "generate", "kind": "image", "model": "grok-imagine-image", "prompt": "p", "path": "o", "wait": false})).await;
    assert!(!is_error, "{not_ambiguous}");
    assert_eq!((not_ambiguous["lane"].as_str(), not_ambiguous["laneSource"].as_str()), (Some("xai"), Some("requested")));
    let dreamina_only = failed(&r, json!({"action": "generate", "kind": "image", "model": "seedream_4.5", "prompt": "p", "path": "o"})).await;
    assert!(dreamina_only["error"].as_str().unwrap().contains("not available for image"), "{dreamina_only}");
}

// ---- generate: the options ----

async fn started_options(r: &Rig, args: Value) -> Value {
    let mut full = json!({"action": "generate", "prompt": "p", "path": "o", "wait": false});
    full.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
    let (body, is_error) = r.run(full).await;
    assert!(!is_error, "{body}");
    r.started().last().unwrap()["options"].clone()
}

#[tokio::test]
async fn the_options_become_the_lanes_own_checked_against_the_models_controls() {
    let r = rig();
    let run = |kind: &str, lane: &str, options: Value| json!({"kind": kind, "lane": lane, "options": options});
    assert_eq!(
        started_options(&r, run("image", "xai", json!({"aspectRatio": "16:9", "resolution": "1k"}))).await,
        json!({"aspectRatio": "16:9", "resolution": "1k"})
    );
    assert_eq!(
        started_options(&r, json!({"kind": "image", "lane": "xai"})).await,
        json!({}),
        "omitting resolution keeps the provider default instead of silently injecting 2k"
    );
    assert_eq!(started_options(&r, run("image", "openai-oauth", json!({"background": "transparent"}))).await, json!({"background": "transparent"}));
    assert_eq!(started_options(&r, run("image", "openai-oauth", json!({"background": "auto"}))).await, json!({}), "auto is the lane's own default");
    assert_eq!(started_options(&r, run("video", "xai", json!({"duration": 6, "resolution": "720p"}))).await, json!({"resolution": "720p", "duration": 6}));
}

#[tokio::test]
async fn an_option_the_model_does_not_take_is_refused_with_the_ones_it_does() {
    let r = rig();
    let run =
        |kind: &str, lane: &str, options: Value| json!({"action": "generate", "kind": kind, "lane": lane, "prompt": "p", "path": "o", "options": options});
    for (args, error) in [
        (run("image", "xai", json!({"aspectRatio": "4:3"})), "aspectRatio \"4:3\" is not supported by this model; use one of auto, 16:9, 1:1"),
        (run("image", "xai", json!({"resolution": "8k"})), "resolution \"8k\" is not supported by this model; use one of 1k, 2k"),
        (run("image", "xai", json!({"quality": "high"})), "quality \"high\" is not supported by this model"),
        (run("image", "openai-oauth", json!({"background": "red"})), "background \"red\" is not supported by this model; use one of auto, transparent, opaque"),
        (run("image", "openai-oauth", json!({"aspectRatio": "16:9"})), "aspectRatio \"16:9\" is not supported by this model"),
        (run("video", "xai", json!({"duration": 20})), "duration 20s is outside 1-15s"),
        (
            run("image", "xai", json!({"aspect": "16:9"})),
            "\"aspect\" is not a media option; use aspectRatio, resolution, size, quality, background, thinking, audio, format, search, referenceMode, videoOperation, voice, voices, count, frames, duration, fps, mode, detail, upscaleModel, targetLanguages, subtitles",
        ),
        (run("image", "xai", json!("16:9")), "options must be an object of the model's settings"),
    ] {
        assert_eq!(failed(&r, args).await["error"], error);
    }
    assert!(r.started().is_empty(), "a misnamed option refuses the run instead of starting it on the defaults");
}

#[tokio::test]
async fn reference_images_are_read_as_base64_with_their_mime_and_counted_against_the_models_limit() {
    let r = rig();
    std::fs::write(r.dir.path().join("a.PNG"), b"AAA").unwrap();
    std::fs::write(r.dir.path().join("b.jpeg"), b"BBB").unwrap();
    std::fs::write(r.dir.path().join("c.txt"), b"x").unwrap();
    let (body, is_error) = r
        .run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "xai", "wait": false, "references": ["a.PNG", " b.jpeg ", ""]}))
        .await;
    assert!(!is_error, "{body}");
    assert_eq!(body["referenceCount"], 2);
    assert_eq!(r.started()[0]["references"], json!([{"base64": "QUFB", "name": "a.PNG"}, {"base64": "QkJC", "name": "b.jpeg"}]));
    // The graph's admission checks bytes, not extensions. This fake just captures the request.
    let (text, is_error) =
        r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "xai", "wait": false, "references": ["c.txt"]})).await;
    assert!(!is_error, "{text}");
    assert_eq!(r.started()[1]["references"], json!([{"base64": "eA==", "name": "c.txt"}]));
    let malformed = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "references": [true]})).await;
    assert_eq!(malformed["error"], "references must be an array of file paths or {assetId} entries");
    let many = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "xai", "references": ["a.PNG", "a.PNG", "a.PNG", "a.PNG", "a.PNG", "a.PNG"]})).await;
    assert_eq!(many["error"], "this model takes at most 5 reference image(s); 6 given");
    let none = failed(&r, json!({"action": "generate", "kind": "video", "prompt": "p", "path": "o", "lane": "xai", "references": ["a.PNG"]})).await;
    assert_eq!(none["error"], "this model takes no reference images");
    let missing = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "xai", "references": ["gone.png"]})).await;
    assert!(missing["error"].as_str().unwrap().starts_with("ENOENT: no such file or directory, open "), "{missing}");
    // A reference file past 12 MB is refused by name before any job starts.
    std::fs::write(r.dir.path().join("big.png"), vec![0u8; 12 * 1024 * 1024 + 1]).unwrap();
    let big = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "lane": "xai", "references": ["big.png"]})).await;
    assert_eq!(big["error"], "reference \"big.png\" exceeds 12 MB");
    assert_eq!(r.started().len(), 2);
}

// ---- status and cancel ----

#[tokio::test]
async fn status_reports_a_job_and_writes_the_file_of_a_finished_one() {
    let r = rig();
    assert_eq!(failed(&r, json!({"action": "status"})).await["error"], "status requires job or assetId");
    assert_eq!(
        failed(&r, json!({"action": "status", "job": "x"})).await["error"],
        "job \"x\" is not known (finished jobs expire after 10 minutes unless saved as an asset)"
    );
    r.job("run", vec![json!({"id": "run", "status": "running", "kind": "video", "lane": "xai", "model": "m", "progress": 40, "startedAt": 100, "endedAt": 0})]);
    let (running, is_error) = r.run(json!({"action": "status", "job": "run"})).await;
    assert!(!is_error);
    assert_eq!(
        (running["ok"].clone(), running["job"].clone(), running["progress"].clone(), running["status"].clone()),
        (json!(true), json!("run"), json!(40), json!("running"))
    );
    r.job("bad", vec![json!({"id": "bad", "status": "failed", "error": "boom"})]);
    let (bad, is_error) = r.run(json!({"action": "status", "job": "bad"})).await;
    assert!(!is_error, "a failed job is still a successful status");
    assert_eq!((bad["ok"].clone(), bad["error"].clone()), (json!(false), json!("boom")));
    *r.graph.original.lock().unwrap() = Some(r.source_file("v.mp4", b"MP4"));
    r.job("ok", vec![json!({"id": "ok", "status": "done", "assetId": "a1", "startedAt": 1, "endedAt": 3})]);
    let (done, _) = r.run(json!({"action": "status", "job": "ok", "path": "clips/v"})).await;
    let output = r.dir.path().join("clips").join("v.mp4");
    assert_eq!(done["output"], output.to_string_lossy().as_ref());
    assert_eq!(done["mime"], "video/mp4");
    assert_eq!((std::fs::read(&output).unwrap(), done["elapsedMs"].clone()), (b"MP4".to_vec(), json!(2)));
    *r.graph.original.lock().unwrap() = None;
    let unreadable = failed(&r, json!({"action": "status", "job": "ok", "path": "clips/w"})).await;
    assert_eq!(unreadable["error"], "the generated asset is not readable from the media store");
}

#[tokio::test]
async fn status_recovers_expired_job_by_job_id_or_asset_id() {
    let r = rig();
    *r.graph.original.lock().unwrap() = Some(r.source_file("clip.mp4", b"\x00\x00\x00\x18ftypmp42"));
    r.graph.assets.lock().unwrap().insert(
        "asset-9".into(),
        json!({"id": "asset-9", "jobId": "expired-j", "kind": "video", "lane": "xai", "model": "grok-imagine-video", "options": {}, "prompt": "orig"}),
    );
    let (by_job, is_error) = r.run(json!({"action": "status", "job": "expired-j", "path": "recovered/by-job"})).await;
    assert!(!is_error, "{by_job}");
    let out1 = r.dir.path().join("recovered").join("by-job.mp4");
    assert_eq!((by_job["status"].as_str(), by_job["assetId"].as_str(), by_job["mime"].as_str()), (Some("done"), Some("asset-9"), Some("video/mp4")));
    assert_eq!(by_job["output"], out1.to_string_lossy().as_ref());
    assert_eq!(std::fs::read(&out1).unwrap(), b"\x00\x00\x00\x18ftypmp42");

    let (by_asset, is_error) = r.run(json!({"action": "status", "assetId": "asset-9", "path": "recovered/by-asset"})).await;
    assert!(!is_error, "{by_asset}");
    let out2 = r.dir.path().join("recovered").join("by-asset.mp4");
    assert_eq!(by_asset["output"], out2.to_string_lossy().as_ref());
    assert_eq!(by_asset["assetId"], "asset-9");
}

#[tokio::test]
async fn an_expired_batch_is_found_by_what_it_saved_and_written_whole() {
    let r = rig();
    *r.graph.original.lock().unwrap() = Some(r.source_file("a.png", b"\x89PNG\r\n\x1a\nDATA"));
    for (id, index) in [("b-2", 1), ("b-1", 0)] {
        r.graph.assets.lock().unwrap().insert(id.into(), json!({"id": id, "jobId": "gone-j", "outputIndex": index, "kind": "image", "prompt": "p"}));
    }
    let (body, is_error) = r.run(json!({"action": "status", "job": "gone-j", "path": "batch/pic.png"})).await;
    assert!(!is_error, "{body}");
    let (first, second) = (r.dir.path().join("batch").join("pic-1.png"), r.dir.path().join("batch").join("pic-2.png"));
    assert_eq!(body["outputs"], json!([first.to_string_lossy(), second.to_string_lossy()]));
    assert_eq!((body["status"].clone(), body["assetId"].clone(), body["assetIds"].clone()), (json!("done"), json!("b-1"), json!(["b-1", "b-2"])));
    assert!(first.exists() && second.exists());
}

#[tokio::test]
async fn existing_target_is_refused_unless_overwrite_is_true_and_recopying_same_asset_is_allowed() {
    let r = rig();
    let bytes = b"\x89PNG\r\n\x1a\nNEW";
    *r.graph.original.lock().unwrap() = Some(r.source_file("a.png", bytes));
    let existing = r.dir.path().join("hero.png");
    std::fs::write(&existing, b"EXISTING").unwrap();

    // Generate refuses pre-flight before starting a paid job when target exists and overwrite is not true.
    let refused = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "hero.png"})).await;
    assert_eq!(refused["code"], "MEDIA_TARGET_EXISTS");
    assert!(r.started().is_empty(), "pre-flight refusal must not start a job");
    assert_eq!(std::fs::read(&existing).unwrap(), b"EXISTING");

    // overwrite: true allows replacing the existing file.
    r.job("j1", vec![json!({"id": "j1", "status": "done", "assetId": "a1"})]);
    let (replaced, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "hero.png", "overwrite": true})).await;
    assert!(!is_error, "{replaced}");
    assert_eq!(std::fs::read(&existing).unwrap(), bytes);

    // Re-copying the same asset via status without overwrite succeeds.
    let (recopied, is_error) = r.run(json!({"action": "status", "job": "j1", "path": "hero.png"})).await;
    assert!(!is_error, "{recopied}");
    assert_eq!(recopied["output"], existing.to_string_lossy().as_ref());

    // Copying onto a different existing file via status is refused unless overwrite: true.
    let other = r.dir.path().join("other.png");
    std::fs::write(&other, b"DIFFERENT").unwrap();
    let status_refused = failed(&r, json!({"action": "status", "job": "j1", "path": "other.png"})).await;
    assert_eq!(status_refused["code"], "MEDIA_TARGET_EXISTS");
    assert_eq!(std::fs::read(&other).unwrap(), b"DIFFERENT");

    // Post-generate extension resolution collision refuses while preserving job + assetId.
    let (status_ok, is_error) = r.run(json!({"action": "status", "job": "j1", "path": "other.png", "overwrite": true})).await;
    assert!(!is_error, "{status_ok}");
    assert_eq!(std::fs::read(&other).unwrap(), bytes);

    let collision = r.dir.path().join("pic.png");
    std::fs::write(&collision, b"OLD").unwrap();
    let post_refused = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "pic"})).await;
    assert_eq!(post_refused["code"], "MEDIA_TARGET_EXISTS");
    assert_eq!((post_refused["job"].as_str(), post_refused["assetId"].as_str()), (Some("j1"), Some("a1")));
    assert_eq!(std::fs::read(&collision).unwrap(), b"OLD");
}

#[tokio::test]
async fn cancel_names_the_job_and_whether_it_was_canceled() {
    let r = rig();
    assert_eq!(failed(&r, json!({"action": "cancel"})).await["error"], "cancel requires job");
    assert_eq!(failed(&r, json!({"action": "cancel", "job": "x"})).await["error"], "job \"x\" is not known");
    r.job("j9", vec![json!({"id": "j9", "status": "running"})]);
    let (body, is_error) = r.run(json!({"action": "cancel", "job": "j9"})).await;
    assert!(!is_error);
    assert_eq!((body["ok"].clone(), body["canceled"].clone(), body["job"].clone()), (json!(true), json!(true), json!("j9")));
    assert_eq!(*r.graph.canceled.lock().unwrap(), vec!["j9"]);
}

// ---- what Studio does, through the tool ----

/// A lane whose models list the controls past the placement words: sizes, thinking, search, a GIF's frames, several
/// results, the ways a video reads its pictures or reworks a clip, voices, and speech.
fn studio_lane() -> Value {
    json!({"id": "studio-x", "label": "Studio X", "authType": "api-key", "authenticated": true, "kinds": ["image", "video", "audio"],
        "image": {"defaultModel": "img", "models": [{"id": "img", "label": "Img", "edits": {"upscale": {"resolutions": ["2K"]}, "cutout": {}}, "controls": {
            "size": ["1024x1024", "1536x1024"], "thinking": ["auto", "high"], "search": ["off", "web"], "format": ["png", "gif"],
            "frameRange": [2, 8], "maxCount": 4, "maxReferences": 2}}]},
        "video": {"defaultModel": "vid", "models": [{"id": "vid", "label": "Vid", "controls": {
            "referenceModes": ["first_last_frame", "references"], "videoOperations": ["edit", "extend"], "durationRange": [4, 10],
            "extendRange": [2, 6], "audio": ["on", "off"], "voices": [{"id": "v-anna", "label": "Anna"}], "maxVoices": 2, "maxReferences": 3,
            "resolution": ["720p", "1080p"], "durationsByResolution": {"1080p": [8]}, "referenceLimits": {"resolution": ["720p"], "durationRange": [4, 8]},
            "firstLastFrameDurationRange": [4, 6], "maxFrames": 2, "maxVideoReferences": 1, "maxAudioReferences": 1, "maxTotalReferences": 4}}]},
        "audio": {"defaultModel": "speech", "models": [{"id": "speech", "label": "Speech", "controls": {
            "voices": [{"id": "v-anna", "label": "Anna"}], "voiceRequired": true, "durationRange": [1, 60], "maxReferences": 0}}]}})
}

fn dreamina_lane() -> Value {
    json!({"id": "dreamina", "label": "Dreamina", "authType": "connector", "authenticated": true, "kinds": ["image", "video"],
        "image": {"defaultModel": "seedream", "models": [{"id": "seedream", "label": "Seedream", "controls": {"maxReferences": 4, "reworks": [
            {"model": "edit:upscale", "resolution": ["2K", "4K", "8K"], "mode": ["normal", "pro"], "detail": {"min": 1, "max": 100, "default": 50}},
            {"model": "edit:cutout"}]}}]},
        "video": {"defaultModel": "seedance", "models": [{"id": "seedance", "label": "Seedance", "controls": {"maxReferences": 2, "reworks": [
            {"model": "edit:upscale", "resolution": ["2K", "4K"], "upscaleModel": ["video_upscale_paz"]},
            {"model": "edit:interpolate", "fps": ["30", "60"]},
            {"model": "edit:depth", "resolution": ["480p", "720p"]}]}}]}})
}

fn with(base: Value, more: Value) -> Value {
    let mut full = base;
    full.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    full
}

#[tokio::test]
async fn every_control_a_model_lists_reaches_the_lane_and_a_value_it_does_not_list_is_refused() {
    let r = rig();
    r.graph.lanes.lock().unwrap().push(studio_lane());
    std::fs::write(r.dir.path().join("src.mp4"), b"MP4").unwrap();
    let lane = |kind: &str, options: Value| json!({"kind": kind, "lane": "studio-x", "options": options});
    assert_eq!(
        started_options(&r, lane("image", json!({"size": "1536x1024", "thinking": "high", "search": "web", "format": "gif", "frames": 6, "count": 3}))).await,
        json!({"size": "1536x1024", "thinking": "high", "search": "web", "format": "gif", "frames": 6, "count": 3})
    );
    assert_eq!(
        started_options(&r, lane("image", json!({"search": "off"}))).await,
        json!({"count": 1}),
        "off is the lane's own default; one result unless asked"
    );
    assert_eq!(started_options(&r, lane("video", json!({}))).await, json!({"referenceMode": "first_last_frame"}), "Studio's way when none is named");
    assert_eq!(
        started_options(&r, lane("video", json!({"referenceMode": "references", "voices": ["v-anna"], "audio": "off", "duration": 8}))).await,
        json!({"referenceMode": "references", "voices": ["v-anna"], "audio": "off", "duration": 8})
    );
    assert_eq!(
        started_options(&r, with(lane("video", json!({"videoOperation": "extend", "duration": 3})), json!({"clips": ["src.mp4"]}))).await,
        json!({"videoOperation": "extend", "duration": 3}),
        "an extension takes the extension's seconds, not a clip's"
    );
    assert_eq!(started_options(&r, lane("audio", json!({"voice": "v-anna", "duration": 30}))).await, json!({"voice": "v-anna", "duration": 30}));
    assert_eq!(started_options(&r, lane("audio", json!({}))).await, json!({"voice": "v-anna"}), "speech with no Auto reads in the first voice");
    let run = |args: Value| with(json!({"action": "generate", "prompt": "p", "path": "o"}), args);
    for (args, error) in [
        (lane("image", json!({"count": 5})), "count must be a whole number from 1 to 4"),
        (lane("image", json!({"frames": 6})), "frames are a gif's: pass format gif on a model that lists frameRange"),
        (lane("image", json!({"format": "gif", "frames": 9})), "frames must be a whole number from 2 to 8"),
        (lane("video", json!({"voices": ["v-bob"]})), "voice \"v-bob\" is not one of this model's voices; list with kind, model and voices:true shows them"),
        (lane("video", json!({"voice": "v-anna"})), "a video takes voices: a list of voice ids"),
        (lane("video", json!({"voices": ["v-anna", "v-anna", "v-anna"]})), "this model lends at most 2 voice(s); 3 given"),
        (lane("video", json!({"duration": "5s"})), "duration must be a positive number of seconds"),
        (lane("video", json!({"videoOperation": "edit", "duration": 3})), "a video edit keeps the clip's length; omit duration"),
        (lane("video", json!({"videoOperation": "extend", "duration": 8})), "duration 8s is outside 2-6s"),
        (lane("video", json!({"referenceMode": "m2v"})), "referenceMode \"m2v\" is not supported by this model; use one of first_last_frame, references"),
        (lane("image", json!({"fps": 60})), "fps is for Dreamina's edit:interpolate rework"),
        (lane("image", json!({"detail": 70})), "detail is for Dreamina's edit:upscale rework"),
    ] {
        assert_eq!(failed(&r, run(args)).await["error"], error);
    }
    assert_eq!(r.started().len(), 7);
}

#[tokio::test]
async fn a_video_run_has_one_way_that_takes_its_inputs_and_is_checked_before_any_file_is_read() {
    let r = rig();
    r.graph.lanes.lock().unwrap().push(studio_lane());
    r.graph.assets.lock().unwrap().insert("pic-1".into(), json!({"id": "pic-1", "kind": "image"}));
    let video = |options: Value, inputs: Value| {
        with(json!({"action": "generate", "kind": "video", "lane": "studio-x", "prompt": "p", "path": "o", "options": options}), inputs)
    };
    // None of these files exist: each call is refused for what it asks, before a file is opened.
    for (args, error) in [
        (
            video(json!({"referenceMode": "references", "videoOperation": "edit"}), json!({})),
            "a video run has one way: pass referenceMode or videoOperation, not both",
        ),
        (video(json!({"videoOperation": "edit"}), json!({"clips": ["src.mp4"], "references": ["a.png"]})), "this model takes no reference images"),
        (video(json!({}), json!({"references": ["a.png", "b.png", "c.png", "d.png"]})), "this model takes at most 3 reference image(s); 4 given"),
        (video(json!({"referenceMode": "references"}), json!({"clips": ["a.mp4", "b.mp3", "c.mp3"]})), "this model takes at most 1 audio clip(s); 2 given"),
        (video(json!({"videoOperation": "extend"}), json!({})), "a video extend works on one video: pass it in clips"),
        (video(json!({}), json!({"clips": [{"assetId": "pic-1"}]})), "clip asset \"pic-1\" is a picture; pass it in references"),
        (
            video(json!({"referenceMode": "references"}), json!({"references": ["a.png", "b.png", "c.png"], "clips": ["a.mp4", "b.mp3"]})),
            "this model takes at most 4 references and clips together; 5 given",
        ),
        (video(json!({"duration": 8}), json!({"references": ["a.png", "b.png"]})), "duration 8s is outside 4-6s"),
        (
            video(json!({"referenceMode": "references", "resolution": "1080p"}), json!({"references": ["a.png"]})),
            "resolution \"1080p\" is not supported with references, frames or a voice; use one of 720p",
        ),
        (video(json!({"resolution": "1080p", "duration": 5}), json!({})), "duration 5s is not supported; use one of 8"),
    ] {
        assert_eq!(failed(&r, args).await["error"], error);
    }
    assert!(r.started().is_empty());
    // With no way named, the run takes the way that takes everything given, first among equals, as Studio switches to it.
    for name in ["a.png", "b.png", "c.png", "move.mp4"] {
        std::fs::write(r.dir.path().join(name), b"DATA").unwrap();
    }
    for (inputs, way) in [
        (json!({"references": ["a.png", "b.png", "c.png"]}), "references"),
        (json!({"references": ["a.png", "b.png"]}), "first_last_frame"),
        (json!({"clips": ["move.mp4"]}), "references"),
    ] {
        let (body, is_error) = r.run(with(video(json!({}), inputs), json!({"wait": false}))).await;
        assert!(!is_error, "{body}");
        assert_eq!(r.started().last().unwrap()["options"], json!({"referenceMode": way}));
    }
    r.graph.lanes.lock().unwrap().last_mut().unwrap()["video"]["models"][0]["controls"]["minReferences"] = json!(1);
    assert_eq!(failed(&r, video(json!({}), json!({}))).await["error"], "this model starts from a picture: pass at least 1 in references");
    assert_eq!(r.started().len(), 3);
}

#[tokio::test]
async fn every_result_of_a_run_is_written_numbered_and_a_taken_name_refuses_the_run_before_it_starts() {
    let r = rig();
    r.graph.lanes.lock().unwrap()[0]["image"]["models"][0]["controls"]["maxCount"] = json!(4);
    *r.graph.original.lock().unwrap() = Some(r.source_file("a.png", b"\x89PNG\r\n\x1a\nDATA"));
    r.job("j1", vec![json!({"id": "j1", "status": "done", "assetId": "a1", "assetIds": ["a1", "a2"]})]);
    let (body, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "out/pic.png", "options": {"count": 2}})).await;
    assert!(!is_error, "{body}");
    let (first, second) = (r.dir.path().join("out").join("pic-1.png"), r.dir.path().join("out").join("pic-2.png"));
    assert_eq!(body["outputs"], json!([first.to_string_lossy(), second.to_string_lossy()]));
    assert_eq!((body["output"].clone(), body["assetIds"].clone()), (json!(first.to_string_lossy()), json!(["a1", "a2"])));
    assert!(first.exists() && second.exists());
    assert_eq!(r.started()[0]["options"], json!({"count": 2}));
    std::fs::write(r.dir.path().join("out").join("next-2.png"), b"KEEP").unwrap();
    let taken = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "out/next.png", "options": {"count": 2}})).await;
    assert_eq!(taken["code"], "MEDIA_TARGET_EXISTS");
    assert_eq!(r.started().len(), 1, "a run whose second file would land on a taken name never starts");
    let (again, is_error) = r.run(json!({"action": "status", "job": "j1", "path": "again/pic.png"})).await;
    assert!(!is_error, "{again}");
    assert_eq!(
        again["outputs"],
        json!([r.dir.path().join("again").join("pic-1.png").to_string_lossy(), r.dir.path().join("again").join("pic-2.png").to_string_lossy()])
    );
}

#[tokio::test]
async fn gallery_pictures_and_clips_go_by_id_and_picked_clips_go_whole_with_their_type() {
    let r = rig();
    r.graph.lanes.lock().unwrap().push(studio_lane());
    r.graph.assets.lock().unwrap().insert("v1".into(), json!({"id": "v1", "kind": "video"}));
    *r.graph.original.lock().unwrap() = Some(r.source_file("kept.png", b"KEPT"));
    std::fs::write(r.dir.path().join("b.png"), b"BBB").unwrap();
    std::fs::write(r.dir.path().join("voice.mp3"), b"ID3").unwrap();
    std::fs::write(r.dir.path().join("move.m4v"), b"M4V").unwrap();
    std::fs::write(r.dir.path().join("notes.txt"), b"x").unwrap();
    let base = json!({"action": "generate", "kind": "video", "lane": "studio-x", "options": {"referenceMode": "references"}, "prompt": "p", "path": "o", "wait": false});
    let (body, is_error) = r.run(with(base.clone(), json!({"references": [{"assetId": "a9"}, "b.png"], "clips": [{"assetId": "v1"}, "voice.mp3"]}))).await;
    assert!(!is_error, "{body}");
    assert_eq!((body["referenceCount"].clone(), body["clipCount"].clone()), (json!(2), json!(2)));
    let started = &r.started()[0];
    assert_eq!(started["references"], json!([{"base64": "S0VQVA==", "name": "kept.png"}, {"base64": "QkJC", "name": "b.png"}]));
    assert_eq!(started["mediaReferences"], json!([{"assetId": "v1"}, {"base64": "SUQz", "mime": "audio/mpeg", "name": "voice.mp3"}]));
    let (picked, is_error) = r.run(with(base.clone(), json!({"clips": ["move.m4v"]}))).await;
    assert!(!is_error, "{picked}");
    assert_eq!(r.started()[1]["mediaReferences"], json!([{"base64": "TTRW", "mime": "video/x-m4v", "name": "move.m4v"}]));
    let text = failed(&r, with(base.clone(), json!({"clips": ["notes.txt"]}))).await;
    assert_eq!(text["error"], "clip \"notes.txt\" is not a video or an audio file");
    *r.graph.original.lock().unwrap() = None;
    let gone = failed(&r, with(base, json!({"references": [{"assetId": "a9"}]}))).await;
    assert_eq!(gone["error"], "reference asset \"a9\" is not in the studio");
    assert_eq!(r.started().len(), 2);
}

#[tokio::test]
async fn an_edit_starts_with_its_mask_read_in_and_takes_its_source_prompt_as_title() {
    let r = rig();
    r.graph.assets.lock().unwrap().insert("src-1".into(), json!({"id": "src-1", "kind": "image", "prompt": "a red fox"}));
    std::fs::write(r.dir.path().join("mask.png"), b"MASK").unwrap();
    let edit = json!({"id": "area", "assetId": "src-1", "instruction": "make it blue", "mask": "mask.png"});
    let (body, is_error) = r.run(json!({"action": "generate", "path": "out/fox", "wait": false, "edit": edit})).await;
    assert!(!is_error, "{body}");
    let started = &r.started()[0];
    assert_eq!((started["kind"].clone(), started["prompt"].clone()), (json!("image"), json!("a red fox")));
    assert_eq!(started["edit"], json!({"id": "area", "assetId": "src-1", "instruction": "make it blue", "mask": "TUFTSw=="}));
    let video = failed(&r, json!({"action": "generate", "kind": "video", "path": "o", "edit": {"id": "cutout", "assetId": "src-1"}})).await;
    assert_eq!(video["error"], "an edit makes a picture: omit kind or pass kind image");
}

#[tokio::test]
async fn an_edit_runs_on_a_model_that_makes_it_and_reports_what_ran() {
    let r = rig();
    r.graph.lanes.lock().unwrap().push(studio_lane());
    r.graph.assets.lock().unwrap().insert("src-1".into(), json!({"id": "src-1", "kind": "image", "prompt": "a red fox"}));
    *r.graph.start_answer.lock().unwrap() =
        Some(Ok(json!({"id": "j1", "status": "running", "kind": "image", "lane": "studio-x", "model": "img-upscaler", "options": {"resolution": "2K"}})));
    let edit = json!({"id": "upscale", "assetId": "src-1", "resolution": "2K"});
    let (body, is_error) = r.run(json!({"action": "generate", "wait": false, "edit": edit.clone()})).await;
    assert!(!is_error, "{body}");
    let started = &r.started()[0];
    assert_eq!(
        (started["lane"].clone(), started["model"].clone()),
        (json!("studio-x"), json!("img")),
        "the default model makes no upscale, so the first signed-in model that does runs it"
    );
    assert_eq!(
        (body["lane"].clone(), body["model"].clone(), body["options"].clone(), body["laneSource"].clone()),
        (json!("studio-x"), json!("img-upscaler"), json!({"resolution": "2K"}), json!("only")),
        "the reply names what the start ran, not what was asked"
    );
    for (args, error) in [
        (json!({"options": {"count": 2}}), "an edit takes its settings inside edit; omit options"),
        (json!({"references": ["a.png"]}), "an edit works on its one gallery picture; omit references and clips"),
    ] {
        assert_eq!(failed(&r, with(json!({"action": "generate", "edit": edit.clone()}), args)).await["error"], error);
    }
    assert_eq!(r.started().len(), 1);
}

#[tokio::test]
async fn edit_with_nothing_set_uses_sole_capable_lane_or_asks_and_fails_closed_unattended() {
    let r = rig();
    r.graph.remembered.lock().unwrap().clear();
    r.graph.lanes.lock().unwrap().push(studio_lane());
    r.graph.lanes.lock().unwrap().push(json!({
        "id": "studio-y", "label": "Studio Y", "authType": "api-key", "authenticated": true, "kinds": ["image"],
        "image": {"defaultModel": "img-y", "models": [{"id": "img-y", "label": "Img Y", "controls": {}, "edits": {"upscale": {"resolutions": ["2K"]}}}]},
        "video": null
    }));
    r.graph.assets.lock().unwrap().insert("src-1".into(), json!({"id": "src-1", "kind": "image", "prompt": "a red fox"}));
    let edit = json!({"id": "upscale", "assetId": "src-1", "resolution": "2K"});

    // With two edit-capable lanes and nothing set: interactive refuses with ask-first short list (no code-order pick).
    let ask = failed(&r, json!({"action": "generate", "wait": false, "edit": edit.clone()})).await;
    assert_eq!(ask["code"], json!("MEDIA_DEFAULT_NOT_SET"));
    assert!(ask["error"].as_str().unwrap().contains("Ask the user"), "{ask}");
    assert_eq!(
        ask["lanes"],
        json!([
            {"id": "studio-x", "label": "Studio X", "defaultModel": "img"},
            {"id": "studio-y", "label": "Studio Y", "defaultModel": "img-y"},
        ])
    );
    assert!(r.started().is_empty(), "edit with nothing set must not silently pick a lane");

    // Unattended fails closed naming Settings without listing lanes.
    let unattended = MediaToolService::new(r.graph.clone(), mixdog_rt::testing::tokens().durability_io, Arc::new(|_| "schedule".into()))
        .with_timing(Arc::new(|| 1_000_000), Duration::from_millis(1))
        .with_can_ask(|_| async { false })
        .with_attended(|_| async { false });
    let env = unattended.execute(&json!({"action": "generate", "wait": false, "edit": edit.clone()}), r.dir.path(), "sched_1", &CancellationToken::new()).await;
    assert_eq!(env["isError"], json!(true), "{env}");
    let err: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(err["code"], json!("MEDIA_DEFAULT_NOT_SET"));
    assert!(err["error"].as_str().unwrap().contains("Settings › Media generation"), "{err}");
    assert!(err.get("lanes").is_none());
    assert!(r.started().is_empty());

    // When last-used can make the edit, it runs on that lane with laneSource: remembered.
    r.graph.remembered.lock().unwrap().insert("image".into(), json!({"lane": "studio-y", "model": "img-y"}));
    let (body, is_error) = r.run(json!({"action": "generate", "wait": false, "edit": edit})).await;
    assert!(!is_error, "{body}");
    assert_eq!((body["lane"].as_str(), body["model"].as_str(), body["laneSource"].as_str()), (Some("studio-y"), Some("img-y"), Some("remembered")));

    // A pinned generator that makes no such edit does not run it: the lanes that do are offered instead.
    r.graph.lanes.lock().unwrap().push(json!({
        "id": "studio-z", "label": "Studio Z", "authType": "api-key", "authenticated": true, "kinds": ["image"],
        "image": {"defaultModel": "img-z", "models": [{"id": "img-z", "label": "Img Z", "controls": {}}]},
        "video": null
    }));
    r.graph.pins.lock().unwrap().insert("image".into(), json!({"lane": "studio-z", "model": "img-z"}));
    let before = r.started().len();
    let ask = failed(&r, json!({"action": "generate", "wait": false, "edit": {"id": "upscale", "assetId": "src-1", "resolution": "2K"}})).await;
    assert_eq!(ask["code"], json!("MEDIA_DEFAULT_NOT_SET"), "{ask}");
    assert_eq!(ask["lanes"].as_array().map(Vec::len), Some(2), "{ask}");
    assert_eq!(r.started().len(), before, "nothing starts on the pinned model that cannot make the edit");
}

#[tokio::test]
async fn a_dreamina_rework_runs_off_the_catalog_on_its_source_and_list_names_the_reworks() {
    let r = rig();
    r.graph.lanes.lock().unwrap().push(dreamina_lane());
    *r.graph.original.lock().unwrap() = Some(r.source_file("src.png", b"SRC"));
    r.graph.assets.lock().unwrap().insert("src-1".into(), json!({"id": "src-1", "kind": "image", "prompt": "a red fox"}));
    let rework = json!({"action": "generate", "kind": "image", "lane": "dreamina", "path": "out/big", "wait": false, "references": [{"assetId": "src-1"}]});
    let (body, is_error) = r.run(with(rework.clone(), json!({"model": "edit:upscale", "options": {"resolution": "4K"}}))).await;
    assert!(!is_error, "{body}");
    let started = &r.started()[0];
    assert_eq!(
        (started["model"].clone(), started["options"].clone(), started["prompt"].clone()),
        (json!("edit:upscale"), json!({"resolution": "4K"}), json!("a red fox"))
    );
    assert_eq!(started["references"].as_array().map(Vec::len), Some(1));
    let multi = failed(&r, with(rework.clone(), json!({"model": "edit:upscale", "options": {"resolution": "4K", "count": 2}}))).await;
    assert_eq!(multi["error"], "model \"edit:upscale\" makes one result per run; omit count or pass 1");
    assert_eq!(r.started().len(), 1, "rework with count > 1 must be refused before starting a paid job");
    let two = failed(&r, with(rework, json!({"model": "edit:cutout", "references": [{"assetId": "src-1"}, {"assetId": "src-1"}]}))).await;
    assert_eq!(two["error"], "this model takes at most 1 reference image(s); 2 given");
    let unnamed = failed(&r, json!({"action": "generate", "kind": "image", "model": "edit:upscale", "prompt": "p", "path": "o"})).await;
    assert_eq!(unnamed["error"], "model \"edit:upscale\" is not available for image on a signed-in lane", "a rework runs only on a named Dreamina lane");
    let (listed, _) = r.run(json!({"action": "list", "kind": "video"})).await;
    let dreamina = listed["lanes"].as_array().unwrap().iter().find(|lane| lane["id"] == "dreamina").cloned().unwrap();
    assert_eq!(
        dreamina["reworks"],
        json!([
            {"model": "edit:upscale", "resolution": ["2K", "4K"], "upscaleModel": ["video_upscale_paz"]},
            {"model": "edit:interpolate", "fps": ["30", "60"]},
            {"model": "edit:depth", "resolution": ["480p", "720p"]},
            {"model": "edit:promote"}
        ])
    );
    let upscale = json!({"action": "generate", "kind": "image", "lane": "dreamina", "model": "edit:upscale", "wait": false, "references": [{"assetId": "src-1"}],
        "options": {"mode": "pro", "resolution": "4K", "detail": 70}});
    let (body, is_error) = r.run(upscale).await;
    assert!(!is_error, "{body}");
    assert_eq!(
        r.started().last().unwrap()["options"],
        json!({"mode": "pro", "resolution": "4K", "detail": "70"}),
        "an upscale's own settings reach the rework"
    );
}

#[tokio::test]
async fn price_quotes_what_a_generate_would_spend_without_starting_it() {
    let r = rig();
    let (body, is_error) = r.run(json!({"action": "price", "kind": "image", "lane": "xai", "prompt": "p", "options": {"aspectRatio": "16:9"}})).await;
    assert!(!is_error, "{body}");
    assert_eq!(
        body,
        json!({"ok": true, "lane": "xai", "model": "grok-imagine-image", "laneSource": "requested", "options": {"aspectRatio": "16:9"}, "credits": 85})
    );
    assert_eq!(r.graph.priced.lock().unwrap()[0]["options"], json!({"aspectRatio": "16:9"}));
    assert!(r.started().is_empty());
    let edit = failed(&r, json!({"action": "price", "edit": {"id": "cutout", "assetId": "a"}})).await;
    assert_eq!(edit["error"], "price quotes a generation; an edit names no price before it runs");
}

#[tokio::test]
async fn the_gallery_and_its_boards_answer_through_the_tool() {
    let r = rig();
    let long = "x".repeat(400);
    *r.graph.page.lock().unwrap() = json!({"total": 7, "assets": [{"id": "a1", "kind": "image", "lane": "xai", "model": "m", "prompt": long, "createdAt": 5,
        "boardId": "b1", "file": "image/xai/m/a1.png", "edit": {"id": "cutout", "assetId": "a0"}}]});
    let (page, is_error) = r.run(json!({"action": "assets", "kind": "image", "boardId": "b1", "limit": 10})).await;
    assert!(!is_error, "{page}");
    assert_eq!((page["total"].clone(), page["assets"][0]["assetId"].clone(), page["assets"][0]["edit"].clone()), (json!(7), json!("a1"), json!("cutout")));
    assert!(page["assets"][0].get("file").is_none());
    assert!(page["assets"][0]["prompt"].as_str().unwrap().len() < long.len(), "a row's prompt is shortened");
    let (deleted, _) = r.run(json!({"action": "delete_assets", "ids": ["a1", " "]})).await;
    assert_eq!(deleted, json!({"ok": true, "deleted": ["a1"]}));
    assert_eq!(failed(&r, json!({"action": "delete_assets"})).await["error"], "delete_assets requires ids: the gallery asset ids");
    r.graph.boards.lock().unwrap().push(json!({"id": "b1", "name": "Mood", "createdAt": 1, "count": 2}));
    let (boards, _) = r.run(json!({"action": "boards"})).await;
    assert_eq!(boards, json!({"ok": true, "total": 1, "boards": [{"id": "b1", "name": "Mood", "createdAt": 1, "count": 2}]}));
    let (created, _) = r.run(json!({"action": "create_board", "name": "Refs"})).await;
    assert_eq!(created["board"]["name"], "Refs");
    assert_eq!(failed(&r, json!({"action": "rename_board", "name": "x"})).await["error"], "rename_board requires boardId");
    assert_eq!(
        failed(&r, json!({"action": "set_board", "ids": ["a1"]})).await["error"],
        "set_board requires boardId: the board, or \"\" to take the assets off theirs",
        "a move with no destination changes nothing"
    );
    let (moved, _) = r.run(json!({"action": "set_board", "ids": ["a1"], "boardId": ""})).await;
    assert_eq!(moved, json!({"ok": true, "moved": ["a1"], "boardId": ""}));
    assert_eq!(
        *r.graph.gallery_calls.lock().unwrap(),
        vec![
            GalleryCall::Assets { kind: Some("image".into()), board: "b1".into(), limit: Some(10.0), offset: None },
            GalleryCall::Delete(vec!["a1".into()]),
            GalleryCall::Boards { limit: None, offset: None },
            GalleryCall::CreateBoard("Refs".into()),
            GalleryCall::SetBoard { ids: vec!["a1".into()], board: None },
        ]
    );
    let unknown = failed(&r, json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "boardId": "zz"})).await;
    assert_eq!(unknown["error"], "board \"zz\" is not known; boards lists them");
    assert!(r.started().is_empty());
    let (body, is_error) = r.run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o", "boardId": "b1", "wait": false})).await;
    assert!(!is_error, "{body}");
    assert_eq!(r.started()[0]["boardId"], "b1");
}

#[tokio::test]
async fn jobs_dreamina_and_a_saved_asset_read_back_what_a_rerun_needs() {
    let r = rig();
    let long = "y".repeat(400);
    r.graph.table.lock().unwrap().push(json!({"id": "j7", "status": "running", "kind": "video", "lane": "xai", "model": "m", "prompt": long, "progress": 40}));
    let (jobs, _) = r.run(json!({"action": "jobs"})).await;
    assert_eq!((jobs["total"].clone(), jobs["jobs"][0]["job"].clone(), jobs["jobs"][0]["progress"].clone()), (json!(1), json!("j7"), json!(40)));
    assert!(jobs["jobs"][0]["prompt"].as_str().unwrap().len() < long.len());
    assert_eq!(failed(&r, json!({"action": "dreamina"})).await["error"], "Dreamina is not available on this host.");
    let unreadable = "Mixdog cannot collect these charged runs: the record of job j3's charged Dreamina run could not be read.";
    *r.graph.dreamina.lock().unwrap() = Some(json!({"installed": true, "signedIn": true, "connected": true, "account": {"name": "J", "credits": "58734"},
        "creditLimit": 300, "signIn": {"url": "https://example.test/device"}, "update": null,
        "recovering": [{"job": "j3", "location": "your Dreamina canvas"}], "recoveryError": unreadable}));
    let (status, _) = r.run(json!({"action": "dreamina"})).await;
    assert_eq!((status["creditLimit"].clone(), status["account"]["credits"].clone()), (json!(300), json!("58734")));
    assert!(status.get("signIn").is_none(), "the sign-in flow is the user's");
    assert_eq!((status["recovering"][0]["job"].clone(), status["recoveryError"].clone()), (json!("j3"), json!(unreadable)), "{status}");
    r.graph.assets.lock().unwrap().insert(
        "v-9".into(),
        json!({"id": "v-9", "kind": "video", "lane": "dreamina", "model": "seedance", "prompt": long, "options": {"duration": 5}, "boardId": "b1",
            "credits": 85, "bytes": 2048, "dreaminaDraft": {"projectId": "p", "nodeId": "n", "resolutions": ["720p", "1080p"]}}),
    );
    let (read, is_error) = r.run(json!({"action": "status", "assetId": "v-9"})).await;
    assert!(!is_error, "{read}");
    assert!(read.get("prompt").is_none(), "status by assetId must not echo the input prompt: {read}");
    assert_eq!((read["options"].clone(), read["boardId"].clone()), (json!({"duration": 5}), json!("b1")));
    assert_eq!((read["credits"].clone(), read["bytes"].clone()), (json!(85), json!(2048)), "what the run cost and weighed, as Studio shows it");
    assert_eq!(read["promoteTo"], json!(["720p", "1080p"]));
}

#[tokio::test]
async fn list_filters_by_lane_and_by_model_with_or_without_kind() {
    let r = rig();
    r.graph.lanes.lock().unwrap().push(dreamina_lane());
    r.graph.lanes.lock().unwrap().push(json!({
        "id": "openrouter", "label": "OpenRouter", "authType": "api-key", "authenticated": true, "kinds": ["image"],
        "image": {"defaultModel": "shared-model", "models": [{"id": "shared-model", "label": "Shared OR", "controls": {"aspectRatio": ["1:1"]}}]}, "video": null
    }));
    r.graph.lanes.lock().unwrap()[1]["image"]["models"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "shared-model", "label": "Shared xAI", "controls": {"aspectRatio": ["16:9"]}}));

    // kind + lane filters to only that lane (including its Dreamina reworks) and omits unrelated lanes/default.
    let (dreamina_images, is_error) = r.run(json!({"action": "list", "kind": "image", "lane": "dreamina"})).await;
    assert!(!is_error, "{dreamina_images}");
    assert_eq!(dreamina_images["kind"], "image");
    let listed = dreamina_images["lanes"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "lane filter must return only the requested lane: {dreamina_images}");
    assert_eq!(listed[0]["id"], "dreamina");
    assert_eq!(listed[0]["models"], json!(["seedream"]));
    assert!(listed[0]["reworks"].as_array().is_some_and(|reworks| !reworks.is_empty()));
    assert!(dreamina_images.get("default").is_none());

    // lane + model without kind returns the model's controls and resolved kind rather than the plain lane list.
    let (dreamina_model, is_error) = r.run(json!({"action": "list", "lane": "dreamina", "model": "seedream"})).await;
    assert!(!is_error, "{dreamina_model}");
    assert_eq!(dreamina_model["kind"], "image");
    assert!(dreamina_model.get("lanes").is_none(), "lane+model must not fall back to the plain lane list: {dreamina_model}");
    assert_eq!(dreamina_model["models"].as_array().map(Vec::len), Some(1));
    assert_eq!((dreamina_model["models"][0]["lane"].clone(), dreamina_model["models"][0]["id"].clone()), (json!("dreamina"), json!("seedream")));
    assert_eq!(dreamina_model["models"][0]["controls"]["maxReferences"], json!(4));

    let (xai_video, is_error) = r.run(json!({"action": "list", "lane": "xai", "model": "grok-imagine-video"})).await;
    assert!(!is_error, "{xai_video}");
    assert_eq!(xai_video["kind"], "video");
    assert_eq!(xai_video["models"][0]["lane"], "xai");
    assert_eq!(xai_video["models"][0]["controls"]["durationRange"], json!([1, 15]));

    // kind + lane + model narrows a shared model to the requested lane only.
    let (scoped_shared, is_error) = r.run(json!({"action": "list", "kind": "image", "lane": "xai", "model": "shared-model"})).await;
    assert!(!is_error, "{scoped_shared}");
    assert_eq!(scoped_shared["models"].as_array().map(Vec::len), Some(1));
    assert_eq!(scoped_shared["models"][0]["lane"], "xai");
    assert_eq!(scoped_shared["models"][0]["controls"]["aspectRatio"], json!(["16:9"]));

    // lane alone filters the lane summary; model alone finds the model across kinds.
    let (only_dreamina, is_error) = r.run(json!({"action": "list", "lane": "dreamina"})).await;
    assert!(!is_error, "{only_dreamina}");
    assert_eq!(only_dreamina["lanes"].as_array().map(Vec::len), Some(1));
    assert_eq!(only_dreamina["lanes"][0]["id"], "dreamina");

    let (model_only, is_error) = r.run(json!({"action": "list", "model": "grok-imagine-video"})).await;
    assert!(!is_error, "{model_only}");
    assert_eq!(model_only["kind"], "video");
    assert_eq!(model_only["models"][0]["lane"], "xai");

    // Signed-out lane or model on the wrong lane is refused.
    let unsigned_kind = failed(&r, json!({"action": "list", "kind": "image", "lane": "gemini"})).await;
    assert_eq!(unsigned_kind["error"], "lane \"gemini\" is not signed in or does not generate image");
    let unsigned = failed(&r, json!({"action": "list", "lane": "gemini", "model": "m"})).await;
    assert_eq!(unsigned["error"], "lane \"gemini\" is not signed in");
    let wrong_lane = failed(&r, json!({"action": "list", "lane": "dreamina", "model": "grok-imagine-image"})).await;
    assert_eq!(wrong_lane["error"], "model \"grok-imagine-image\" is not available on dreamina");
    let wrong_lane_kind = failed(&r, json!({"action": "list", "kind": "image", "lane": "xai", "model": "gpt-image-2"})).await;
    assert_eq!(wrong_lane_kind["error"], "model \"gpt-image-2\" is not available on xai for image");
}

#[tokio::test]
async fn agent_generate_leaves_studio_defaults_alone_and_empty_area_mask_tells_agent_why() {
    use base64::Engine as _;
    use mixdog_services::media::{GeneratedMedia, GenerationRequest, MediaGenerator, MediaJobs, MediaStore, ResolvedMedia, StudioGraph, edits};

    fn png_bytes(rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba(rgba));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    struct RealGen {
        lanes: Value,
    }

    #[async_trait]
    impl MediaGenerator for RealGen {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia {
                kind: kind.into(),
                lane: lane.into(),
                model: model.into(),
                max_references: 4,
                request_model: None,
                controls: json!({ "aspectRatio": ["1:1"], "maxReferences": 4 }),
            })
        }
        async fn generate(&self, _request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            Ok(GeneratedMedia::single(png_bytes([0, 0, 255, 255]), "image/png", None, None, None))
        }
        async fn lanes(&self) -> Value {
            self.lanes.clone()
        }
    }

    let data_dir = tempfile::tempdir().unwrap();
    let project_dir = tempfile::tempdir().unwrap();
    let io = mixdog_rt::testing::tokens().durability_io;
    let store = Arc::new(MediaStore::new(data_dir.path(), io));
    store.set_default(&json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2" })).unwrap();

    let catalog = Value::Array(vec![
        json!({
            "id": "openai-oauth", "label": "OpenAI Images", "authType": "oauth", "authenticated": true, "kinds": ["image"],
            "image": {"defaultModel": "gpt-image-2", "models": [{"id": "gpt-image-2", "label": "GPT Image 2", "controls": {"maxReferences": 4, "aspectRatio": ["1:1"]}, "edits": {"area": {}}}]}
        }),
        json!({
            "id": "xai", "label": "Grok Imagine", "authType": "api-key", "authenticated": true, "kinds": ["image"],
            "image": {"defaultModel": "grok-imagine-image", "models": [{"id": "grok-imagine-image", "label": "Grok Imagine Image", "controls": {"maxReferences": 4, "aspectRatio": ["1:1"]}, "edits": {"area": {}}}]}
        }),
    ]);
    let jobs = MediaJobs::new(store.clone(), Arc::new(RealGen { lanes: catalog }), Some(4));
    let graph = Arc::new(StudioGraph { jobs: jobs.clone(), store: store.clone(), accounts: None, dreamina: None });
    let service = MediaToolService::new(graph, io, Arc::new(|_| "lead".into())).with_timing(Arc::new(|| 1_000_000), Duration::from_millis(5));

    // Agent generate on xai updates the per-kind last-used model so Studio and Auto follow it.
    let env = service
        .execute(
            &json!({ "action": "generate", "kind": "image", "lane": "xai", "model": "grok-imagine-image", "prompt": "a lamp" }),
            project_dir.path(),
            "sess_agent",
            &CancellationToken::new(),
        )
        .await;
    assert_ne!(env["isError"], json!(true), "{env}");
    let generated: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    let asset_id = generated["assetId"].as_str().unwrap().to_owned();
    assert_eq!(
        store.get_default(Some(&json!("image"))),
        json!({ "kind": "image", "lane": "xai", "model": "grok-imagine-image" }),
        "a completed agent media generate updates last-used in defaults.json"
    );

    // An area edit with an all-transparent mask explains what is wrong with the mask to the agent,
    // while Studio's direct startMediaJob keeps its own wording.
    let empty_mask = png_bytes([0, 0, 0, 0]);
    std::fs::write(project_dir.path().join("empty-mask.png"), &empty_mask).unwrap();
    let env = service
        .execute(
            &json!({
                "action": "generate",
                "edit": { "id": "area", "assetId": asset_id, "instruction": "make it red", "mask": "empty-mask.png" }
            }),
            project_dir.path(),
            "sess_agent",
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(env["isError"], json!(true), "{env}");
    let body: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["code"], "MEDIA_EDIT_INVALID");
    assert_eq!(body["error"], edits::AGENT_EMPTY_MASK_ERROR);
    assert_ne!(body["error"], edits::STUDIO_EMPTY_MASK_ERROR);

    let studio_err = jobs
        .start(&json!({
            "lane": "openai-oauth",
            "kind": "image",
            "model": "gpt-image-2",
            "prompt": "a lamp",
            "edit": {
                "id": "area",
                "assetId": asset_id,
                "instruction": "make it red",
                "mask": base64::engine::general_purpose::STANDARD.encode(&empty_mask)
            }
        }))
        .await
        .unwrap_err();
    assert_eq!(studio_err.code.as_deref(), Some("MEDIA_EDIT_INVALID"));
    assert_eq!(studio_err.message, edits::STUDIO_EMPTY_MASK_ERROR);
}

#[tokio::test]
async fn auto_last_used_pin_unset_ask_and_unattended_end_to_end_for_image_and_video() {
    use mixdog_services::media::{GeneratedMedia, GenerationRequest, MediaGenerator, MediaJobs, MediaStore, ResolvedMedia, StudioGraph};

    struct ToggleGen {
        lanes: Mutex<Value>,
        fail: Mutex<bool>,
    }

    #[async_trait]
    impl MediaGenerator for ToggleGen {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia {
                kind: kind.into(),
                lane: lane.into(),
                model: model.into(),
                max_references: 4,
                request_model: None,
                controls: json!({ "aspectRatio": ["1:1"] }),
            })
        }
        async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            if *self.fail.lock().unwrap() {
                return Err(MediaFailure::new("upstream failed", "UPSTREAM"));
            }
            let (bytes, mime) = if request.resolved.kind == "video" {
                (b"\x00\x00\x00\x18ftypmp42".to_vec(), "video/mp4")
            } else {
                (b"\x89PNG\r\n\x1a\nPNG".to_vec(), "image/png")
            };
            Ok(GeneratedMedia::single(bytes, mime, None, None, None))
        }
        async fn lanes(&self) -> Value {
            self.lanes.lock().unwrap().clone()
        }
    }

    async fn wait_job(jobs: &MediaJobs, id: &str) -> Value {
        let mut rx = jobs.subscribe();
        loop {
            if let Some(snap) = jobs.get(id)
                && !matches!(snap["status"].as_str(), Some("running" | "queued"))
            {
                return snap;
            }
            let _ = rx.recv().await;
        }
    }

    let data_dir = tempfile::tempdir().unwrap();
    let project_dir = tempfile::tempdir().unwrap();
    let io = mixdog_rt::testing::tokens().durability_io;
    let store = Arc::new(MediaStore::new(data_dir.path(), io));

    // Catalog order puts grok-oauth ahead of openai-oauth and dreamina (no ChatGPT-first privilege).
    let catalog = Value::Array(vec![
        json!({
            "id": "grok-oauth", "label": "Grok Imagine", "authType": "oauth", "authenticated": true, "kinds": ["image", "video"],
            "image": {"defaultModel": "grok-imagine-image", "models": [{"id": "grok-imagine-image", "label": "Grok Imagine Image", "controls": {}}]},
            "video": {"defaultModel": "grok-imagine-video", "models": [{"id": "grok-imagine-video", "label": "Grok Imagine Video", "controls": {}}]}
        }),
        json!({
            "id": "openai-oauth", "label": "OpenAI Images", "authType": "oauth", "authenticated": true, "kinds": ["image"],
            "image": {"defaultModel": "gpt-image-2", "models": [{"id": "gpt-image-2", "label": "GPT Image 2", "controls": {"maxReferences": 4}}]}
        }),
        json!({
            "id": "dreamina", "label": "Dreamina", "authType": "connector", "authenticated": true, "kinds": ["image", "video"],
            "image": {"defaultModel": "seedream_4.5", "models": [
                {"id": "seedream_4.5", "label": "Seedream 4.5", "controls": {"aspectRatio": ["1:1"]}},
                {"id": "jm_image_model_gg_bp_3", "label": "Nano Banana 3", "controls": {"aspectRatio": ["1:1"]}}
            ]},
            "video": {"defaultModel": "seedance-2", "models": [
                {"id": "seedance-2", "label": "Seedance 2.0", "controls": {}},
                {"id": "seedance-2-mini", "label": "Seedance 2.0 Mini", "controls": {}}
            ]}
        }),
    ]);
    let generator = Arc::new(ToggleGen { lanes: Mutex::new(catalog), fail: Mutex::new(false) });
    let jobs = MediaJobs::new(store.clone(), generator.clone(), Some(4));
    let graph = Arc::new(StudioGraph { jobs: jobs.clone(), store: store.clone(), accounts: None, dreamina: None });
    let interactive = MediaToolService::new(graph.clone(), io, Arc::new(|_| "lead".into()))
        .with_timing(Arc::new(|| 1_000_000), Duration::from_millis(5))
        .with_can_ask(|_| async { true });
    let unattended = MediaToolService::new(graph, io, Arc::new(|_| "schedule".into()))
        .with_timing(Arc::new(|| 1_000_000), Duration::from_millis(5))
        .with_can_ask(|_| async { false })
        .with_attended(|_| async { false });

    // 1. Nothing set -> interactive omitted-model generate refuses with coded ask-first and short lane list in catalog order.
    for kind in ["image", "video"] {
        let env =
            interactive.execute(&json!({ "action": "generate", "kind": kind, "prompt": "p" }), project_dir.path(), "sess_1", &CancellationToken::new()).await;
        assert_eq!(env["isError"], json!(true), "{env}");
        let body: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!((body["ok"].clone(), body["code"].clone()), (json!(false), json!("MEDIA_DEFAULT_NOT_SET")));
        let msg = body["error"].as_str().unwrap();
        assert!(msg.contains("Ask the user") && msg.contains("ask_user") && msg.contains("more than four"), "must use ask-first form: {body}");
        let expected_lanes = if kind == "image" {
            json!([
                {"id": "grok-oauth", "label": "Grok Imagine", "defaultModel": "grok-imagine-image"},
                {"id": "openai-oauth", "label": "OpenAI Images", "defaultModel": "gpt-image-2"},
                {"id": "dreamina", "label": "Dreamina", "defaultModel": "seedream_4.5"},
            ])
        } else {
            json!([
                {"id": "grok-oauth", "label": "Grok Imagine", "defaultModel": "grok-imagine-video"},
                {"id": "dreamina", "label": "Dreamina", "defaultModel": "seedance-2"},
            ])
        };
        assert_eq!(body["lanes"], expected_lanes, "short choice list carries id, label, and defaultModel only");
        assert!(jobs.list().is_empty(), "must not start a job when default is unset");

        // Unattended with nothing set -> clear error naming Settings › Media generation and reporting back, never listing generators.
        let env =
            unattended.execute(&json!({ "action": "generate", "kind": kind, "prompt": "p" }), project_dir.path(), "sched_1", &CancellationToken::new()).await;
        assert_eq!(env["isError"], json!(true), "{env}");
        let err: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(err["code"], "MEDIA_DEFAULT_NOT_SET");
        let err_msg = err["error"].as_str().unwrap();
        assert!(err_msg.contains("Settings › Media generation") && err_msg.contains("delegated agent"), "{err}");
        assert!(!err_msg.contains("pass lane"), "unattended error must not suggest passing lane/model: {err}");
        assert!(err.get("lanes").is_none(), "unattended error must not attach generators to pick from: {err}");
        assert!(jobs.list().is_empty(), "unattended must not start a job when default is unset");
    }

    // 2. User picks a generator and generates once -> next omitted-model call uses it and Studio hydrates it.
    let env = interactive
        .execute(
            &json!({ "action": "generate", "kind": "image", "lane": "dreamina", "model": "jm_image_model_gg_bp_3", "prompt": "first" }),
            project_dir.path(),
            "sess_1",
            &CancellationToken::new(),
        )
        .await;
    assert_ne!(env["isError"], json!(true), "{env}");
    assert_eq!(store.get_default(Some(&json!("image"))), json!({ "kind": "image", "lane": "dreamina", "model": "jm_image_model_gg_bp_3" }));
    assert_eq!(store.get_pins()["image"], Value::Null, "generation records last-used, not a Settings pin");

    // An unattended generation with an explicit lane/model runs without overwriting last-used.
    let env = unattended
        .execute(
            &json!({ "action": "generate", "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2", "prompt": "scheduled explicit" }),
            project_dir.path(),
            "sched_1",
            &CancellationToken::new(),
        )
        .await;
    assert_ne!(env["isError"], json!(true), "{env}");
    assert_eq!(
        store.get_default(Some(&json!("image"))),
        json!({ "kind": "image", "lane": "dreamina", "model": "jm_image_model_gg_bp_3" }),
        "unattended generation must never record last-used"
    );

    let env = interactive
        .execute(&json!({ "action": "generate", "kind": "image", "prompt": "second" }), project_dir.path(), "sess_1", &CancellationToken::new())
        .await;
    assert_ne!(env["isError"], json!(true), "{env}");
    let reply: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        (reply["lane"].as_str(), reply["model"].as_str(), reply["laneSource"].as_str()),
        (Some("dreamina"), Some("jm_image_model_gg_bp_3"), Some("remembered"))
    );

    // 3. Studio generation with X -> Auto resolves X and Studio/get_default shows X (image and video).
    let img_job = jobs.start(&json!({ "kind": "image", "lane": "grok-oauth", "model": "grok-imagine-image", "prompt": "lantern" })).await.unwrap();
    assert_eq!(wait_job(&jobs, img_job["id"].as_str().unwrap()).await["status"], "done");
    assert_eq!(store.get_default(Some(&json!("image"))), json!({ "kind": "image", "lane": "grok-oauth", "model": "grok-imagine-image" }));
    let env =
        interactive.execute(&json!({ "action": "generate", "kind": "image", "prompt": "fox" }), project_dir.path(), "sess_2", &CancellationToken::new()).await;
    let reply: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        (reply["lane"].as_str(), reply["model"].as_str(), reply["laneSource"].as_str()),
        (Some("grok-oauth"), Some("grok-imagine-image"), Some("remembered"))
    );

    let vid_job = jobs.start(&json!({ "kind": "video", "lane": "dreamina", "model": "seedance-2-mini", "prompt": "waves" })).await.unwrap();
    assert_eq!(wait_job(&jobs, vid_job["id"].as_str().unwrap()).await["status"], "done");
    assert_eq!(store.get_default(Some(&json!("video"))), json!({ "kind": "video", "lane": "dreamina", "model": "seedance-2-mini" }));
    let env = interactive
        .execute(&json!({ "action": "generate", "kind": "video", "prompt": "clouds" }), project_dir.path(), "sess_2", &CancellationToken::new())
        .await;
    let reply: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        (reply["lane"].as_str(), reply["model"].as_str(), reply["laneSource"].as_str()),
        (Some("dreamina"), Some("seedance-2-mini"), Some("remembered"))
    );

    // 4. Agent media generation with Y -> Auto resolves Y and Studio/get_default shows Y (image and video).
    let env = interactive
        .execute(
            &json!({ "action": "generate", "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2", "prompt": "cup" }),
            project_dir.path(),
            "sess_3",
            &CancellationToken::new(),
        )
        .await;
    assert_ne!(env["isError"], json!(true), "{env}");
    assert_eq!(store.get_default(Some(&json!("image"))), json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2" }));
    let env = interactive
        .execute(
            &json!({ "action": "generate", "kind": "video", "lane": "grok-oauth", "model": "grok-imagine-video", "prompt": "rain" }),
            project_dir.path(),
            "sess_3",
            &CancellationToken::new(),
        )
        .await;
    assert_ne!(env["isError"], json!(true), "{env}");
    assert_eq!(store.get_default(Some(&json!("video"))), json!({ "kind": "video", "lane": "grok-oauth", "model": "grok-imagine-video" }));

    // 5. Explicit pin P -> omitted-model call uses P while generations with X leave the pin fixed and still update last-used underneath.
    store.set_pin(&json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2", "account": "" })).unwrap();
    let img_job = jobs.start(&json!({ "kind": "image", "lane": "dreamina", "model": "jm_image_model_gg_bp_3", "prompt": "under pin" })).await.unwrap();
    assert_eq!(wait_job(&jobs, img_job["id"].as_str().unwrap()).await["status"], "done");
    assert_eq!(store.get_pins()["image"], json!({ "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2", "account": "" }), "pin stays fixed");
    assert_eq!(
        store.get_default(Some(&json!("image"))),
        json!({ "kind": "image", "lane": "dreamina", "model": "jm_image_model_gg_bp_3" }),
        "last-used updates underneath"
    );
    let env = interactive
        .execute(&json!({ "action": "generate", "kind": "image", "prompt": "uses pin" }), project_dir.path(), "sess_4", &CancellationToken::new())
        .await;
    let reply: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!((reply["lane"].as_str(), reply["model"].as_str(), reply["laneSource"].as_str()), (Some("openai-oauth"), Some("gpt-image-2"), Some("pinned")));

    // Returning Settings to Auto resumes using last-used: the generation the pin just ran.
    store.set_pin(&json!({ "kind": "image", "lane": "" })).unwrap();
    let env = interactive
        .execute(&json!({ "action": "generate", "kind": "image", "prompt": "back to auto" }), project_dir.path(), "sess_4", &CancellationToken::new())
        .await;
    let reply: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        (reply["lane"].as_str(), reply["model"].as_str(), reply["laneSource"].as_str()),
        (Some("openai-oauth"), Some("gpt-image-2"), Some("remembered"))
    );

    // A Studio generation makes Dreamina the last-used generator again.
    let again = jobs.start(&json!({ "kind": "image", "lane": "dreamina", "model": "jm_image_model_gg_bp_3", "prompt": "studio again" })).await.unwrap();
    assert_eq!(wait_job(&jobs, again["id"].as_str().unwrap()).await["status"], "done");

    // 6. Failed generation records nothing.
    *generator.fail.lock().unwrap() = true;
    let failed_job = jobs.start(&json!({ "kind": "image", "lane": "grok-oauth", "model": "grok-imagine-image", "prompt": "broken" })).await.unwrap();
    assert_eq!(wait_job(&jobs, failed_job["id"].as_str().unwrap()).await["status"], "failed");
    assert_eq!(store.get_default(Some(&json!("image"))), json!({ "kind": "image", "lane": "dreamina", "model": "jm_image_model_gg_bp_3" }));

    // 7. Signing out of the last-used lane names the generator and reason without asking for or overwriting a replacement.
    *generator.fail.lock().unwrap() = false;
    generator.lanes.lock().unwrap()[2]["authenticated"] = json!(false);
    generator.lanes.lock().unwrap()[2]["kinds"] = json!([]);
    let env = interactive
        .execute(&json!({ "action": "generate", "kind": "image", "prompt": "signed out last-used" }), project_dir.path(), "sess_5", &CancellationToken::new())
        .await;
    assert_eq!(env["isError"], json!(true), "{env}");
    let signed_out: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(signed_out["error"], "The last-used image generator (Dreamina (dreamina/jm_image_model_gg_bp_3)) cannot run now: not signed in.");
    assert!(signed_out.get("lanes").is_none());
    assert_eq!(store.get_default(Some(&json!("image"))), json!({ "kind": "image", "lane": "dreamina", "model": "jm_image_model_gg_bp_3" }));

    // 8. Transient catalog failure on the last-used lane names the generator and error without overwriting last-used.
    generator.lanes.lock().unwrap()[2]["authenticated"] = json!(true);
    generator.lanes.lock().unwrap()[2]["catalogError"] = json!("Token expired");
    generator.lanes.lock().unwrap()[2]["catalogErrorCode"] = json!("AUTH_EXPIRED");
    let env = interactive
        .execute(
            &json!({ "action": "generate", "kind": "image", "prompt": "catalog failed last-used" }),
            project_dir.path(),
            "sess_6",
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(env["isError"], json!(true), "{env}");
    let broken: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        broken["error"],
        "The last-used image generator (Dreamina (dreamina/jm_image_model_gg_bp_3)) cannot run now: its model list could not be loaded (Token expired)."
    );
    assert_eq!(broken["code"], json!("AUTH_EXPIRED"));
    assert!(broken.get("lanes").is_none());
    assert_eq!(store.get_default(Some(&json!("image"))), json!({ "kind": "image", "lane": "dreamina", "model": "jm_image_model_gg_bp_3" }));
}

#[tokio::test]
async fn single_result_model_tells_agent_which_model_makes_one_result_per_run() {
    let r = rig();
    r.graph.lanes.lock().unwrap()[1]["image"]["models"][0]["controls"]["maxCount"] = json!(10);

    let refused_chatgpt =
        failed(&r, json!({"action": "generate", "kind": "image", "lane": "openai-oauth", "prompt": "p", "path": "o.png", "options": {"count": 2}})).await;
    assert_eq!(refused_chatgpt["error"], "model \"gpt-image-2\" makes one result per run; omit count or pass 1");

    // On xai, the video model makes one result per run while the image model on the same lane allows up to 10.
    let refused_xai_video =
        failed(&r, json!({"action": "generate", "kind": "video", "lane": "xai", "prompt": "p", "path": "o.mp4", "options": {"count": 2}})).await;
    assert_eq!(refused_xai_video["error"], "model \"grok-imagine-video\" makes one result per run; omit count or pass 1");
    assert!(r.started().is_empty());

    assert_eq!(started_options(&r, json!({"kind": "image", "lane": "xai", "options": {"count": 2}})).await, json!({"count": 2}));
    // Passing count: 1 explicitly on a single-result model is still accepted without sending count.
    assert_eq!(started_options(&r, json!({"kind": "image", "lane": "openai-oauth", "options": {"count": 1}})).await, json!({}));
}

#[tokio::test]
async fn status_by_asset_id_or_expired_job_omits_input_prompt_and_keeps_poll_metadata() {
    let r = rig();
    *r.graph.original.lock().unwrap() = Some(r.source_file("clip.mp4", b"\x00\x00\x00\x18ftypmp42"));
    let prompt = format!("secret-prompt-marker {}", "a".repeat(4000));
    r.graph.assets.lock().unwrap().insert(
        "a-old".into(),
        json!({
            "id": "a-old", "jobId": "expired-1", "kind": "video", "lane": "dreamina", "model": "seedance",
            "prompt": prompt, "revisedPrompt": prompt, "options": {"duration": 5}, "credits": 42, "bytes": 1024,
            "boardId": "b1", "dreaminaDraft": {"projectId": "p", "nodeId": "n", "resolutions": ["1080p"]}
        }),
    );

    for (args, expected_out) in [
        (json!({"action": "status", "assetId": "a-old", "path": "out/by-asset"}), "by-asset.mp4"),
        (json!({"action": "status", "job": "expired-1", "path": "out/by-job"}), "by-job.mp4"),
    ] {
        let env = r.service.execute(&args, r.dir.path(), "sess_1", &CancellationToken::new()).await;
        assert_ne!(env["isError"], json!(true), "{env}");
        let raw = env["content"][0]["text"].as_str().unwrap();
        assert!(!raw.contains("secret-prompt-marker"), "status poll must not echo input prompt: {raw}");
        let body: Value = serde_json::from_str(raw).unwrap();
        assert!(body.get("prompt").is_none(), "{body}");
        assert!(body.get("revisedPrompt").is_none(), "unchanged revisedPrompt must be omitted: {body}");
        assert_eq!(
            (body["status"].clone(), body["assetId"].clone(), body["credits"].clone(), body["bytes"].clone(), body["promoteTo"].clone()),
            (json!("done"), json!("a-old"), json!(42), json!(1024), json!(["1080p"]))
        );
        assert_eq!(body["output"], r.dir.path().join("out").join(expected_out).to_string_lossy().as_ref());
    }

    r.graph.assets.lock().unwrap().get_mut("a-old").unwrap()["revisedPrompt"] = json!("provider refined");
    let (revised, is_error) = r.run(json!({"action": "status", "assetId": "a-old"})).await;
    assert!(!is_error, "{revised}");
    assert!(revised.get("prompt").is_none());
    assert_eq!(revised["revisedPrompt"], "provider refined");
}

#[tokio::test]
async fn jobs_action_pages_with_default_and_max_bounds() {
    let r = rig();
    {
        let mut table = r.graph.table.lock().unwrap();
        for i in 0..250 {
            table.push(json!({"id": format!("j-{i}"), "status": "done", "kind": "image", "lane": "xai", "model": "m", "prompt": "p", "progress": 100}));
        }
    }

    let (default_page, is_error) = r.run(json!({"action": "jobs"})).await;
    assert!(!is_error, "{default_page}");
    assert_eq!(default_page["total"], 250);
    let default_rows = default_page["jobs"].as_array().unwrap();
    assert_eq!(default_rows.len(), 60);
    assert_eq!((default_rows[0]["job"].as_str(), default_rows[59]["job"].as_str()), (Some("j-0"), Some("j-59")));

    let (clamped, is_error) = r.run(json!({"action": "jobs", "limit": 500})).await;
    assert!(!is_error, "{clamped}");
    assert_eq!(clamped["total"], 250);
    assert_eq!(clamped["jobs"].as_array().map(Vec::len), Some(200));

    let (tail, is_error) = r.run(json!({"action": "jobs", "limit": 10, "offset": 245})).await;
    assert!(!is_error, "{tail}");
    assert_eq!(tail["total"], 250);
    let tail_rows = tail["jobs"].as_array().unwrap();
    assert_eq!(tail_rows.len(), 5);
    assert_eq!((tail_rows[0]["job"].as_str(), tail_rows[4]["job"].as_str()), (Some("j-245"), Some("j-249")));
}

#[tokio::test]
async fn boards_action_pages_through_media_store_and_generate_finds_boards_past_first_page() {
    use mixdog_services::media::{GeneratedMedia, GenerationRequest, MediaGenerator, MediaJobs, MediaStore, ResolvedMedia, StudioGraph};

    struct StubGen {
        lanes: Value,
    }
    #[async_trait]
    impl MediaGenerator for StubGen {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
        }
        async fn generate(&self, _: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            Ok(GeneratedMedia::single(b"\x89PNG\r\n\x1a\nDATA".to_vec(), "image/png", None, None, None))
        }
        async fn lanes(&self) -> Value {
            self.lanes.clone()
        }
    }

    let data_dir = tempfile::tempdir().unwrap();
    let project_dir = tempfile::tempdir().unwrap();
    let io = mixdog_rt::testing::tokens().durability_io;
    // Written as one `boards.json`: 210 `create_board` calls are 210 locked durable writes.
    let created_ids: Vec<String> = (0..210).map(|i| format!("b-{i}")).collect();
    let boards: Vec<Value> = created_ids.iter().enumerate().map(|(i, id)| json!({"id": id, "name": format!("Board {i}"), "createdAt": 1_000 + i})).collect();
    std::fs::create_dir_all(data_dir.path().join("media")).unwrap();
    std::fs::write(data_dir.path().join("media").join("boards.json"), json!({"version": 1, "boards": boards}).to_string()).unwrap();
    let store = Arc::new(MediaStore::new(data_dir.path(), io));
    // Studio's unpaged list_boards stays intact (total = asset count, every board returned).
    let studio_boards = store.list_boards().unwrap();
    assert_eq!((studio_boards["total"].as_u64(), studio_boards["boards"].as_array().map(Vec::len)), (Some(0), Some(210)));

    let jobs = MediaJobs::new(store.clone(), Arc::new(StubGen { lanes: Value::Array(lanes()) }), Some(4));
    let graph = Arc::new(StudioGraph { jobs, store, accounts: None, dreamina: None });
    let service = MediaToolService::new(graph, io, Arc::new(|_| "lead".into())).with_timing(Arc::new(|| 1_000_000), Duration::from_millis(1));
    let run = |args: Value| {
        let service = &service;
        let cwd = project_dir.path();
        async move {
            let env = service.execute(&args, cwd, "sess_1", &CancellationToken::new()).await;
            let body: Value = serde_json::from_str(env["content"][0]["text"].as_str().unwrap()).unwrap();
            (body, env["isError"] == json!(true))
        }
    };

    let (default_page, is_error) = run(json!({"action": "boards"})).await;
    assert!(!is_error, "{default_page}");
    let default_rows = default_page["boards"].as_array().unwrap();
    assert_eq!((default_page["total"].as_u64(), default_rows.len()), (Some(210), 60));
    assert_eq!(default_rows[0]["id"], created_ids[209], "newest board first");

    let (clamped, is_error) = run(json!({"action": "boards", "limit": 500})).await;
    assert!(!is_error, "{clamped}");
    assert_eq!((clamped["total"].as_u64(), clamped["boards"].as_array().map(Vec::len)), (Some(210), Some(200)));

    let (tail, is_error) = run(json!({"action": "boards", "limit": 20, "offset": 200})).await;
    assert!(!is_error, "{tail}");
    let tail_rows = tail["boards"].as_array().unwrap();
    assert_eq!((tail["total"].as_u64(), tail_rows.len()), (Some(210), 10));
    assert_eq!((tail_rows[0]["id"].clone(), tail_rows[9]["id"].clone()), (json!(created_ids[9]), json!(created_ids[0])));

    // board_of pages across all boards so targeting the oldest board (past index 200) still works.
    let (started, is_error) =
        run(json!({"action": "generate", "kind": "image", "lane": "openai-oauth", "prompt": "a lamp", "boardId": created_ids[0], "wait": false})).await;
    assert!(!is_error, "{started}");

    let (missing, is_error) =
        run(json!({"action": "generate", "kind": "image", "lane": "openai-oauth", "prompt": "a lamp", "boardId": "no-such-board", "wait": false})).await;
    assert!(is_error);
    assert_eq!(missing["error"], "board \"no-such-board\" is not known; boards lists them");
}

#[tokio::test]
async fn list_omits_model_voices_by_default_and_pages_them_on_explicit_request() {
    let r = rig();
    let many_voices: Vec<Value> = (0..220).map(|i| json!({"id": format!("v-{i}"), "label": format!("Voice {i} · bright")})).collect();
    r.graph.lanes.lock().unwrap().push(json!({
        "id": "speech-x", "label": "Speech X", "authType": "api-key", "authenticated": true, "kinds": ["video", "audio"],
        "video": {"defaultModel": "vid", "models": [{"id": "vid", "label": "Vid", "controls": {"voices": many_voices, "maxVoices": 3, "durationRange": [1, 10]}}]},
        "audio": {"defaultModel": "tts", "models": [{"id": "tts", "label": "TTS", "controls": {"voices": many_voices, "voiceRequired": true, "maxReferences": 0}}]}
    }));

    // Default kind catalog hides the voice array and reports only voiceCount.
    let (audio_list, is_error) = r.run(json!({"action": "list", "kind": "audio"})).await;
    assert!(!is_error, "{audio_list}");
    assert!(audio_list["default"]["controls"].get("voices").is_none(), "default list must omit voices: {audio_list}");
    assert_eq!(audio_list["default"]["controls"]["voiceCount"], 220);

    // Narrowing to a model without voices:true still omits voices so inspecting controls stays small.
    for args in [json!({"action": "list", "kind": "audio", "model": "tts"}), json!({"action": "list", "kind": "video", "lane": "speech-x", "model": "vid"})] {
        let (body, is_error) = r.run(args).await;
        assert!(!is_error, "{body}");
        assert!(body["models"][0]["controls"].get("voices").is_none(), "{body}");
        assert_eq!(body["models"][0]["controls"]["voiceCount"], 220);
    }

    // Explicit voices:true returns paged voices (default 60, max 200) alongside voiceCount.
    let (default_voices, is_error) = r.run(json!({"action": "list", "kind": "audio", "model": "tts", "voices": true})).await;
    assert!(!is_error, "{default_voices}");
    let rows = default_voices["models"][0]["controls"]["voices"].as_array().unwrap();
    assert_eq!((default_voices["models"][0]["controls"]["voiceCount"].as_u64(), rows.len()), (Some(220), 60));
    assert_eq!((rows[0]["id"].as_str(), rows[59]["id"].as_str()), (Some("v-0"), Some("v-59")));

    let (clamped, is_error) = r.run(json!({"action": "list", "kind": "audio", "model": "tts", "voices": true, "limit": 500})).await;
    assert!(!is_error, "{clamped}");
    assert_eq!(clamped["models"][0]["controls"]["voices"].as_array().map(Vec::len), Some(200));

    let (tail, is_error) = r.run(json!({"action": "list", "kind": "audio", "model": "tts", "voices": true, "limit": 15, "offset": 210})).await;
    assert!(!is_error, "{tail}");
    let tail_rows = tail["models"][0]["controls"]["voices"].as_array().unwrap();
    assert_eq!(tail_rows.len(), 10);
    assert_eq!((tail_rows[0]["id"].as_str(), tail_rows[9]["id"].as_str()), (Some("v-210"), Some("v-219")));

    // Explicit voices:true with kind (no lane/model) pages default.controls.voices.
    let (default_with_voices, is_error) = r.run(json!({"action": "list", "kind": "audio", "voices": true, "limit": 5})).await;
    assert!(!is_error, "{default_with_voices}");
    assert_eq!(default_with_voices["default"]["controls"]["voiceCount"], 220);
    assert_eq!(default_with_voices["default"]["controls"]["voices"].as_array().map(Vec::len), Some(5));

    // Requesting voices without a scope that returns controls is refused cleanly.
    assert_eq!(failed(&r, json!({"action": "list", "voices": true})).await["error"], "voices requires model (or kind without lane)");
    assert_eq!(
        failed(&r, json!({"action": "list", "kind": "audio", "lane": "speech-x", "voices": true})).await["error"],
        "voices requires model (or kind without lane)"
    );

    // generate still validates against the full unpaged voice list (voice past index 200 succeeds).
    let (generated, is_error) = r
        .run(json!({"action": "generate", "kind": "audio", "lane": "speech-x", "model": "tts", "prompt": "hi", "options": {"voice": "v-215"}, "wait": false}))
        .await;
    assert!(!is_error, "{generated}");
    assert_eq!(r.started()[0]["options"]["voice"], "v-215");
}

#[tokio::test]
async fn cancel_reports_truth_for_already_submitted_dreamina_runs() {
    let r = rig();

    // Running Dreamina run already submitted (progress >= 5 / 10): not canceled, already submitted, still charged.
    r.job("d-sub", vec![json!({"id": "d-sub", "lane": "dreamina", "kind": "video", "model": "seedance", "status": "running", "progress": 10})]);
    let (submitted, is_error) = r.run(json!({"action": "cancel", "job": "d-sub"})).await;
    assert!(!is_error, "{submitted}");
    assert_eq!(
        (submitted["ok"].clone(), submitted["canceled"].clone(), submitted["alreadySubmitted"].clone(), submitted["code"].clone()),
        (json!(false), json!(false), json!(true), json!("MEDIA_ALREADY_SUBMITTED"))
    );
    let err = submitted["error"].as_str().unwrap();
    assert!(err.contains("not canceled") && err.contains("already submitted") && err.contains("charged"), "{err}");
    assert_eq!(*r.graph.canceled.lock().unwrap(), vec!["d-sub"], "still tells the graph to stop waiting");

    // Dreamina run that settles directly to failed MEDIA_ALREADY_SUBMITTED on cancel reports the same truth.
    r.job(
        "d-settled",
        vec![
            json!({"id": "d-settled", "lane": "dreamina", "status": "running", "progress": 0}),
            json!({"id": "d-settled", "lane": "dreamina", "status": "failed", "errorCode": "MEDIA_ALREADY_SUBMITTED", "error": "already started"}),
        ],
    );
    let (settled, is_error) = r.run(json!({"action": "cancel", "job": "d-settled"})).await;
    assert!(!is_error, "{settled}");
    assert_eq!(
        (settled["ok"].clone(), settled["canceled"].clone(), settled["alreadySubmitted"].clone(), settled["code"].clone()),
        (json!(false), json!(false), json!(true), json!("MEDIA_ALREADY_SUBMITTED"))
    );
    assert!(settled["error"].as_str().unwrap().contains("charged"), "{settled}");

    // Queued or pre-submission (progress 0) Dreamina runs are genuinely cancelable.
    r.job("d-queued", vec![json!({"id": "d-queued", "lane": "dreamina", "status": "queued", "progress": 0})]);
    let (queued, is_error) = r.run(json!({"action": "cancel", "job": "d-queued"})).await;
    assert!(!is_error, "{queued}");
    assert_eq!((queued["ok"].clone(), queued["canceled"].clone()), (json!(true), json!(true)));
    assert!(queued.get("alreadySubmitted").is_none());

    r.job("d-pre", vec![json!({"id": "d-pre", "lane": "dreamina", "status": "running", "progress": 0})]);
    let (pre, is_error) = r.run(json!({"action": "cancel", "job": "d-pre"})).await;
    assert!(!is_error, "{pre}");
    assert_eq!((pre["ok"].clone(), pre["canceled"].clone()), (json!(true), json!(true)));
    assert!(pre.get("alreadySubmitted").is_none());

    // Already-finished Dreamina job (status done, progress 100) is not flagged as alreadySubmitted.
    r.job("d-done", vec![json!({"id": "d-done", "lane": "dreamina", "status": "done", "progress": 100})]);
    *r.graph.cancel_answer.lock().unwrap() = Some(json!({"id": "d-done", "canceled": false}));
    let (done, is_error) = r.run(json!({"action": "cancel", "job": "d-done"})).await;
    assert!(!is_error, "{done}");
    assert_eq!((done["ok"].clone(), done["canceled"].clone(), done["status"].clone()), (json!(true), json!(false), json!("done")));
    assert!(done.get("alreadySubmitted").is_none());
    assert!(done.get("code").is_none());
}

#[tokio::test]
async fn kept_expand_warning_surfaces_in_generate_edit_and_status_views() {
    let r = rig();
    r.graph.lanes.lock().unwrap()[0]["image"]["models"][0]["edits"] = json!({"expand": {"ratios": ["16:9"]}});
    r.graph.assets.lock().unwrap().insert("src-1".into(), json!({"id": "src-1", "kind": "image", "prompt": "a red fox"}));
    let warning = "The expanded image may still show magenta guide border pixels; inspect it before using.";

    // Settled expand edit returns warning on generate/edit result and active job status.
    r.job(
        "j1",
        vec![json!({"id": "j1", "status": "done", "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2", "assetId": "a-exp", "warning": warning})],
    );
    let (edited, is_error) = r.run(json!({"action": "generate", "edit": {"id": "expand", "assetId": "src-1", "ratio": "16:9"}})).await;
    assert!(!is_error, "{edited}");
    assert_eq!((edited["status"].clone(), edited["assetId"].clone(), edited["warning"].clone()), (json!("done"), json!("a-exp"), json!(warning)));

    let (by_active_job, is_error) = r.run(json!({"action": "status", "job": "j1"})).await;
    assert!(!is_error, "{by_active_job}");
    assert_eq!(by_active_job["warning"], warning);

    // Clean run without warning omits the field.
    r.job("j1", vec![json!({"id": "j1", "status": "done", "assetId": "a-clean"})]);
    let (clean, is_error) = r.run(json!({"action": "generate", "edit": {"id": "expand", "assetId": "src-1", "ratio": "16:9"}})).await;
    assert!(!is_error, "{clean}");
    assert!(clean.get("warning").is_none(), "{clean}");

    // Saved asset status by assetId and by expired job (including a later asset in a batch) surfaces warning.
    r.graph.assets.lock().unwrap().insert(
        "a-exp".into(),
        json!({"id": "a-exp", "jobId": "expired-exp", "kind": "image", "lane": "openai-oauth", "model": "gpt-image-2", "prompt": "a red fox", "warning": warning}),
    );
    let (by_asset, is_error) = r.run(json!({"action": "status", "assetId": "a-exp"})).await;
    assert!(!is_error, "{by_asset}");
    assert_eq!(by_asset["warning"], warning);
    assert!(by_asset.get("prompt").is_none());

    let (by_expired_job, is_error) = r.run(json!({"action": "status", "job": "expired-exp"})).await;
    assert!(!is_error, "{by_expired_job}");
    assert_eq!(by_expired_job["warning"], warning);

    r.graph.assets.lock().unwrap().insert("b-1".into(), json!({"id": "b-1", "jobId": "expired-batch", "outputIndex": 0, "kind": "image", "prompt": "p"}));
    r.graph
        .assets
        .lock()
        .unwrap()
        .insert("b-2".into(), json!({"id": "b-2", "jobId": "expired-batch", "outputIndex": 1, "kind": "image", "prompt": "p", "warning": warning}));
    let (by_expired_batch, is_error) = r.run(json!({"action": "status", "job": "expired-batch"})).await;
    assert!(!is_error, "{by_expired_batch}");
    assert_eq!(by_expired_batch["warning"], warning);
}
