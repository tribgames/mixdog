use std::path::PathBuf;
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
    for (data, reason) in [("data:image/png,".to_owned(), Reason::MalformedDataUrl), ("A".repeat(MAX_REFERENCE_BYTES.div_ceil(3) * 4 + 4), Reason::TooLarge)] {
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
    mixdog_rt::uses::listen(true);
    let (_d, store, jobs, fake) = jobs(false, 4);
    let start = jobs.start(&request()).await.unwrap();
    assert_eq!(start["status"], "running");
    let id = start["id"].as_str().unwrap().to_owned();
    assert!(mixdog_rt::uses::take().is_empty(), "nothing is made yet");
    fake.gate.add_permits(1);
    let done = settled(&jobs, &id).await;
    assert_eq!(done["status"], "done");
    assert_eq!(mixdog_rt::uses::take(), ["media"], "the studio's picture counts like the tool's");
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

/// On a critically low disk neither the studio nor the agent tool starts a generation: nothing is asked of the provider.
#[tokio::test]
async fn a_critically_low_disk_refuses_a_generation_before_it_starts() {
    use mixdog_fsio::space::{GIB, Space, testing::set_space};
    let (dir, jobs, generator, _rows) = billed_jobs(Ok(image(None)), None);
    set_space(dir.path(), Some(Space { free: 2 * GIB, total: 1000 * GIB }));
    for refused in [jobs.start(&request()).await.unwrap_err(), jobs.start_for_tool(&request()).await.unwrap_err()] {
        assert_eq!((refused.code.as_deref(), refused.free_bytes.as_deref().copied()), (Some("MEDIA_DISK_CRITICAL"), Some(2 * GIB)));
        assert_eq!(refused.message, "The disk is almost full (2.0 GB free). Free up space, then try again.");
    }
    assert!(jobs.list().is_empty() && generator.asked.lock().unwrap().is_empty());
    set_space(dir.path(), Some(Space { free: 5 * GIB, total: 1000 * GIB }));
    let id = jobs.start(&request()).await.unwrap()["id"].as_str().unwrap().to_owned();
    assert_eq!(settled(&jobs, &id).await["status"], "done");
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

/// (lane, model, usage, session, source, account) of every row billed.
type Billed = (String, String, Option<Value>, String, String, String);

#[derive(Default)]
struct Rows(Mutex<Vec<Billed>>);

#[async_trait]
impl MediaUsageLedger for Rows {
    async fn record(&self, call: MediaUsageCall<'_>) {
        self.0.lock().unwrap().push((
            call.lane.into(),
            call.model.into(),
            call.usage.cloned(),
            call.session_id.into(),
            call.source_type.into(),
            call.account.into(),
        ));
    }
}

fn billed_jobs(outcome: Result<GeneratedMedia, MediaFailure>, request_model: Option<&str>) -> (tempfile::TempDir, Arc<MediaJobs>, Arc<Scripted>, Arc<Rows>) {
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
    assert_eq!(*rows.0.lock().unwrap(), vec![("gemini".into(), "m".into(), Some(usage), "sess-1".into(), "lead".into(), "work".into())]);
    // The account the job is pinned to reaches both the catalog check and the adapter, trimmed.
    assert_eq!(
        *generator.asked.lock().unwrap(),
        vec![
            ("resolve".to_owned(), "work".to_owned(), String::new(), String::new()),
            ("generate".to_owned(), "work".to_owned(), "sess-1".to_owned(), "lead".to_owned())
        ]
    );
}

/// The rows a ChatGPT generation by `gpt-image-2` under `gpt-5.5` makes.
async fn chatgpt_rows(outcome: Result<GeneratedMedia, MediaFailure>) -> Vec<Billed> {
    let (_d, jobs, _g, rows) = billed_jobs(outcome, Some("gpt-5.5"));
    let mut input = request();
    input["lane"] = json!("openai-oauth");
    input["model"] = json!("gpt-image-2");
    let id = jobs.start(&input).await.unwrap()["id"].as_str().unwrap().to_owned();
    settled(&jobs, &id).await;
    let rows = rows.0.lock().unwrap().clone();
    rows
}

#[tokio::test]
async fn the_chatgpt_lane_bills_the_picture_to_its_engine_and_the_words_to_the_chat_model() {
    let billed = |rows: Vec<Billed>| rows.into_iter().map(|row| (row.1, row.2)).collect::<Vec<_>>();
    assert_eq!(billed(chatgpt_rows(Ok(image(None))).await), [("gpt-image-2".into(), None)], "a result without usage still makes its row");
    let words = json!({"inputTokens": 3000});
    let usage = json!({"outputTokens": 9, "outputImageTokens": 9, "chat": words});
    assert_eq!(
        billed(chatgpt_rows(Ok(image(Some(usage)))).await),
        [("gpt-image-2".into(), Some(json!({"outputTokens": 9, "outputImageTokens": 9}))), ("gpt-5.5".into(), Some(words.clone())),]
    );
    let only_words = json!({"chat": words});
    assert_eq!(
        billed(chatgpt_rows(Ok(image(Some(only_words.clone())))).await),
        [("gpt-image-2".into(), None), ("gpt-5.5".into(), Some(words.clone()))],
        "a picture whose tokens were not reported keeps an unpriced row"
    );
    let mut failure = MediaFailure::new("no image", "MEDIA_EMPTY_RESULT");
    failure.usage = Some(Box::new(only_words));
    assert_eq!(billed(chatgpt_rows(Err(failure)).await), [("gpt-5.5".into(), Some(words))], "no picture was drawn");
}

mod dollars {
    use mixdog_ai::catalog::{CatalogPricing, CatalogService, CatalogSnapshot, LITELLM_CACHE_FILE, ModelsDevSource};
    use mixdog_ai::registry::accounting::{UsageRow, UsageSink};
    use mixdog_ai::transport::http::{HttpResponse, HttpSend};
    use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ProviderError, WireRequest};

    use super::*;
    use crate::media::ledger::record_media_usage;

    struct Offline;

    #[async_trait]
    impl HttpSend for Offline {
        async fn send(&self, _: WireRequest, _: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
        }
    }

    #[derive(Default)]
    struct Kept(Mutex<Vec<UsageRow>>);

    #[async_trait]
    impl UsageSink for Kept {
        async fn record_queued(&self, row: UsageRow) -> Result<(), String> {
            self.0.lock().unwrap().push(row);
            Ok(())
        }
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods, reason = "test fixture write")]
    async fn a_chatgpt_picture_costs_its_engines_rates_and_its_words_the_chat_models() {
        let dir = tempfile::tempdir().unwrap();
        let table = json!({"fetchedAt": 1, "data": {"gpt-5.5": {"litellm_provider": "openai", "mode": "chat", "input_cost_per_token": 5e-6, "output_cost_per_token": 3e-5}}});
        std::fs::write(dir.path().join(LITELLM_CACHE_FILE), table.to_string()).unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let io = || mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io());
        let litellm = ModelsDevSource::litellm(Arc::new(Offline), dir.path().to_path_buf(), io());
        let service = CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await.with_litellm(litellm).await;
        let pricing = CatalogPricing(Arc::new(service));

        let usage = json!({"inputTokens": 3000, "inputImageTokens": 2000, "outputTokens": 1756, "outputImageTokens": 1756,
            "chat": {"inputTokens": 3000, "outputTokens": 40}});
        let sink = Kept::default();
        for (_, model, usage, ..) in chatgpt_rows(Ok(image(Some(usage)))).await {
            let call = MediaUsageCall { lane: "openai-oauth", model: &model, usage: usage.as_ref(), session_id: "", source_type: "", account: "" };
            record_media_usage(&sink, &pricing, &|| "id".to_owned(), 1_800_000_000_000, call).await;
        }
        let costs: Vec<_> = sink.0.lock().unwrap().iter().map(|row| (row.model.clone(), row.cost_usd)).collect();
        // Picture: 1k words * $5/M + 2k picture tokens * $8/M + 1,756 drawn * $30/M. Words: 3k * $5/M + 40 * $30/M.
        assert_eq!(costs, [("gpt-image-2".to_owned(), Some(0.07368)), ("gpt-5.5".to_owned(), Some(0.0162))]);
    }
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
    assert_eq!(rows.0.lock().unwrap()[0].2, Some(usage));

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
        Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 1, request_model: None, controls: self.controls.clone() })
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
    let rows =
        ["gemini-nano-banana-3", "gemini-nano-banana-2.1"].map(|id| json!({"name": format!("models/{id}"), "supportedGenerationMethods": ["generateContent"]}));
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

/// Without a number from its caller each lane fills its own, whatever the kinds of its jobs, and a full lane's line holds
/// up no other lane; a slot it frees goes to the first in its line. A number the caller gives holds for every lane.
#[tokio::test]
async fn each_lane_runs_its_own_number_at_once_and_a_full_one_holds_up_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
    let fake = Arc::new(Fake { gate: tokio::sync::Semaphore::new(0), fail: false });
    let jobs = MediaJobs::new(store.clone(), fake.clone(), None);
    let started = async |jobs: &Arc<MediaJobs>, lane: &str, n: usize| {
        let kind = if n.is_multiple_of(2) { "image" } else { "video" };
        jobs.start(&json!({ "lane": lane, "kind": kind, "model": "m", "prompt": "draw" })).await.unwrap()
    };
    let mut dreamina = Vec::new();
    for (lane, at_once) in [(dreamina::DREAMINA_LANE, 10), ("openai", 8), ("openai-oauth", 4)] {
        for n in 0..at_once + 2 {
            let job = started(&jobs, lane, n).await;
            assert_eq!(job["status"], if n < at_once { "running" } else { "queued" }, "{lane} {n}");
            if lane == dreamina::DREAMINA_LANE {
                dreamina.push(job["id"].as_str().unwrap().to_owned());
            }
        }
    }
    assert_eq!(jobs.cancel(&dreamina[0]).await["canceled"], true);
    settled(&jobs, &dreamina[0]).await;
    let status = |id: &str| jobs.get(id).unwrap()["status"].clone();
    assert_eq!((status(&dreamina[10]), status(&dreamina[11])), (json!("running"), json!("queued")));

    let given = MediaJobs::new(store, fake, Some(1));
    started(&given, dreamina::DREAMINA_LANE, 0).await;
    assert_eq!(started(&given, dreamina::DREAMINA_LANE, 1).await["status"], "queued");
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
    let (snapshot, listed) = reads.recv_timeout(mixdog_testkit::HANG_LIMIT).expect("reading the jobs waits for the record's write");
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
    let (_d, _s, jobs, provider) =
        limited(vec![Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(wait))), Answer::Refuse("MEDIA_RATE_LIMITED", Some(ProviderWait::For(wait)))]);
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
    assert_eq!((restored["status"].as_str(), restored["waitingFor"].as_str(), &restored["recovered"]), (Some("queued"), Some("providerLimit"), &json!(true)));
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
    let billed: Vec<Option<Value>> = rows.0.lock().unwrap().iter().map(|row| row.2.clone()).collect();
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
    assert_eq!(rows.0.lock().unwrap().iter().map(|row| row.5.clone()).collect::<Vec<_>>(), ["account-a"]);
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
    assert_eq!(rows.0.lock().unwrap().iter().map(|row| row.5.clone()).collect::<Vec<_>>(), ["account-a"]);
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
        payer: String::new(),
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
    for id in &recent {
        assert_eq!(jobs.get(id).unwrap()["status"], "running", "{id} is collected at once, never in line");
    }
    let lapsed = jobs.get("lapsed").unwrap();
    assert_eq!((lapsed["status"].as_str(), lapsed["errorCode"].as_str()), (Some("failed"), Some(dreamina::MEDIA_TIMEOUT)), "past its time: {lapsed}");
    let fresh = start_id(&jobs, &paid()).await;
    assert_eq!(jobs.get(&fresh).unwrap()["status"], "running", "runs collected after a restart hold none of the lane's slots");
    let stopped = recent[DEFAULT_MAX_ACTIVE_JOBS].clone();
    assert_eq!(jobs.cancel(&stopped).await, json!({ "id": stopped, "canceled": false, "alreadySubmitted": true }));
    for id in recent.iter().filter(|id| **id != stopped).chain([&fresh]) {
        let done = settled(&jobs, id).await;
        assert_eq!(done["status"], "done", "{id}: {done}");
    }
    while jobs.get("lapsed").unwrap()["status"] != "done" {
        mixdog_rt::time::sleep(Duration::from_secs(1)).await;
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
