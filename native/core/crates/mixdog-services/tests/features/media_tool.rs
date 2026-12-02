//! The model-facing media tool over a scripted media graph: what each action answers, how a lane, a model and the options are
//! chosen and refused, what is started, and what is copied where.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_services::media::MediaFailure;
use mixdog_services::media::tool::{GalleryCall, MediaGraph, MediaToolService};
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
    canceled: Mutex<Vec<String>>,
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
    fn cancel(&self, id: &str) -> Value {
        self.canceled.lock().unwrap().push(id.to_owned());
        json!({"id": id, "canceled": true})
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
            GalleryCall::Boards => json!({"total": 9, "boards": self.boards.lock().unwrap().clone()}),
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
    clock: Arc<AtomicI64>,
}

fn rig() -> Rig {
    let graph = Arc::new(Graph::default());
    *graph.lanes.lock().unwrap() = lanes();
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let now = clock.clone();
    let service = MediaToolService::new(graph.clone(), mixdog_rt::testing::tokens().durability_io, Arc::new(|session| format!("source-of-{session}")))
        .with_timing(Arc::new(move || now.load(Ordering::SeqCst)), Duration::from_millis(1));
    Rig { graph, service, dir: tempfile::tempdir().unwrap(), clock }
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
    let (first, _) = r.run(json!({"action": "list", "kind": "image"})).await;
    assert_eq!(
        first["default"],
        json!({
            "lane": "openai-oauth",
            "model": "gpt-image-2",
            "laneSource": "first",
            "controls": {"maxReferences": 5, "background": ["auto", "transparent", "opaque"]},
            "description": "ChatGPT engine"
        })
    );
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
    assert_eq!(video["default"]["lane"], "xai");
    assert_eq!(video["default"]["controls"]["durationRange"], json!([1, 15]));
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
        (json!("openai-oauth"), json!("gpt-image-2"), json!("first"), json!("asset-1"), json!(4000), json!(0))
    );
    assert_eq!(body["options"], json!({}));
    assert_eq!(
        r.started(),
        vec![
            json!({"lane": "openai-oauth", "kind": "image", "model": "gpt-image-2", "prompt": "a lamp", "options": {}, "references": [], "sessionId": "sess_1", "sourceType": "source-of-sess_1"})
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

#[tokio::test]
async fn a_wait_deadline_returns_running_with_next_action_and_not_an_error() {
    let r = rig();
    r.job("j1", vec![json!({"id": "j1", "status": "running"})]);
    let clock = r.clock.clone();
    let ticking = MediaToolService::new(r.graph.clone(), mixdog_rt::testing::tokens().durability_io, Arc::new(|_| String::new()))
        .with_timing(Arc::new(move || clock.fetch_add(60_000, Ordering::SeqCst)), Duration::from_millis(1));
    let envelope =
        ticking.execute(&json!({"action": "generate", "kind": "image", "prompt": "p", "path": "out/pic"}), r.dir.path(), "s", &CancellationToken::new()).await;
    assert_ne!(envelope["isError"], json!(true), "{envelope}");
    let body: Value = serde_json::from_str(envelope["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!((body["ok"].clone(), body["status"].clone(), body["job"].clone()), (json!(true), json!("running"), json!("j1")));
    let next = body["nextAction"].as_str().unwrap();
    assert!(next.contains("job:j1") && next.contains("path:out/pic"), "{next}");
    assert!(r.graph.canceled.lock().unwrap().is_empty(), "deadline must not cancel the running job");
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
async fn the_lane_is_the_named_one_else_the_remembered_one_else_the_chatgpt_lane_else_the_first() {
    let r = rig();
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
    r.graph.remembered.lock().unwrap().insert("image".into(), json!({"lane": "gemini"}));
    run(json!({"action": "generate", "kind": "image", "prompt": "p", "path": "o"})).await;
    assert_eq!(r.started().last().unwrap()["lane"], "openai-oauth", "a remembered lane that is not signed in is passed over");
    r.graph.remembered.lock().unwrap().clear();
    run(json!({"action": "generate", "kind": "video", "prompt": "p", "path": "o"})).await;
    assert_eq!(r.started().last().unwrap()["lane"], "xai", "the only lane with video");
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
    assert!(refused["error"].as_str().unwrap().contains("lane \"gemini\" is not signed in"), "a pin never falls back to another lane");
}

#[tokio::test]
async fn model_only_call_prefers_pinned_lane_or_unique_lane_and_refuses_ambiguity() {
    let r = rig();
    r.graph.pins.lock().unwrap().insert("image".into(), json!({"lane": "openai-oauth"}));
    r.graph.remembered.lock().unwrap().insert("image".into(), json!({"lane": "xai", "model": "grok-imagine-image"}));

    // Pin = openai-oauth, last-used = xai: model-only for gpt-image-2 must run on openai-oauth.
    let (pinned_model, is_error) =
        r.run(json!({"action": "generate", "kind": "image", "model": "gpt-image-2", "prompt": "p", "path": "o", "wait": false})).await;
    assert!(!is_error, "{pinned_model}");
    assert_eq!((pinned_model["lane"].as_str(), pinned_model["laneSource"].as_str()), (Some("openai-oauth"), Some("pinned")));

    // Model not on pinned lane, unique on xai -> runs on xai.
    let (unique_model, is_error) =
        r.run(json!({"action": "generate", "kind": "image", "model": "grok-imagine-image", "prompt": "p", "path": "o", "wait": false})).await;
    assert!(!is_error, "{unique_model}");
    assert_eq!((unique_model["lane"].as_str(), unique_model["laneSource"].as_str()), (Some("xai"), Some("requested")));

    // Model present on two signed-in lanes (neither pinned) -> refused listing each lane/model pair.
    r.graph.lanes.lock().unwrap().push(json!({
        "id": "openrouter", "label": "OpenRouter", "authType": "api-key", "authenticated": true, "kinds": ["image"],
        "image": {"defaultModel": "shared-model", "models": [{"id": "shared-model", "label": "Shared", "controls": {}}]}, "video": null
    }));
    r.graph.lanes.lock().unwrap()[1]["image"]["models"].as_array_mut().unwrap().push(json!({"id": "shared-model", "label": "Shared", "controls": {}}));
    let ambiguous = failed(&r, json!({"action": "generate", "kind": "image", "model": "shared-model", "prompt": "p", "path": "o"})).await;
    assert_eq!(ambiguous["available"], json!(["xai/shared-model", "openrouter/shared-model"]));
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
            "\"aspect\" is not a media option; use aspectRatio, resolution, size, quality, background, thinking, audio, format, search, referenceMode, videoOperation, voice, voices, count, frames, duration, fps",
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
        "image": {"defaultModel": "seedream", "models": [{"id": "seedream", "label": "Seedream", "controls": {"maxReferences": 4}}]},
        "video": {"defaultModel": "seedance", "models": [{"id": "seedance", "label": "Seedance", "controls": {"maxReferences": 2}}]}})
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
        (lane("video", json!({"voices": ["v-bob"]})), "voice \"v-bob\" is not one of this model's voices; list with kind and model shows them"),
        (lane("video", json!({"voice": "v-anna"})), "a video takes voices: a list of voice ids"),
        (lane("video", json!({"voices": ["v-anna", "v-anna", "v-anna"]})), "this model lends at most 2 voice(s); 3 given"),
        (lane("video", json!({"duration": "5s"})), "duration must be a positive number of seconds"),
        (lane("video", json!({"videoOperation": "edit", "duration": 3})), "a video edit keeps the clip's length; omit duration"),
        (lane("video", json!({"videoOperation": "extend", "duration": 8})), "duration 8s is outside 2-6s"),
        (lane("video", json!({"referenceMode": "m2v"})), "referenceMode \"m2v\" is not supported by this model; use one of first_last_frame, references"),
        (lane("image", json!({"fps": 60})), "fps is for Dreamina's edit:interpolate rework"),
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
        (json!("studio-x"), json!("img-upscaler"), json!({"resolution": "2K"}), json!("first")),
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
    let two = failed(&r, with(rework, json!({"model": "edit:cutout", "references": [{"assetId": "src-1"}, {"assetId": "src-1"}]}))).await;
    assert_eq!(two["error"], "this model takes at most 1 reference image(s); 2 given");
    let unnamed = failed(&r, json!({"action": "generate", "kind": "image", "model": "edit:upscale", "prompt": "p", "path": "o"})).await;
    assert_eq!(unnamed["error"], "model \"edit:upscale\" is not available for image on a signed-in lane", "a rework runs only on a named Dreamina lane");
    let (listed, _) = r.run(json!({"action": "list", "kind": "video"})).await;
    let dreamina = listed["lanes"].as_array().unwrap().iter().find(|lane| lane["id"] == "dreamina").cloned().unwrap();
    assert_eq!(
        dreamina["reworks"],
        json!([
            {"model": "edit:upscale", "resolution": ["2K", "4K"]},
            {"model": "edit:interpolate", "fps": ["30", "60"]},
            {"model": "edit:depth", "resolution": ["480p", "720p"]},
            {"model": "edit:promote"}
        ])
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
    assert_eq!(boards, json!({"ok": true, "boards": [{"id": "b1", "name": "Mood", "createdAt": 1, "count": 2}]}));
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
            GalleryCall::Boards,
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
    assert_eq!((jobs["jobs"][0]["job"].clone(), jobs["jobs"][0]["progress"].clone()), (json!("j7"), json!(40)));
    assert!(jobs["jobs"][0]["prompt"].as_str().unwrap().len() < long.len());
    assert_eq!(failed(&r, json!({"action": "dreamina"})).await["error"], "Dreamina is not available on this host.");
    *r.graph.dreamina.lock().unwrap() = Some(json!({"installed": true, "signedIn": true, "connected": true, "account": {"name": "J", "credits": "58734"},
        "creditLimit": 300, "signIn": {"url": "https://example.test/device"}, "update": null}));
    let (status, _) = r.run(json!({"action": "dreamina"})).await;
    assert_eq!((status["creditLimit"].clone(), status["account"]["credits"].clone()), (json!(300), json!("58734")));
    assert!(status.get("signIn").is_none(), "the sign-in flow is the user's");
    r.graph.assets.lock().unwrap().insert(
        "v-9".into(),
        json!({"id": "v-9", "kind": "video", "lane": "dreamina", "model": "seedance", "prompt": long, "options": {"duration": 5}, "boardId": "b1",
            "credits": 85, "bytes": 2048, "dreaminaDraft": {"projectId": "p", "nodeId": "n", "resolutions": ["720p", "1080p"]}}),
    );
    let (read, is_error) = r.run(json!({"action": "status", "assetId": "v-9"})).await;
    assert!(!is_error, "{read}");
    assert_eq!((read["prompt"].clone(), read["options"].clone(), read["boardId"].clone()), (json!(long), json!({"duration": 5}), json!("b1")));
    assert_eq!((read["credits"].clone(), read["bytes"].clone()), (json!(85), json!(2048)), "what the run cost and weighed, as Studio shows it");
    assert_eq!(read["promoteTo"], json!(["720p", "1080p"]));
}
