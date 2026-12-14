//! The production generator's dispatch: which adapter a lane runs (told by the first request each
//! makes: the adapters themselves are golden-tested), under which credentials, and as which
//! account. Every request is answered 500, so each adapter stops after its first request.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::accounts::SelectedAccounts;
use super::adapter_http::{BytesReply, JsonPost, PostReply};
use super::antigravity_image::{AntigravityAuth, AntigravitySession};
use super::catalog_fetch::{Auth, CatalogHttp, FetchError, HttpFailure, HttpReply};
use super::codex_image::{CodexAuth, CodexSession};
use super::download::{AdapterError, PublicFetch, PublicResponse};
use super::generator::{GeneratorParts, StudioGenerator};
use super::jobs::{GenerationRequest, MediaGenerator, Reference, ResolvedMedia};
use super::probe::{AccountedProbe, AgentKeys, AgentSettings, FileAccountProbe, ProbeParts, ProviderAuth};
use super::xai::Pacer;

struct Keys;

#[async_trait]
impl AgentKeys for Keys {
    async fn has(&self, _: &str) -> bool {
        true
    }

    async fn get(&self, _: &str) -> Option<String> {
        Some("key".to_owned())
    }
}

struct Settings;

impl AgentSettings for Settings {
    fn providers(&self) -> Value {
        json!({})
    }

    fn developer_enabled(&self, _: &str) -> bool {
        true
    }
}

struct NoCatalog;

#[async_trait]
impl CatalogHttp for NoCatalog {
    async fn get(&self, _: &str, _: &[(String, String)], _: Duration) -> Result<HttpReply, HttpFailure> {
        Err(HttpFailure::new("offline", false))
    }
}

/// The OAuth stores: a bearer for the account file it is asked about, noted.
#[derive(Default)]
struct Stores(Mutex<Vec<Option<PathBuf>>>);

#[async_trait]
impl ProviderAuth for Stores {
    async fn oauth(&self, _: &str, account: Option<&Path>) -> Result<Auth, FetchError> {
        self.0.lock().unwrap().push(account.map(Path::to_owned));
        Ok(Auth { token: "bearer".to_owned(), base_url: "https://api.x.ai/v1".to_owned(), ..Auth::default() })
    }

    async fn provider_rows(&self, _: &str, _: &Auth) -> Result<Value, FetchError> {
        Ok(json!([]))
    }
}

struct NoneSelected;

#[async_trait]
impl SelectedAccounts for NoneSelected {
    async fn selected(&self, _: &str) -> Option<String> {
        None
    }
}

/// Every request answered 500; the addresses asked, in order.
#[derive(Default)]
struct Wire(Mutex<Vec<String>>);

#[async_trait]
impl JsonPost for Wire {
    async fn post(&self, url: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(PostReply { status: 500, headers: Vec::new(), body: String::new() })
    }

    async fn get(&self, url: &str, _: &[(String, String)], _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(PostReply { status: 500, headers: Vec::new(), body: String::new() })
    }

    async fn post_for_bytes(&self, url: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<BytesReply, HttpFailure> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(BytesReply { status: 500, headers: Vec::new(), body: Vec::new() })
    }
}

struct NoPublic;

#[async_trait]
impl PublicFetch for NoPublic {
    async fn get(&self, _: &str, _: &[(String, String)], _: &CancellationToken) -> Result<Box<dyn PublicResponse>, AdapterError> {
        unreachable!("no download is reached")
    }
}

struct NoWait;

#[async_trait]
impl Pacer for NoWait {
    fn now(&self) -> i64 {
        0
    }

    async fn sleep(&self, _: u64) {}
}

struct Codex;

#[async_trait]
impl CodexSession for Codex {
    async fn auth(&self) -> Result<CodexAuth, AdapterError> {
        Ok(CodexAuth { access_token: "t".to_owned(), account_id: None })
    }

    async fn warm_version(&self) {}

    fn user_agent(&self) -> String {
        "ua".to_owned()
    }

    fn version_header(&self) -> String {
        "1".to_owned()
    }

    fn originator(&self) -> String {
        "o".to_owned()
    }

    fn responses_url(&self) -> String {
        "https://chatgpt.com/backend-api/codex/responses".to_owned()
    }

    fn request_id(&self) -> String {
        "0".repeat(32)
    }

    async fn lookup_reset(&self, _: &CodexAuth, _: &str, _: &CancellationToken) -> Option<i64> {
        None
    }
}

struct Antigravity;

#[async_trait]
impl AntigravitySession for Antigravity {
    async fn auth(&self) -> Result<AntigravityAuth, AdapterError> {
        Ok(AntigravityAuth { token: "t".to_owned(), project_id: "p".to_owned() })
    }

    fn headers(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn endpoint(&self) -> String {
        "https://agy.example.test".to_owned()
    }

    fn uuid(&self) -> String {
        "u".to_owned()
    }
}

struct Rig {
    generator: StudioGenerator,
    wire: Arc<Wire>,
    stores: Arc<Stores>,
    codex_files: Arc<Mutex<Vec<Option<PathBuf>>>>,
    data: tempfile::TempDir,
}

fn rig() -> Rig {
    rig_selecting(Arc::new(NoneSelected))
}

fn rig_selecting(selected: Arc<dyn SelectedAccounts>) -> Rig {
    let data = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let stores = Arc::new(Stores::default());
    let probe = Arc::new(FileAccountProbe::new(ProbeParts {
        data_dir: data.path().to_owned(),
        lane: tokens.durability_io,
        now: Arc::new(|| 0),
        env: Arc::new(|_| None),
        keys: Arc::new(Keys),
        settings: Arc::new(Settings),
        provider_auth: stores.clone(),
        http: Arc::new(NoCatalog),
        revision: Arc::new(String::new),
        acp_image: None,
        dreamina: None,
    }));
    let wire = Arc::new(Wire::default());
    let codex_files = Arc::new(Mutex::new(Vec::new()));
    let seen = codex_files.clone();
    let generator = StudioGenerator::new(GeneratorParts {
        data_dir: data.path().to_owned(),
        host: Vec::new(),
        selected,
        accounts: Arc::new(AccountedProbe(probe.clone())),
        http: wire.clone(),
        public: Arc::new(NoPublic),
        pacer: Arc::new(NoWait),
        probe,
        provider_auth: stores.clone(),
        codex: Arc::new(move |file| {
            seen.lock().unwrap().push(file.map(Path::to_owned));
            Arc::new(Codex)
        }),
        antigravity: Arc::new(|_| Arc::new(Antigravity)),
        acp_image: None,
        dreamina: None,
    });
    Rig { generator, wire, stores, codex_files, data }
}

fn request(lane: &str, kind: &str, model: &str, account: &str) -> GenerationRequest {
    mixdog_core_api::mock::install_mock_image_supply();
    GenerationRequest {
        resolved: ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 1, request_model: None, controls: Value::Null },
        prompt: "a cat".into(),
        options: json!({}),
        references: vec![Reference::base64("AAAA")],
        clips: Vec::new(),
        cancel: CancellationToken::new(),
        account: account.into(),
        session_id: "s".into(),
        source_type: "lead".into(),
        progress: Arc::new(|_| {}),
    }
}

#[tokio::test]
async fn each_lane_runs_its_own_adapter() {
    let cases = [
        ("xai", "image", "grok-imagine-image", "https://api.x.ai/v1/images/edits"),
        ("xai", "video", "grok-imagine-video", "https://api.x.ai/v1/videos/generations"),
        ("grok-oauth", "image", "grok-imagine-image", "https://api.x.ai/v1/images/edits"),
        ("openrouter", "image", "m", "https://openrouter.ai/api/v1/images"),
        ("gemini", "image", "gemini-3-pro-image", "https://generativelanguage.googleapis.com/v1beta/models/gemini-3-pro-image:generateContent"),
        ("gemini", "video", "veo-3.1", "https://generativelanguage.googleapis.com/v1beta/models/veo-3.1:predictLongRunning"),
        ("gemini", "video", "gemini-omni-flash", "https://generativelanguage.googleapis.com/v1beta/interactions"),
        ("openai-oauth", "image", "gpt-image-2", "https://chatgpt.com/backend-api/codex/images/edits"),
        ("openai", "image", "gpt-image-2", "https://api.openai.com/v1/images/edits"),
        ("antigravity-oauth", "image", "gemini-3-pro-image", "https://agy.example.test/v1internal:streamGenerateContent?alt=sse"),
    ];
    for (lane, kind, model, first) in cases {
        let rig = rig();
        let failure = rig.generator.generate(request(lane, kind, model, "")).await.unwrap_err();
        assert_eq!(rig.wire.0.lock().unwrap().first().map(String::as_str), Some(first), "{lane} {kind} {model}: {}", failure.message);
    }
    let rig = rig();
    let mut clip = request("openrouter", "video", "google/veo-3.1", "");
    clip.resolved.controls = json!({ "maxReferences": 1 });
    let failure = rig.generator.generate(clip).await.unwrap_err();
    assert_eq!(rig.wire.0.lock().unwrap().first().map(String::as_str), Some("https://openrouter.ai/api/v1/videos"), "{}", failure.message);
}

#[tokio::test]
async fn a_lane_without_an_adapter_is_refused() {
    let failure = rig().generator.generate(request("midjourney", "image", "m", "")).await.unwrap_err();
    assert_eq!((failure.message.as_str(), failure.code.as_deref()), ("lane \"midjourney\" has no adapter", Some("MEDIA_LANE_UNKNOWN")));
}

#[tokio::test]
async fn a_pinned_account_is_the_credential_file_of_the_whole_job() {
    // An account id is a UUID (`requireAccountId`); anything else is refused before the job runs.
    const WORK: &str = "3f2a7c1e-9b4d-4e6a-8c10-5d7e2a9b1f44";
    let rig = rig();
    let work = connect(&rig, "openai-oauth", WORK);
    rig.generator.generate(request("openai-oauth", "image", "gpt-image-2", WORK)).await.unwrap_err();
    assert_eq!(rig.codex_files.lock().unwrap().first(), Some(&Some(work)));
    // The OAuth stores of the other lanes are asked about the same account's file.
    let grok = connect(&rig, "grok-oauth", WORK);
    rig.generator.generate(request("grok-oauth", "image", "grok-imagine-image", WORK)).await.unwrap_err();
    assert_eq!(rig.stores.0.lock().unwrap().first(), Some(&Some(grok)));
    // No pin: the provider's own file.
    let rig = rig_unpinned().await;
    assert_eq!(rig.stores.0.lock().unwrap().first(), Some(&None));
}

async fn rig_unpinned() -> Rig {
    let rig = rig();
    rig.generator.generate(request("grok-oauth", "image", "grok-imagine-image", "")).await.unwrap_err();
    rig
}

/// Connects an account of the provider: its credential file in the pool. Answers the file.
fn connect(rig: &Rig, provider: &str, id: &str) -> PathBuf {
    let file = rig.data.path().join("provider-accounts").join(provider).join(format!("{id}.json"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"{}").unwrap();
    file
}

/// The account a provider has selected, switched by the test.
struct Switching(Mutex<Option<String>>);

#[async_trait]
impl SelectedAccounts for Switching {
    async fn selected(&self, _: &str) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
}

/// A job not pinned is bound at submission to the account selected then; a pinned one to its pin; a lane without accounts
/// to none.
#[tokio::test]
async fn a_job_is_bound_to_the_account_selected_when_it_is_submitted() {
    const A: &str = "0a2a7c1e-9b4d-4e6a-8c10-5d7e2a9b1f44";
    const B: &str = "0b2a7c1e-9b4d-4e6a-8c10-5d7e2a9b1f44";
    let selected = Arc::new(Switching(Mutex::new(Some(A.to_owned()))));
    let rig = rig_selecting(selected.clone());
    let bound = rig.generator.payer("antigravity-oauth", "").await;
    *selected.0.lock().unwrap() = Some(B.to_owned());
    assert_eq!(bound, A);
    assert_eq!(rig.generator.payer("antigravity-oauth", A).await, A, "a pin is kept whatever is selected");
    assert_eq!(rig.generator.payer("gemini", "").await, "", "a lane with one key binds no account");
    *selected.0.lock().unwrap() = None;
    assert_eq!(rig.generator.payer("openai-oauth", "").await, "default", "nothing selected: the provider's own login");
}

/// A job bound to an account taken out of the pool since is not sent, to it or to the account selected now.
#[tokio::test]
async fn a_job_whose_account_left_the_pool_fails_without_a_request() {
    const A: &str = "0a2a7c1e-9b4d-4e6a-8c10-5d7e2a9b1f44";
    const B: &str = "0b2a7c1e-9b4d-4e6a-8c10-5d7e2a9b1f44";
    let rig = rig_selecting(Arc::new(Switching(Mutex::new(Some(B.to_owned())))));
    connect(&rig, "antigravity-oauth", B);
    let failure = rig.generator.generate(request("antigravity-oauth", "image", "gemini-3-pro-image", A)).await.unwrap_err();
    assert_eq!(failure.code.as_deref(), Some("MEDIA_LANE_UNAUTHENTICATED"), "{}", failure.message);
    assert!(failure.message.contains("no longer connected"), "{}", failure.message);
    assert!(rig.wire.0.lock().unwrap().is_empty(), "nothing was sent");
}

#[tokio::test]
async fn an_account_that_is_not_the_providers_is_refused_before_any_request() {
    let rig = rig();
    let failure = rig.generator.generate(request("openai-oauth", "image", "gpt-image-2", "../escape")).await.unwrap_err();
    assert!(failure.code.is_none(), "{}", failure.message);
    assert!(rig.wire.0.lock().unwrap().is_empty());
}

#[derive(Default)]
struct RecordingAcpImage {
    seen: Mutex<Vec<super::acp_image::AcpImageRequest>>,
}

#[async_trait]
impl super::acp_image::AcpImageBackend for RecordingAcpImage {
    async fn authenticated(&self, provider: &str) -> bool {
        provider == "acp-antigravity"
    }

    async fn catalog_models(&self, _provider: &str) -> Result<Vec<Value>, super::catalog::CatalogFailure> {
        Ok(vec![json!({ "id": "antigravity-image", "displayName": "Antigravity Image", "imageGeneration": true })])
    }

    async fn generate(
        &self,
        request: super::acp_image::AcpImageRequest,
        _cancel: &CancellationToken,
    ) -> Result<super::acp_image::AcpImageReply, super::jobs::MediaFailure> {
        let count = request.count;
        self.seen.lock().unwrap().push(request);
        Ok(super::acp_image::AcpImageReply {
            images: vec![(b"\x89PNG\r\n\x1a\nacp-out".to_vec(), "image/png".into()); count],
            revised_prompt: Some("refined cat".into()),
            usage: Some(json!({ "inputTokens": 100, "outputTokens": 20, "images": count })),
        })
    }
}

/// A generator whose Antigravity lane runs on `acp`.
fn acp_rig(acp: Arc<dyn super::acp_image::AcpImageBackend>) -> (tempfile::TempDir, StudioGenerator) {
    let data = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let stores = Arc::new(Stores::default());
    let probe = Arc::new(FileAccountProbe::new(ProbeParts {
        data_dir: data.path().to_owned(),
        lane: tokens.durability_io,
        now: Arc::new(|| 0),
        env: Arc::new(|_| None),
        keys: Arc::new(Keys),
        settings: Arc::new(Settings),
        provider_auth: stores.clone(),
        http: Arc::new(NoCatalog),
        revision: Arc::new(String::new),
        acp_image: Some(acp.clone()),
        dreamina: None,
    }));
    let generator = StudioGenerator::new(GeneratorParts {
        data_dir: data.path().to_owned(),
        host: Vec::new(),
        selected: Arc::new(NoneSelected),
        accounts: Arc::new(AccountedProbe(probe.clone())),
        http: Arc::new(Wire::default()),
        public: Arc::new(NoPublic),
        pacer: Arc::new(NoWait),
        probe,
        provider_auth: stores,
        codex: Arc::new(|_| Arc::new(Codex)),
        antigravity: Arc::new(|_| Arc::new(Antigravity)),
        acp_image: Some(acp),
        dreamina: None,
    });
    (data, generator)
}

#[tokio::test]
async fn acp_antigravity_lane_routes_generate_and_edit_through_acp_backend() {
    let acp = Arc::new(RecordingAcpImage::default());
    let (_data, generator) = acp_rig(acp.clone());

    let resolved = generator.resolve("acp-antigravity", "image", "").await.expect("resolve acp-antigravity");
    assert_eq!((resolved.lane.as_str(), resolved.model.as_str(), resolved.max_references), ("acp-antigravity", "antigravity-image", 3));

    let mut req = request("acp-antigravity", "image", "antigravity-image", "");
    req.options = json!({ "aspectRatio": "16:9" });
    let generated = generator.generate(req).await.expect("acp-antigravity generate succeeds");
    assert_eq!(generated.outputs[0].bytes, b"\x89PNG\r\n\x1a\nacp-out");
    assert_eq!(generated.outputs[0].mime, "image/png");
    assert_eq!(generated.revised_prompt.as_deref(), Some("refined cat"));
    assert_eq!(generated.usage, Some(json!({ "inputTokens": 100, "outputTokens": 20, "images": 1 })));

    let mut batch = request("acp-antigravity", "image", "antigravity-image", "");
    batch.options = json!({ "count": 2 });
    let batch = generator.generate(batch).await.unwrap();
    assert_eq!(batch.outputs.len(), 2);
    assert_eq!(batch.usage.unwrap()["images"], 2);
    let mut invalid = request("acp-antigravity", "image", "antigravity-image", "");
    invalid.options = json!({ "count": 0 });
    assert!(generator.generate(invalid).await.is_err());
    let recorded = acp.seen.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].count, 1);
    assert_eq!(recorded[1].count, 2);
    assert_eq!(recorded[0].provider, "acp-antigravity");
    assert_eq!(recorded[0].aspect_ratio.as_deref(), Some("16:9"));
    assert_eq!(recorded[0].references.len(), 1);
    assert!(!recorded[0].references[0].bytes.is_empty());
}

/// An agent that takes `.0` to hand over its picture.
struct SlowAcpImage(Duration);

#[async_trait]
impl super::acp_image::AcpImageBackend for SlowAcpImage {
    async fn authenticated(&self, provider: &str) -> bool {
        provider == "acp-antigravity"
    }

    async fn catalog_models(&self, _provider: &str) -> Result<Vec<Value>, super::catalog::CatalogFailure> {
        Ok(vec![json!({ "id": "antigravity-image", "displayName": "Antigravity Image", "imageGeneration": true })])
    }

    async fn generate(
        &self,
        _request: super::acp_image::AcpImageRequest,
        _cancel: &CancellationToken,
    ) -> Result<super::acp_image::AcpImageReply, super::jobs::MediaFailure> {
        mixdog_rt::time::sleep(self.0).await;
        Ok(super::acp_image::AcpImageReply { images: vec![(b"\x89PNG\r\n\x1a\nslow".to_vec(), "image/png".into())], revised_prompt: None, usage: None })
    }
}

/// The Antigravity lane sets no limit of its own on a turn: one that takes long hands over its picture.
#[tokio::test(start_paused = true)]
async fn an_antigravity_image_turn_that_takes_long_hands_over_its_picture() {
    let (_data, generator) = acp_rig(Arc::new(SlowAcpImage(Duration::from_secs(30 * 60))));
    let generated = generator.generate(request("acp-antigravity", "image", "antigravity-image", "")).await.expect("the picture is handed over");
    assert_eq!(generated.outputs[0].bytes, b"\x89PNG\r\n\x1a\nslow");
}

struct StaticCatalog(Value);

#[async_trait]
impl CatalogHttp for StaticCatalog {
    async fn get(&self, _: &str, _: &[(String, String)], _: Duration) -> Result<HttpReply, HttpFailure> {
        Ok(HttpReply { status: 200, body: self.0.to_string() })
    }
}

#[tokio::test]
async fn a_model_declaring_zero_references_resolves_to_zero_and_xai_speech_refuses_pictures() {
    let data = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let stores = Arc::new(Stores::default());
    let catalog = json!({
        "data": [{
            "id": "vendor/text-only",
            "architecture": { "output_modalities": ["image"], "input_modalities": ["text"] }
        }]
    });
    let probe = Arc::new(FileAccountProbe::new(ProbeParts {
        data_dir: data.path().to_owned(),
        lane: tokens.durability_io,
        now: Arc::new(|| 0),
        env: Arc::new(|_| None),
        keys: Arc::new(Keys),
        settings: Arc::new(Settings),
        provider_auth: stores.clone(),
        http: Arc::new(StaticCatalog(catalog)),
        revision: Arc::new(String::new),
        acp_image: None,
        dreamina: None,
    }));
    let wire = Arc::new(Wire::default());
    let generator = StudioGenerator::new(GeneratorParts {
        data_dir: data.path().to_owned(),
        host: Vec::new(),
        selected: Arc::new(NoneSelected),
        accounts: Arc::new(AccountedProbe(probe.clone())),
        http: wire.clone(),
        public: Arc::new(NoPublic),
        pacer: Arc::new(NoWait),
        probe,
        provider_auth: stores,
        codex: Arc::new(|_| Arc::new(Codex)),
        antigravity: Arc::new(|_| Arc::new(Antigravity)),
        acp_image: None,
        dreamina: None,
    });
    let resolved = generator.resolve("openrouter", "image", "vendor/text-only").await.unwrap();
    assert_eq!(resolved.max_references, 0, "explicit 0 must not fall back to 5");
    let failure = generator.generate(request("xai", "audio", "grok-tts", "")).await.unwrap_err();
    assert_eq!(failure.code.as_deref(), Some("MEDIA_TOO_MANY_REFERENCES"));
    assert!(wire.0.lock().unwrap().is_empty(), "no TTS request is sent when pictures are attached");
}
