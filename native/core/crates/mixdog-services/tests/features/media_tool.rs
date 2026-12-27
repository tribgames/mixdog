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

// ---- generate: what is asked for, what is refused ----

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

/// The tool on a graph that answers on the runtime's clock, its own wall clock standing still.
fn timed(r: &Rig) -> MediaToolService {
    MediaToolService::new(r.graph.clone(), mixdog_rt::testing::tokens().durability_io, Arc::new(|_| String::new()))
        .with_timing(Arc::new(|| 1_000_000), Duration::from_secs(1))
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

// ---- status and cancel ----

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

fn with(base: Value, more: Value) -> Value {
    let mut full = base;
    full.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    full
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
