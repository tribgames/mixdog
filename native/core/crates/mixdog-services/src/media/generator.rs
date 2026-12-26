//! The production [`MediaGenerator`]: the lane catalog and credentials of the provider layer
//! behind [`MediaLanes`], and `jobs.mjs` `runAdapter` (which lane runs which adapter, with which
//! credentials) over the adapters of this module. The whole job runs as the pinned account of the
//! lane's provider when it has one: the catalog check, the credentials and the adapter alike.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_js::to_number_of;
use serde_json::{Value, json};

use super::accounts::{ACCOUNT_PROVIDERS, AccountProbe, AccountScope, ScopedLaneSources, SelectedAccounts, media_lane_account_provider};
use super::acp_image::{ACP_ANTIGRAVITY_LANE, AcpImageBackend, AcpImageReference, AcpImageRequest};
use super::adapter_http::JsonPost;
use super::antigravity_image::{self, AntigravitySession};
use super::catalog_fetch::{Auth, FetchError};
use super::codex_image::{self, CodexSession};
use super::download::{AdapterError, PublicFetch};
use super::dreamina::{self, DREAMINA_LANE, Dreamina, DreaminaRequest};
use super::gateway_video;
use super::gemini_audio;
use super::gemini_image;
use super::gemini_video;
use super::image_api;
use super::jobs::{DEFAULT_VIDEO_REFERENCES, GeneratedMedia, GenerationRequest, MediaFailure, MediaGenerator, MediaOutput, PriceRequest, ResolvedMedia};
use super::lanes::{LaneError, MediaLanes};
use super::ledger::LedgerAccounts;
use super::probe::{FileAccountProbe, ProviderAuth};
use super::references::{ImageReference, References, Target};
use super::xai::{self, Pacer};

/// The poll clock in production: wall time and a real wait.
pub struct TokioPacer;

#[async_trait]
impl Pacer for TokioPacer {
    fn now(&self) -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
    }

    async fn sleep(&self, ms: u64) {
        mixdog_rt::time::sleep(Duration::from_millis(ms)).await;
    }
}

/// The chat provider's client identity and login for one account (`None`: the provider's own).
pub type CodexSessions = Arc<dyn Fn(Option<&Path>) -> Arc<dyn CodexSession> + Send + Sync>;
pub type AntigravitySessions = Arc<dyn Fn(Option<&Path>) -> Arc<dyn AntigravitySession> + Send + Sync>;

/// What the generator takes from the world.
pub struct GeneratorParts {
    pub data_dir: PathBuf,
    /// The host's credential bindings (`AccountScope::under_host`); empty outside a pristine run.
    pub host: Vec<(String, PathBuf)>,
    pub selected: Arc<dyn SelectedAccounts>,
    pub accounts: Arc<dyn AccountProbe>,
    pub http: Arc<dyn JsonPost>,
    /// `RoutedPublicFetch` (wp-ws).
    pub public: Arc<dyn PublicFetch>,
    pub pacer: Arc<dyn Pacer>,
    pub probe: Arc<FileAccountProbe>,
    pub provider_auth: Arc<dyn ProviderAuth>,
    pub codex: CodexSessions,
    pub antigravity: AntigravitySessions,
    pub acp_image: Option<Arc<dyn AcpImageBackend>>,
    pub dreamina: Option<Arc<Dreamina>>,
}

pub struct StudioGenerator {
    parts: GeneratorParts,
}

impl StudioGenerator {
    pub fn new(parts: GeneratorParts) -> Self {
        Self { parts }
    }

    /// `withProviderAccount(mediaLaneAccountProvider(lane), account, …)`: the scope of a job. A lane
    /// without accounts ignores the pin; an account that is not one of the provider's is refused as
    /// Node refuses it.
    fn scope(&self, lane: &str, account: &str) -> Result<AccountScope, MediaFailure> {
        let base = AccountScope::under_host(self.parts.host.clone());
        let provider = if account.is_empty() { "" } else { media_lane_account_provider(lane) };
        if provider.is_empty() {
            return Ok(base);
        }
        base.with(&self.parts.data_dir, provider, account).map_err(|message| MediaFailure {
            message,
            code: None,
            usage: None,
            resets_at: None,
            refusal: None,
            wait: None,
            definite: false,
            free_bytes: None,
        })
    }

    fn dreamina(&self) -> Result<&Arc<Dreamina>, MediaFailure> {
        self.parts.dreamina.as_ref().ok_or_else(|| MediaFailure::new("Dreamina is not available in this session.", "MEDIA_LANE_UNAUTHENTICATED"))
    }

    fn lanes_in(&self, scope: AccountScope) -> MediaLanes {
        MediaLanes::new(Arc::new(ScopedLaneSources {
            data_dir: self.parts.data_dir.clone(),
            scope,
            selected: self.parts.selected.clone(),
            probe: self.parts.accounts.clone(),
        }))
    }

    /// The credential file of the lane's provider in `scope`.
    async fn credential_file(&self, scope: &AccountScope, lane: &str) -> Option<PathBuf> {
        match media_lane_account_provider(lane) {
            "" => None,
            provider => scope.auth_path(&self.parts.data_dir, provider, self.parts.selected.as_ref()).await,
        }
    }
}

fn lane_failure(error: LaneError) -> MediaFailure {
    MediaFailure::new(error.message, error.code)
}

fn fetch_failure(error: FetchError) -> MediaFailure {
    MediaFailure { message: error.message, code: error.code, usage: None, resets_at: None, refusal: None, wait: None, definite: false, free_bytes: None }
}

fn adapter_failure(error: AdapterError) -> MediaFailure {
    MediaFailure {
        message: error.message,
        code: error.code,
        usage: error.usage,
        resets_at: error.resets_at,
        refusal: error.refusal,
        wait: error.wait,
        definite: false,
        free_bytes: None,
    }
}

/// How many reference images the model takes: an explicit `0` stays `0`; only an omitted or
/// non-numeric limit falls back to the kind default.
fn max_references(entry: Option<&Value>, spec: &Value, video: bool) -> usize {
    fn controls(v: Option<&Value>) -> Option<&Value> {
        v?.get("controls")?.get("maxReferences").filter(|n| !n.is_null())
    }
    let declared = controls(entry).or_else(|| controls(Some(spec)));
    match declared.map(|n| to_number_of(Some(n))).filter(|n| !n.is_nan()) {
        Some(count) => count.max(0.0) as usize,
        None if video => DEFAULT_VIDEO_REFERENCES,
        None => 5,
    }
}

#[async_trait]
impl MediaGenerator for StudioGenerator {
    async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
        self.resolve_for(lane, kind, model, "").await
    }

    async fn resolve_for(&self, lane: &str, kind: &str, model: &str, account: &str) -> Result<ResolvedMedia, MediaFailure> {
        // A Dreamina rework is no model of the catalog: it reworks its one source (a reference image, or a
        // video clip) into the same kind.
        if lane.trim() == DREAMINA_LANE && dreamina::is_edit(model) {
            let dreamina = self.dreamina()?;
            let made = dreamina::edit_kind(model, kind)
                .ok_or_else(|| MediaFailure::new(format!("Dreamina cannot rework a {kind} that way."), "MEDIA_OPTION_UNSUPPORTED"))?;
            // A batch reworks as many sources as the installed CLI takes at once; a video edit names pictures, which the
            // CLI states no limit for, as many as any video run takes without a limit of its own.
            let sources = dreamina.rework_sources(model, made).await;
            let (max_references, controls) = match (made, model) {
                ("video", dreamina::EDIT_VIDEO_EDIT) => (DEFAULT_VIDEO_REFERENCES, json!({ "maxVideoReferences": 1 })),
                ("video", _) => (0, json!({ "maxVideoReferences": sources })),
                _ => (sources, json!({})),
            };
            return Ok(ResolvedMedia {
                kind: made.to_owned(),
                lane: DREAMINA_LANE.to_owned(),
                model: model.to_owned(),
                max_references,
                request_model: None,
                controls,
            });
        }
        let scope = self.scope(lane.trim(), account)?;
        let resolved = self.lanes_in(scope).resolve(lane, kind, model).await.map_err(lane_failure)?;
        let entry = resolved.spec["models"].as_array().and_then(|models| models.iter().find(|m| m["id"].as_str() == Some(resolved.model.as_str())));
        Ok(ResolvedMedia {
            kind: resolved.kind.clone(),
            lane: resolved.lane["id"].as_str().unwrap_or_default().to_owned(),
            model: resolved.model.clone(),
            max_references: max_references(entry, &resolved.spec, resolved.kind == "video"),
            request_model: entry.and_then(|m| m["requestModel"].as_str()).filter(|m| !m.is_empty()).map(str::to_owned),
            controls: entry.map_or(Value::Null, |m| m["controls"].clone()),
        })
    }

    async fn lanes(&self) -> Value {
        self.lanes_with_budget(None).await
    }

    async fn payer(&self, lane: &str, account: &str) -> String {
        let lane = lane.trim();
        if lane == DREAMINA_LANE {
            return match &self.parts.dreamina {
                Some(dreamina) => dreamina.payer().await,
                None => String::new(),
            };
        }
        match media_lane_account_provider(lane) {
            "" => account.to_owned(),
            _ if !account.is_empty() => account.to_owned(),
            provider => AccountScope::under_host(self.parts.host.clone()).account_id(provider, self.parts.selected.as_ref()).await,
        }
    }

    async fn lanes_with_budget(&self, budget: Option<Duration>) -> Value {
        if let Some(dreamina) = self.parts.dreamina.clone() {
            // Runs on past the listing, which shows the rows already known or joins this read when there are none.
            tokio::spawn(async move { dreamina.refresh_models().await });
        }
        Value::Array(self.lanes_in(AccountScope::under_host(self.parts.host.clone())).list(budget).await)
    }

    async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
        let GenerationRequest { resolved, prompt, options, references, clips, cancel, account, progress, .. } = request;
        let lane = resolved.lane.as_str();
        let scope = self.scope(lane, &account)?;
        let file = self.credential_file(&scope, lane).await;
        // The job is charged to its account or to none: one taken out of the pool since does not pass to another.
        let provider = media_lane_account_provider(lane);
        if let Some(path) = file.as_deref().filter(|_| !provider.is_empty() && !account.is_empty() && account != "default")
            && !self.parts.probe.credentials_kept(path).await
        {
            return Err(MediaFailure::new(
                format!(
                    "The {provider} account this job was started with is no longer connected, so it was not sent to another account. Connect it again or start the job anew."
                ),
                "MEDIA_LANE_UNAUTHENTICATED",
            ));
        }
        let refs = References::new(references, resolved.max_references);
        let model = resolved.model.as_str();
        let (http, public, parts) = (self.parts.http.as_ref(), self.parts.public.as_ref(), &self.parts);
        let on_progress = progress.as_ref();
        match lane {
            "grok-oauth" | "xai" => {
                let auth = self.xai_auth(lane, file.as_deref()).await?;
                match resolved.kind.as_str() {
                    "video" => {
                        let pacer = parts.pacer.as_ref();
                        let out = match clips.first().filter(|_| options.get("videoOperation").is_some_and(|operation| !operation.is_null())) {
                            Some(source) => xai::transform_video(http, public, pacer, &auth, model, &prompt, &options, source, &cancel, on_progress).await,
                            None => {
                                xai::generate_video(http, public, pacer, &auth, (model, &resolved.controls), &prompt, &options, &refs, &cancel, on_progress)
                                    .await
                            }
                        }
                        .map_err(adapter_failure)?;
                        Ok(GeneratedMedia::single(out.bytes, out.mime, None, out.duration_seconds.as_f64(), Some(out.usage)))
                    }
                    "audio" => {
                        if !refs.is_empty() {
                            return Err(MediaFailure::new("A speech model reads text only.", "MEDIA_TOO_MANY_REFERENCES"));
                        }
                        let (bytes, mime) = xai::speak(http, &auth, &prompt, &options, &cancel).await.map_err(adapter_failure)?;
                        Ok(GeneratedMedia::single(bytes, mime, None, None, None))
                    }
                    _ => {
                        let out = xai::generate_image(http, &auth, model, &prompt, &options, &refs, &cancel).await.map_err(adapter_failure)?;
                        Ok(images_result(out))
                    }
                }
            }
            "openai-oauth" => {
                let session = (parts.codex)(file.as_deref());
                let orchestrator = resolved.request_model.as_deref().unwrap_or(model);
                let out = codex_image::generate_image(http, session.as_ref(), (model, orchestrator), &prompt, &options, &refs, &cancel)
                    .await
                    .map_err(adapter_failure)?;
                Ok(engine_result(out))
            }
            "openai" => {
                let auth = parts.probe.api_key_auth(lane).await.map_err(fetch_failure)?;
                let out = codex_image::generate_api_image(http, &auth, model, &prompt, &options, &refs, &cancel).await.map_err(adapter_failure)?;
                Ok(engine_result(out))
            }
            "openrouter" | "nano-gpt" => {
                let auth = parts.probe.image_api_auth(lane).await.map_err(fetch_failure)?;
                if resolved.kind == "video" {
                    let pacer = parts.pacer.as_ref();
                    let out = gateway_video::generate_video(
                        http,
                        public,
                        pacer,
                        &auth,
                        lane,
                        (model, &resolved.controls),
                        &prompt,
                        &options,
                        &refs,
                        &cancel,
                        on_progress,
                    )
                    .await
                    .map_err(adapter_failure)?;
                    return Ok(GeneratedMedia::single(out.bytes, out.mime, None, out.duration_seconds.as_f64(), Some(out.usage)));
                }
                let out = image_api::generate_image(http, public, &auth, lane, model, &prompt, &options, &refs, &cancel).await.map_err(adapter_failure)?;
                Ok(image_result(out))
            }
            "antigravity-oauth" => {
                let session = (parts.antigravity)(file.as_deref());
                let out = antigravity_image::generate_image(http, session.as_ref(), model, &prompt, &options, &refs, &cancel).await.map_err(adapter_failure)?;
                Ok(image_result(out))
            }
            ACP_ANTIGRAVITY_LANE => {
                let max = super::acp_image::ACP_IMAGE_BATCH_MAX;
                let count = match options.get("count").filter(|v| !v.is_null()) {
                    None => 1,
                    Some(value) => value
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|n| (1..=max).contains(n))
                        .ok_or_else(|| MediaFailure::new(format!("count must be a whole number from 1 to {max}"), "MEDIA_OPTION_UNSUPPORTED"))?,
                };
                let Some(backend) = parts.acp_image.as_ref() else {
                    return Err(MediaFailure::new("Antigravity is not available in this session.", "MEDIA_LANE_UNAUTHENTICATED"));
                };
                let prepared = refs
                    .prepare(&super::references::Target { endpoint: "acp://antigravity/generate_image", account: lane, model, operation: "image-generation" })
                    .await
                    .map_err(adapter_failure)?;
                let acp_refs: Vec<AcpImageReference> = prepared
                    .into_iter()
                    .enumerate()
                    .map(|(idx, img)| AcpImageReference { bytes: img.bytes().to_vec(), mime: img.mime().to_owned(), name: format!("reference-{}", idx + 1) })
                    .collect();
                let aspect_ratio = options
                    .get("aspectRatio")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|ar| !ar.is_empty() && !ar.eq_ignore_ascii_case("auto"))
                    .map(str::to_owned);
                // No limit of its own: a turn the agent never answers ends with the agent's session or a cancel, and the
                // job gives up its lane slot at its slot time meanwhile.
                let out = backend.generate(AcpImageRequest { provider: lane.to_owned(), count, prompt, aspect_ratio, references: acp_refs }, &cancel).await?;
                let outputs = out.images.into_iter().map(|(bytes, mime)| MediaOutput::new(bytes, mime, None)).collect();
                Ok(GeneratedMedia { outputs, revised_prompt: out.revised_prompt, usage: out.usage, credits: None, warning: None })
            }
            DREAMINA_LANE => {
                let dreamina = self.dreamina()?;
                let references = dreamina_references(&refs, &resolved).await?;
                drop(refs);
                dreamina
                    .generate(DreaminaRequest {
                        kind: &resolved.kind,
                        model,
                        prompt: &prompt,
                        options: &options,
                        references,
                        clips,
                        cancel: &cancel,
                        progress: progress.as_ref(),
                    })
                    .await
            }
            "gemini" => {
                let key = parts.probe.api_key_auth("gemini").await.map_err(fetch_failure)?.token;
                match resolved.kind.as_str() {
                    "video" => {
                        let pacer = parts.pacer.as_ref();
                        let out = gemini_video::generate_video(http, public, pacer, &key, model, &prompt, &options, &refs, &clips, &cancel, on_progress)
                            .await
                            .map_err(adapter_failure)?;
                        Ok(GeneratedMedia::single(out.bytes, out.mime, None, None, out.usage))
                    }
                    "audio" => {
                        let out = gemini_audio::generate_audio(http, &key, model, &prompt, &options, &refs, &cancel).await.map_err(adapter_failure)?;
                        let mut output = MediaOutput::new(out.bytes, out.mime, None);
                        if let Some(lyrics) = out.lyrics {
                            output.meta.insert("lyrics".into(), json!(lyrics));
                        }
                        Ok(GeneratedMedia { outputs: vec![output], revised_prompt: None, usage: out.usage, credits: None, warning: None })
                    }
                    _ => {
                        let (out, suggestions) =
                            gemini_image::generate_image(http, &key, model, &prompt, &options, &refs, &cancel).await.map_err(adapter_failure)?;
                        let mut media = image_result(out);
                        // Google requires the suggestions of a grounded picture to be shown beside it.
                        if let Some(html) = suggestions {
                            media.outputs[0].meta.insert("searchSuggestions".into(), json!(html));
                        }
                        Ok(media)
                    }
                }
            }
            other => Err(MediaFailure::new(format!("lane \"{other}\" has no adapter"), "MEDIA_LANE_UNKNOWN")),
        }
    }

    async fn price(&self, request: PriceRequest) -> Result<Option<i64>, MediaFailure> {
        let PriceRequest { resolved, prompt, options, references, clips } = request;
        // Dreamina names no price for a rework before it runs, nor for speech before it has words to read.
        if resolved.lane != DREAMINA_LANE || dreamina::is_edit(&resolved.model) || (resolved.kind == "audio" && prompt.trim().is_empty()) {
            return Ok(None);
        }
        let dreamina = self.dreamina()?;
        let references = dreamina_references(&References::new(references, resolved.max_references), &resolved).await?;
        dreamina.price((&resolved.kind, &resolved.model, &prompt), &options, references, &clips).await.map(Some)
    }

    async fn inspect(&self, request: PriceRequest) -> Result<Option<Value>, MediaFailure> {
        if request.resolved.lane != DREAMINA_LANE || request.resolved.model != dreamina::EDIT_TRANSLATE {
            return Ok(None);
        }
        let [clip] = request.clips.as_slice() else {
            return Err(MediaFailure::new("A translation works on exactly one video.", "MEDIA_TOO_MANY_REFERENCES"));
        };
        self.dreamina()?.translation_languages(clip).await.map(Some)
    }
}

/// The references as the Dreamina CLI uploads them.
async fn dreamina_references(refs: &References, resolved: &ResolvedMedia) -> Result<Vec<ImageReference>, MediaFailure> {
    let operation = match resolved.kind.as_str() {
        "video" => "video-generation",
        "audio" => "audio-generation",
        _ => "image-generation",
    };
    refs.prepare(&Target { endpoint: "cli://dreamina-canvas/resource/upload", account: DREAMINA_LANE, model: &resolved.model, operation })
        .await
        .map_err(adapter_failure)
}

impl StudioGenerator {
    /// `resolveXaiAuth(lane)`: the API key of `xai`, the signed-in account's bearer of `grok-oauth`.
    async fn xai_auth(&self, lane: &str, file: Option<&Path>) -> Result<Auth, MediaFailure> {
        if lane == "xai" {
            self.parts.probe.api_key_auth("xai").await.map_err(fetch_failure)
        } else {
            self.parts.provider_auth.oauth("grok-oauth", file).await.map_err(fetch_failure)
        }
    }
}

/// Every image a GPT Image engine drew, with the usage its request reported.
fn engine_result(out: codex_image::CodexImage) -> GeneratedMedia {
    let outputs = out.images.into_iter().map(|bytes| MediaOutput::new(bytes, out.mime.clone(), None)).collect();
    GeneratedMedia { outputs, revised_prompt: out.revised_prompt, usage: out.usage, credits: None, warning: None }
}

fn image_result(out: image_api::GeneratedImage) -> GeneratedMedia {
    GeneratedMedia::single(out.bytes, out.mime, out.revised_prompt, None, out.usage)
}

/// Several images of one request: its first revision of the prompt and the usage the request reported.
fn images_result(images: Vec<image_api::GeneratedImage>) -> GeneratedMedia {
    let revised_prompt = images.iter().find_map(|image| image.revised_prompt.clone());
    let usage = images.iter().find_map(|image| image.usage.clone());
    let outputs = images.into_iter().map(|image| MediaOutput::new(image.bytes, image.mime, None)).collect();
    GeneratedMedia { outputs, revised_prompt, usage, credits: None, warning: None }
}

/// `recordMediaUsage`'s account: `ACCOUNT_PROVIDERS.includes(lane) ? currentProviderAccountId(lane) : ''`
/// for the account the job was pinned to (empty: the chat's selection).
pub fn ledger_account_of(data_dir: PathBuf, host: Vec<(String, PathBuf)>, selected: Arc<dyn SelectedAccounts>) -> Arc<dyn LedgerAccounts> {
    Arc::new(LedgerAccountOf { data_dir, host, selected })
}

struct LedgerAccountOf {
    data_dir: PathBuf,
    host: Vec<(String, PathBuf)>,
    selected: Arc<dyn SelectedAccounts>,
}

#[async_trait]
impl LedgerAccounts for LedgerAccountOf {
    async fn account(&self, lane: &str, pinned: &str) -> String {
        if !ACCOUNT_PROVIDERS.contains(&lane) {
            return String::new();
        }
        let base = AccountScope::under_host(self.host.clone());
        let scope = if pinned.is_empty() { base } else { base.with(&self.data_dir, lane, pinned).unwrap_or_default() };
        scope.account_id(lane, self.selected.as_ref()).await
    }
}
