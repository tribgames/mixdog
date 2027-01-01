//! The one real [`CompactionWorld`]: a compaction's session side, built from the process's
//! services. Each fact is the existing implementation over a service this world is given; the
//! three services nothing else provides are here: the provider traits of a route
//! ([`RegisteredRouteTraits`]), a session's request state ([`ProcessSessionRequests`]) and the
//! saved request the loop's sends leave behind (`SideQuestionStore`).

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::boundary::CompactSettings;
use mixdog_agent::compact::compactor::{Handoff, HandoffSource, PlannedHandoff, Work};
use mixdog_agent::compact::summary_run::SummaryMode;
use mixdog_agent::env::{Clock, CompactError, SeatedRoute};
use mixdog_ai::service::model_proxy_inline::AttachmentReader;
use mixdog_core_api::domain::ext::DocumentText;
use mixdog_core_api::domain::provider::{MediaSupport, ModelRequest, RequestOptions};
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::ProviderId;
use mixdog_services::memory::sensitive::SensitiveStore;
use mixdog_store::schema::record::Header;
use serde_json::Value;

use super::attachment_reference::{AttachmentFiles, ReferencedMedia};
use super::compaction_redactor::SensitiveRedactor;
use super::compactors::{CompactionFacts, CompactionWorld};
use super::media::{AttachmentFacts, MediaLowering};
use super::media_route::{MediaRoute, MediaRules, RouteImages};
use super::recipient_media::RouteMedia;
use super::run_seams::CacheLapse;
use super::side_question_store::{NoSavedRequest, SideQuestionStore};
use super::summary_host::SummaryServices;
use super::summary_routes::{ForkSender, SavedRequest, SessionFork, SummaryHost, SummaryRoutes};
use mixdog_core_config::config::Config;
use mixdog_core_ports::ports::route_facts::RouteFacts;

/// What a registered provider declares of its wire (Node reads `provider.nativePdf` and
/// `provider.nativeDocuments` off the provider object the registry holds; here they are the
/// registered adapter's own declarations). A route an agent serves has no adapter, and declares nothing.
#[derive(Clone)]
pub struct RegisteredRouteTraits {
    facts: Arc<dyn RouteFacts>,
}

impl RegisteredRouteTraits {
    pub fn new(facts: Arc<dyn RouteFacts>) -> Self {
        Self { facts }
    }

    /// Like route admission, follows retired provider IDs without building a new adapter.
    pub fn native_pdf(&self, provider: &str) -> bool {
        self.facts.registered(&provider.to_lowercase()).is_none_or(|adapter| adapter.native_pdf())
    }

    /// `provider.nativeDocuments === false`: the registered provider takes no document block of any
    /// kind. A name nothing registered declares nothing.
    pub fn no_documents(&self, provider: &str) -> bool {
        self.facts.registered(&provider.to_lowercase()).is_some_and(|adapter| adapter.native_documents() == Some(false))
    }
}

/// A request that only names `model`, to ask an adapter about it.
fn naming(model: &str) -> ModelRequest {
    ModelRequest { model: model.to_owned(), messages: Vec::new(), tools: Vec::new(), options: RequestOptions::default() }
}

#[async_trait]
impl RouteMedia for RegisteredRouteTraits {
    /// `None` for a route an agent serves, which decides for itself, and while it cannot be learned, where the send tells why.
    async fn support(&self, provider: &str, model: &str) -> Option<MediaSupport> {
        let adapter = self.facts.registered(&provider.to_lowercase())?;
        let request = naming(model);
        adapter.learn_media(&request).await.ok()?;
        Some(adapter.media_support(&request).await)
    }
}

#[async_trait]
impl RouteImages for RegisteredRouteTraits {
    /// What the send's own guard decides (`registry::egress`): a route that reads no image is sent none. A name nothing
    /// registered is a route an agent serves, which decides for itself.
    async fn takes_images(&self, provider: &str, model: &str) -> bool {
        let Some(adapter) = self.facts.registered(&provider.to_lowercase()) else { return true };
        mixdog_image_egress::route::resolve(&adapter.image_route(&naming(model)).await).policy().vision
    }

    async fn media_rules(&self, provider: &str, model: &str) -> MediaRules {
        use mixdog_image_egress::route::WireBranch::{AnthropicMessages, VertexClaude};
        let Some(adapter) = self.facts.registered(&provider.to_lowercase()) else { return MediaRules::default() };
        let request = naming(model);
        let branch = adapter.image_route(&request).await.branch;
        MediaRules { counts_pdf_pages: matches!(branch, AnthropicMessages | VertexClaude), host: adapter.codec().media_host(&request) }
    }
}

/// `isAgentOwner(session)`: the owner, trimmed and lower-cased, is `agent`. The one predicate of the
/// run host's agent-owner gates (compaction facts, side-question capture and rebuild).
pub(crate) use mixdog_store::agent_mode::is_agent_owner;

/// The route's provider as the compaction reads it from the session header.
fn route_provider(header: &Header) -> &str {
    header.get("provider").and_then(Value::as_str).map_or("", mixdog_js::js_trim)
}

/// A session's request state: the saved requests the loop's sends record.
pub struct ProcessSessionRequests {
    /// The store the loop's sends record into; the one SideWiring shares.
    pub saved: Arc<SideQuestionStore>,
}

impl ProcessSessionRequests {
    pub fn new(saved: Arc<SideQuestionStore>) -> Self {
        Self { saved }
    }
}

/// The process services a compaction reads through.
pub struct CompactionServices {
    /// The saved configuration (`loadConfig()`).
    pub config: Config,
    /// The sensitive values the session's tool calls marked.
    pub sensitive: Arc<SensitiveStore>,
    /// The extension host's document extraction.
    pub docs: Arc<dyn DocumentText>,
    /// The attachment store's bytes.
    pub reader: Arc<dyn AttachmentReader>,
    /// What the attachment store recorded about each stored file.
    pub attachment_facts: Arc<dyn AttachmentFacts>,
    /// The attachment store's files, for referencing media by path.
    pub files: Arc<dyn AttachmentFiles>,
    pub routes: RegisteredRouteTraits,
    pub requests: ProcessSessionRequests,
    /// The runtime around a session's summary route plan.
    pub summaries: Arc<SummaryServices>,
}
#[cfg(test)]
pub(crate) mod tests {
    use async_trait::async_trait;
    use mixdog_agent::message::AgentMessage;
    use mixdog_agent::offload::{Artifact, ArtifactStore};
    use mixdog_ai::catalog::{CatalogService, CatalogSnapshot, ModelsDevSource};
    use mixdog_ai::oauth::CredentialIo;
    use mixdog_ai::registry::providers::{ProviderBuilder, ProviderRegistry};
    use mixdog_ai::service::model_proxy_inline::ReadError;
    use mixdog_ai::transport::http::{HttpResponse, HttpSend};
    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::ext::{ExtError, PdfIntake};
    use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
    use mixdog_core_api::domain::mock::{MockAttempt, MockFileService, MockProcessManager, MockProgress, MockProvider};
    use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ModelRequest, ModelStream, ProviderAdapter, ProviderError, WireCodec, WireRequest};
    use mixdog_core_api::domain::retry::RetryPolicy;
    use mixdog_core_api::domain::tool::ToolIo;
    use mixdog_core_api::mock::MockStatePublisher;
    use mixdog_protocol::message_class::user_text::Blobs;
    use serde_json::{Map, json};

    use super::*;
    use crate::run_host::assemble::CompactorInput;
    use crate::run_host::attachment_reference::{InvalidReference, OriginalFile, StoredFile};
    use crate::run_host::compactors::SessionCompactors;
    use crate::run_host::host_seams::CompactorSource;
    use crate::run_host::media::StoredFacts;
    use crate::run_host::summary_host::SummaryDeps;
    use mixdog_core_config::config::ConfigLanes;
    use mixdog_core_ports::ports::route_facts::{AgentAnswer, AgentAsk, CatalogFacts, RouteSender};
    use mixdog_core_session::session::StoredRows;

    const NOW: i64 = 1_800_000_000_000;

    struct Docs;
    #[async_trait]
    impl DocumentText for Docs {
        async fn office_text(&self, _: &ThreadId, _: &str, _: &str) -> Result<Option<String>, ExtError> {
            Ok(None)
        }
        async fn pdf_text(&self, _: &ThreadId, _: &str) -> Result<String, ExtError> {
            Ok(String::new())
        }
        async fn pdf_counts(&self, _: &ThreadId, _: &str) -> Result<PdfIntake, ExtError> {
            unreachable!("no PDF in this conversation")
        }
    }
    struct Store;
    #[async_trait]
    impl AttachmentReader for Store {
        /// A long pasted text; nothing else is there.
        async fn read(&self, reference: &str) -> Result<Vec<u8>, ReadError> {
            if reference.starts_with("7e") { Ok("pasted text ".repeat(10_000).into_bytes()) } else { Err(ReadError::Permanent) }
        }
    }
    struct Recorded;
    #[async_trait]
    impl AttachmentFacts for Recorded {
        /// A screen capture of 400 KB of base64; nothing is recorded of anything else.
        async fn facts(&self, reference: &str) -> Option<StoredFacts> {
            reference.starts_with("ca").then(|| StoredFacts { size_bytes: 300_000, ..StoredFacts::default() })
        }
    }
    struct Files;
    #[async_trait]
    impl AttachmentFiles for Files {
        async fn store_inline(&self, _: &str, _: &str, _: &str) -> Option<StoredFile> {
            None
        }
        async fn named_file(&self, _: &str, _: &str, _: &str, _: Option<&OriginalFile>) -> Result<String, ()> {
            Err(())
        }
        fn blob_path(&self, reference: &str) -> Result<String, InvalidReference> {
            Ok(reference.to_owned())
        }
    }
    struct Archive;
    #[async_trait]
    impl ArtifactStore for Archive {
        async fn persist(&self, content: &str) -> Option<Artifact> {
            Some(Artifact { display_path: "a.jsonl".into(), path: "a.jsonl".into(), lines: content.lines().count(), sha256: "ab".repeat(32) })
        }
        async fn preview(&self, content: &str) -> Option<Artifact> {
            self.persist(content).await
        }
    }
    struct NoBlobs;
    #[async_trait]
    impl mixdog_agent::compact::blob_reads::BlobReads for NoBlobs {
        async fn read_with(&self, work: mixdog_agent::compact::blob_reads::StoreWork) -> Result<(), mixdog_agent::compact::blob_reads::StoreUnavailable> {
            work(self);
            Ok(())
        }
    }
    struct Fixed;
    impl Clock for Fixed {
        fn now_ms(&self) -> i64 {
            NOW
        }
    }
    struct Offline;
    #[async_trait]
    impl HttpSend for Offline {
        async fn send(&self, _: WireRequest, _exchange: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
        }
    }
    /// A scripted adapter that declares what its config entry says of its documents.
    struct Declared {
        inner: MockProvider,
        exhausted: bool,
        native_pdf: bool,
        native_documents: Option<bool>,
        blind: bool,
    }
    #[async_trait]
    impl ProviderAdapter for Declared {
        fn release_send(&self, _group: &str) {}
        fn id(&self) -> &ProviderId {
            self.inner.id()
        }
        fn codec(&self) -> &dyn WireCodec {
            self.inner.codec()
        }
        fn retry_policy(&self) -> &RetryPolicy {
            self.inner.retry_policy()
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            self.inner.keepalive()
        }
        async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            if self.exhausted {
                let mut error = ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::NotSent);
                error.code = Some("provider_accounts_exhausted".into());
                error.message = "private refusal".into();
                return Err(error);
            }
            self.inner.attempt(request).await
        }
        fn native_pdf(&self) -> bool {
            self.native_pdf
        }
        async fn image_route(&self, request: &ModelRequest) -> mixdog_image_egress::route::RouteFacts {
            use mixdog_image_egress::route::{RouteFacts, Vision, WireBranch};
            RouteFacts::declared("declared", &request.model, WireBranch::CompatChat, if self.blind { Vision::No } else { Vision::Yes })
        }
        fn native_documents(&self) -> Option<bool> {
            self.native_documents
        }
    }

    /// Builds a scripted adapter for any enabled name, declaring the `nativePdf` and
    /// `nativeDocuments` its config entry carries (a PDF-native adapter without one).
    struct Builder;
    fn rejected(status: u16) -> MockAttempt {
        MockAttempt::Rejected(mixdog_core_api::domain::provider::ErrorResponse { status: Some(status), headers: Vec::new(), body: Vec::new() })
    }

    #[async_trait]
    impl ProviderBuilder for Builder {
        async fn build(&self, _: &str, config: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
            Ok(Arc::new(Declared {
                inner: MockProvider::new(config["refusal"].as_u64().map(|status| rejected(u16::try_from(status).unwrap()))),
                exhausted: config["exhausted"] == true,
                native_pdf: config.get("nativePdf").and_then(Value::as_bool).unwrap_or(true),
                native_documents: config.get("nativeDocuments").and_then(Value::as_bool),
                blind: config["blind"] == true,
            }))
        }
        async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn available(&self, _: &str) -> bool {
            true
        }
        async fn oauth_credentials_usable(&self, _: &str) -> Result<bool, String> {
            Ok(false)
        }
    }
    /// A registry that holds what a config enabling these providers leaves it.
    async fn registry_of(config: Value) -> Arc<ProviderRegistry> {
        let registry = Arc::new(ProviderRegistry::new(Arc::new(Builder)));
        registry.init_providers(config.as_object().unwrap()).await.unwrap();
        registry
    }

    /// `anthropic` and `openai` take a PDF; `groq` declares it does not.
    pub(crate) async fn registry() -> Arc<ProviderRegistry> {
        registry_of(json!({ "anthropic": { "enabled": true }, "openai": { "enabled": true }, "groq": { "enabled": true, "nativePdf": false, "blind": true }, "opencode-go-oauth": { "enabled": true, "nativePdf": false } })).await
    }

    fn header(provider: &str) -> Header {
        let Value::Object(header) = json!({ "provider": provider, "model": "m", "compaction": { "conversationThresholdTokens": 1 } }) else { unreachable!() };
        header
    }

    fn thread() -> ThreadId {
        ThreadId::from("sess_a".to_owned())
    }

    /// The services over the real ones and a config file under dir; the saved-request store is the
    /// caller's to record into.
    pub(crate) async fn services_with(
        dir: &std::path::Path,
        agent: Value,
        sensitive: Arc<SensitiveStore>,
        saved: Arc<SideQuestionStore>,
    ) -> CompactionServices {
        services_over(dir, agent, sensitive, saved, registry().await, Map::new()).await
    }
    /// [`services_with`] over the providers `registry` holds, with `snapshot` as the configuration
    /// the summary reads.
    pub(crate) async fn services_over(
        dir: &std::path::Path,
        agent: Value,
        sensitive: Arc<SensitiveStore>,
        saved: Arc<SideQuestionStore>,
        registry: Arc<ProviderRegistry>,
        snapshot: Map<String, Value>,
    ) -> CompactionServices {
        let tokens = mixdog_rt::testing::tokens();
        let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let path = dir.join("mixdog-config.json");
        crate::run_host::fixture_fs::write(&path, serde_json::to_vec(&json!({ "agent": agent })).unwrap());
        let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
        let clock: Arc<dyn Clock> = Arc::new(Fixed);
        let catalog = cold_catalog(dir).await;
        let facts = route_facts(registry, catalog.clone(), config.clone());
        let summaries = SummaryServices::new(SummaryDeps {
            facts: facts.clone(),
            catalog,
            config: Arc::new(move || snapshot.clone()),
            env: Arc::new(|_| None),
            clock: clock.clone(),
            data_dir: AbsPath::new(dir).unwrap(),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(MockProcessManager::default()),
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            ledger: Arc::new(|| None),
        });
        CompactionServices {
            config,
            sensitive,
            docs: Arc::new(Docs),
            reader: Arc::new(Store),
            attachment_facts: Arc::new(Recorded),
            files: Arc::new(Files),
            routes: RegisteredRouteTraits::new(facts),
            requests: ProcessSessionRequests::new(saved),
            summaries: Arc::new(summaries),
        }
    }
    /// The services over the real ones, for a test that records nothing into them.
    pub(crate) async fn services(dir: &std::path::Path, agent: Value, sensitive: Arc<SensitiveStore>) -> CompactionServices {
        services_with(dir, agent, sensitive, Arc::new(SideQuestionStore::new())).await
    }
    async fn world(dir: &std::path::Path, agent: Value, sensitive: Arc<SensitiveStore>) -> ProcessCompactionWorld {
        ProcessCompactionWorld::new(services(dir, agent, sensitive).await)
    }
    /// A catalog with nothing listed, over the models.dev file of `dir` (none).
    pub(crate) async fn cold_catalog(dir: &std::path::Path) -> Arc<CatalogService> {
        let tokens = mixdog_rt::testing::tokens();
        let metadata = ModelsDevSource::new(Arc::new(Offline), dir.to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
        Arc::new(CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await)
    }

    /// The process's route facts over `registry`, with an agent outside the loop serving the route provider
    /// `acp-agent`, as the composition wraps them.
    pub(crate) fn route_facts(registry: Arc<ProviderRegistry>, catalog: Arc<CatalogService>, config: Config) -> Arc<dyn RouteFacts> {
        let readiness = mixdog_ai::catalog::ProviderReadiness::new(registry.clone(), catalog.clone());
        if let Some(providers) = config.agent().get("providers").and_then(Value::as_object) {
            readiness.set_providers(providers.clone());
        }
        Arc::new(OutsideAgent(Arc::new(CatalogFacts { catalog, readiness, registry, config, unsupported: Arc::default() })))
    }

    /// [`route_facts`] over `registry`, with a cold catalog and an empty config, both in `dir`.
    pub(crate) async fn facts_in(dir: &std::path::Path, registry: Arc<ProviderRegistry>) -> Arc<dyn RouteFacts> {
        let tokens = mixdog_rt::testing::tokens();
        let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) = Config::open(dir.join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
        route_facts(registry, cold_catalog(dir).await, config)
    }

    /// Route facts that answer the route provider `acp-agent` with an agent that says what it was asked.
    struct OutsideAgent(Arc<dyn RouteFacts>);
    const AGENT: &str = "acp-agent";
    #[async_trait]
    impl RouteFacts for OutsideAgent {
        fn is_known(&self, provider: &str, config: &Map<String, Value>) -> bool {
            provider == AGENT || self.0.is_known(provider, config)
        }
        async fn ensure_ready(&self, config: &Map<String, Value>, provider: &str) -> Result<(), String> {
            if provider == AGENT { Ok(()) } else { self.0.ensure_ready(config, provider).await }
        }
        fn model_meta(&self, provider: &str, model: &str) -> Value {
            self.0.model_meta(provider, model)
        }
        fn window_meta(&self, provider: &str, model: &str, meta: &Value) -> Option<Value> {
            self.0.window_meta(provider, model, meta)
        }
        fn catalog_knows(&self, model: &str, provider: &str) -> bool {
            self.0.catalog_knows(model, provider)
        }
        fn fast_capable(&self, provider: &str, meta: &Value, effort: Option<&str>, params: &Value) -> bool {
            self.0.fast_capable(provider, meta, effort, params)
        }
        fn ultrafast_capable(&self, provider: &str, meta: &Value) -> bool {
            self.0.ultrafast_capable(provider, meta)
        }
        async fn sender(&self, providers: Option<&Map<String, Value>>, provider: &str) -> Result<Option<RouteSender>, String> {
            if provider == AGENT { Ok(Some(RouteSender::Agent(Arc::new(Asked)))) } else { self.0.sender(providers, provider).await }
        }
        fn registered(&self, provider: &str) -> Option<Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>> {
            (provider != AGENT).then(|| self.0.registered(provider)).flatten()
        }
        fn init_error(&self, provider: &str) -> Option<String> {
            (provider != AGENT).then(|| self.0.init_error(provider)).flatten()
        }
    }
    struct Asked;
    #[async_trait]
    impl AgentAsk for Asked {
        async fn ask(&self, model: &str, _effort: Option<&str>, system: &str, prompt: &str) -> Result<AgentAnswer, String> {
            Ok(AgentAnswer { text: format!("{AGENT}|{model}|{system}|{prompt}"), stop_reason: Some("end_turn".to_owned()), ..Default::default() })
        }
    }

    /// With no Maintainer route the summary is the session's own model's to write, and a session on an agent outside
    /// the loop has that agent for its model: the session step resolves to it with no provider of that name in the
    /// registry, and its request is asked of the agent. For a provider nobody serves, the route is unavailable as it was.
    #[tokio::test]
    async fn a_session_on_an_outside_agent_has_its_summary_written_by_that_agent() {
        use mixdog_agent::compact::summary_run::{RouteResolver, RouteStep, SummaryCall, SummaryFailure};
        use mixdog_agent::one_shot::CallShape;
        let dir = tempfile::tempdir().unwrap();
        let services = services(dir.path(), json!({}), Arc::default()).await;
        let routes = |provider: &str| SummaryRoutes::new(services.summaries.host(&thread(), &header(provider)));
        assert!(routes("acp-agent").resolve(RouteStep::Maintainer).await.unwrap().is_none(), "no Maintainer route is configured");
        let route = routes("acp-agent").resolve(RouteStep::Session).await.unwrap().expect("the session's own route");
        assert_eq!((route.step, route.provider_name.as_str(), route.model.as_str()), (RouteStep::Session, "acp-agent", "m"));
        let call =
            SummaryCall { model: route.model.clone(), max_output_tokens: None, max_output_tokens_at_most: None, fast: false, shape: CallShape::compaction() };
        let response = route.sender.send("SYSTEM", "PROMPT", &call).await.expect("the agent's answer");
        assert_eq!(response.text, "acp-agent|m|SYSTEM|PROMPT");
        assert_eq!(response.stop, Some(mixdog_core_api::domain::provider::StopReason::EndTurn));
        assert!(!response.tool_call);

        let Err(SummaryFailure::Failed(other)) = routes("never-registered").resolve(RouteStep::Session).await else { panic!("nobody answers for it") };
        assert_eq!(other, "compact summary route unavailable: never-registered/m");
    }

    /// A provider that runs one request at a time on a lane, as a socket's owner does until the answer ends: four texts written at
    /// once are out together, each on a lane that is closed with it and serves its second request too, all booked to the session.
    #[tokio::test]
    async fn texts_written_at_once_have_a_lane_each() {
        use mixdog_agent::compact::summary_run::{RouteResolver, RouteStep, SummaryCall};
        use mixdog_agent::one_shot::CallShape;
        use std::sync::Mutex;

        struct Held {
            inner: MockProvider,
            owned: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
            together: tokio::sync::Barrier,
            seen: Mutex<Vec<(String, Option<String>)>>,
            closed: Mutex<Vec<String>>,
        }
        #[async_trait]
        impl ProviderAdapter for Held {
            fn release_send(&self, _group: &str) {}
            fn id(&self) -> &ProviderId {
                self.inner.id()
            }
            fn codec(&self) -> &dyn WireCodec {
                self.inner.codec()
            }
            fn retry_policy(&self) -> &RetryPolicy {
                self.inner.retry_policy()
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                self.inner.keepalive()
            }
            async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                let options = &request.options;
                let key = options.transport_scope.clone().or_else(|| options.session_id.clone()).unwrap();
                let lane = self.owned.lock().unwrap().entry(key.clone()).or_default().clone();
                let _owner = lane.lock().await;
                let first = {
                    let mut seen = self.seen.lock().unwrap();
                    seen.push((key, options.usage_session_id.clone()));
                    seen.len() <= 4
                };
                if first {
                    self.together.wait().await;
                }
                self.inner.attempt(request).await
            }
            fn release_transport_scope(&self, scope: &str) {
                self.closed.lock().unwrap().push(scope.to_owned());
            }
        }
        struct Serves(Arc<Held>);
        #[async_trait]
        impl ProviderBuilder for Serves {
            async fn build(&self, _: &str, _: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
                Ok(self.0.clone())
            }
            async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
                Ok(Vec::new())
            }
            fn available(&self, _: &str) -> bool {
                true
            }
            async fn oauth_credentials_usable(&self, _: &str) -> Result<bool, String> {
                Ok(false)
            }
        }

        let held = Arc::new(Held {
            inner: MockProvider::new((0..5).map(|_| MockAttempt::Body(b"t:written\ndone\n".to_vec()))),
            owned: Mutex::default(),
            together: tokio::sync::Barrier::new(4),
            seen: Mutex::default(),
            closed: Mutex::default(),
        });
        let registry = Arc::new(ProviderRegistry::new(Arc::new(Serves(held.clone()))));
        registry.init_providers(json!({ "anthropic": { "enabled": true } }).as_object().unwrap()).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let services = services_over(dir.path(), json!({}), Arc::default(), Arc::new(SideQuestionStore::new()), registry, Map::new()).await;
        let routes = SummaryRoutes::new(services.summaries.host(&thread(), &header("anthropic")));
        let write = async |requests: usize| {
            let route = routes.resolve(RouteStep::Session).await.unwrap().unwrap();
            let call = SummaryCall { model: "m".into(), max_output_tokens: None, max_output_tokens_at_most: None, fast: false, shape: CallShape::compaction() };
            for _ in 0..requests {
                assert_eq!(route.sender.send("SYSTEM", "PROMPT", &call).await.expect("answered").text, "written");
            }
        };
        let all = futures::future::join4(write(2), write(1), write(1), write(1));
        tokio::time::timeout(std::time::Duration::from_secs(20), all).await.expect("none waits for another's answer");
        let seen = held.seen.lock().unwrap().clone();
        assert!(seen.iter().all(|(_, session)| session.as_deref() == Some("sess_a")), "{seen:?}");
        let mut lanes: Vec<String> = seen.into_iter().map(|(lane, _)| lane).collect();
        assert!(lanes[..4].contains(&lanes[4]), "the second request of a text is on its lane");
        lanes.sort();
        lanes.dedup();
        let mut closed = held.closed.lock().unwrap().clone();
        closed.sort();
        assert_eq!((lanes.len(), &closed), (4, &lanes));
    }

    /// With the default route on an agent outside the loop and a Maintainer that has no route of its own, a session's
    /// title is written by that agent, as a summary on that route is, instead of failing on a provider the registry
    /// never held.
    #[tokio::test]
    async fn a_title_on_an_outside_agents_route_is_written_by_that_agent() {
        use mixdog_core_session::session::session_title::TitleModel;
        let dir = tempfile::tempdir().unwrap();
        let snapshot = json!({ "enabledAgents": ["maintainer"], "default": { "provider": "acp-agent", "model": "m" } }).as_object().unwrap().clone();
        let services = services_over(dir.path(), json!({}), Arc::default(), Arc::new(SideQuestionStore::new()), registry().await, snapshot).await;
        let titles = services.summaries.title_completion();
        assert!(titles.routed());
        let title = titles.generate("fix the parser", "sess_a", "", &mixdog_rt::CancellationToken::new()).await.expect("the agent's title");
        assert!(title.starts_with("acp-agent|m|") && title.ends_with("|fix the parser"), "{title}");
    }

    fn capture(n: u32) -> mixdog_core_api::domain::provider::ContentPart {
        use mixdog_core_api::domain::provider::{BinarySource, ContentPart};
        ContentPart::File { source: BinarySource::AttachmentRef(format!("ca{n:062}")), mime_type: "image/png".into(), filename: None, text: None }
    }

    /// The compactor of a turn hears of a request refused for its size, and the next turn's knows nothing of it; a move to a
    /// model that reads no image leaves none to count or take out.
    #[tokio::test]
    async fn a_refused_size_is_answered_once_and_a_compactor_follows_its_session_to_another_route() {
        use mixdog_core_api::domain::provider::Content;

        let dir = tempfile::tempdir().unwrap();
        let compactors = SessionCompactors::new(Arc::new(world(dir.path(), json!({}), Arc::default()).await), Arc::new(Fixed));
        let settings = || CompactSettings { auto: true, context_window: Some(1_000_000), ..CompactSettings::default() };
        let of_a_turn = async || {
            let input = CompactorInput { settings: settings(), rows: Arc::new(StoredRows::new()), archive: Arc::new(Archive), blobs: Arc::new(NoBlobs) };
            compactors.compactor(&thread(), &header("anthropic"), &[], input).await.unwrap()
        };
        let messages: Vec<AgentMessage> = (0..41).map(|n| AgentMessage::user_content(Content::Parts(vec![capture(n)]))).collect();
        let turn = of_a_turn().await;
        assert!(turn.preflight_attachments(&messages).await.is_none());
        assert!(turn.cut_media(&messages, mixdog_agent::compact::triggers::MediaExcess::Count { most: None }));
        assert!(turn.preflight_attachments(&messages).await.is_some());
        assert!(turn.preflight_attachments(&messages).await.is_none());
        let next = of_a_turn().await;
        assert!(next.preflight_attachments(&messages).await.is_none() && !next.request_media(&messages));

        let sighted = next.estimate_tokens(&messages);
        let moved = next.resized(&SeatedRoute { header: header("groq"), settings: settings() }).expect("the compactor of the new route");
        assert!(moved.preflight_attachments(&messages).await.is_none());
        let blind = moved.estimate_tokens(&messages);
        assert!(blind * 10 < sighted, "{blind} of {sighted}");
    }

    /// Defect caught: the session's compactor let the reading of its stored files go by, so between turns, where nothing else
    /// reads them, a long text weighed nothing and pictures past the route's size counted for none.
    #[tokio::test]
    async fn a_session_compactor_prepared_for_its_messages_weighs_their_stored_files() {
        use mixdog_core_api::domain::provider::{BinarySource, Content, ContentPart};

        let dir = tempfile::tempdir().unwrap();
        let compactors = SessionCompactors::new(Arc::new(world(dir.path(), json!({}), Arc::default()).await), Arc::new(Fixed));
        let settings = CompactSettings { auto: true, context_window: Some(1_000_000), ..CompactSettings::default() };
        let input = CompactorInput { settings, rows: Arc::new(StoredRows::new()), archive: Arc::new(Archive), blobs: Arc::new(NoBlobs) };
        let compactor = compactors.compactor(&thread(), &header("anthropic"), &[], input).await.unwrap();
        let stored = |part| AgentMessage::user_content(Content::Parts(vec![part]));
        let pasted = stored(ContentPart::File {
            source: BinarySource::AttachmentRef("7e".repeat(32)),
            mime_type: "text/plain".into(),
            filename: None,
            text: Some(Default::default()),
        });
        let captures: Vec<AgentMessage> = (0..90).map(|n| stored(capture(n))).collect();
        compactor.prepare(std::slice::from_ref(&pasted)).await;
        compactor.prepare(&captures).await;
        let weight = compactor.estimate_tokens(&[pasted]);
        assert!(weight > 10_000 && compactor.request_media(&captures), "{weight}");
    }

    #[tokio::test]
    async fn a_turn_that_comes_back_to_a_lapsed_cache_sends_its_old_captures_by_reference() {
        use mixdog_core_api::domain::provider::Content;

        let dir = tempfile::tempdir().unwrap();
        let world = world(dir.path(), json!({}), Arc::default()).await.with_cache_lapse(Arc::new(|header| header.get("lapsed").is_some()));
        let messages: Vec<AgentMessage> = (0..12).map(|n| AgentMessage::user_content(Content::Parts(vec![capture(n)]))).collect();
        let mut header = header("anthropic");
        for rewritten in [false, true] {
            let facts = world.facts(&thread(), &header, &[], &CompactSettings::default()).await;
            assert_eq!(facts.attachments.preflight(&messages, 1_000_000, true).await.is_some(), rewritten);
            header.insert("lapsed".into(), json!(true));
        }
    }

    /// The images of a session that never compacts on its own make room in the window; the others are left for the compaction.
    #[tokio::test]
    async fn the_attachments_follow_the_sessions_automatic_compaction() {
        use mixdog_core_api::domain::provider::Content;

        let dir = tempfile::tempdir().unwrap();
        let world = world(dir.path(), json!({}), Arc::default()).await;
        let mut messages = vec![AgentMessage::user("word ".repeat(150_000))];
        messages.extend((0..20).map(|n| AgentMessage::user_content(Content::Parts(vec![capture(n)]))));
        for (auto, rewritten) in [(true, false), (false, true)] {
            let settings = CompactSettings { auto, ..CompactSettings::default() };
            let facts = world.facts(&thread(), &header("anthropic"), &[], &settings).await;
            assert_eq!(facts.attachments.preflight(&messages, 200_000, true).await.is_some(), rewritten, "auto {auto}");
        }
    }

    #[tokio::test]
    async fn the_fold_summarizes_the_round_that_settled_after_compactor_assembly() {
        use mixdog_agent::env::{CompactRequest, CompactTrigger};
        use mixdog_agent::message::{ToolKind, content_text};
        use mixdog_agent::response::ModelResponse;
        use mixdog_core_api::domain::provider::{RequestOptions, ToolCall};

        use crate::run_host::side_requests::{RunSide, SideRequests};

        let dir = tempfile::tempdir().unwrap();
        let services = services(dir.path(), json!({ "compaction": { "summaryMode": "self" } }), Arc::default()).await;
        let side = SideRequests {
            store: services.requests.saved.clone(),
            caching: Arc::new(|_, _| true),
            docs: services.docs.clone(),
            reader: services.reader.clone(),
            facts: services.attachment_facts.clone(),
            clock: Arc::new(Fixed),
        };
        let thread = thread();
        let tap = |thread, provider: Arc<MockProvider>| side.tap(RunSide { thread, provider_name: "openai".into(), provider, agent_owner: false });
        let request = |messages: &[AgentMessage]| ModelRequest {
            model: "m".into(),
            messages: messages.iter().map(AgentMessage::wire).collect(),
            tools: Vec::new(),
            options: RequestOptions::default(),
        };
        let reply = |content: &str| ModelResponse { content: content.into(), ..ModelResponse::default() };
        let provider = |text: &str| Arc::new(MockProvider::new([MockAttempt::Body(format!("t:{text}\ndone\n").into_bytes())]));
        let old = provider("summary of the prior turn");
        tap(thread.clone(), old.clone()).begin(&request(&[AgentMessage::user("old request")])).settle(&reply("old reply"));

        let compactors = SessionCompactors::new(Arc::new(ProcessCompactionWorld::new(services)), Arc::new(Fixed));
        let mut header = header("openai");
        header.insert("contextWindow".into(), json!(200_000));
        let compactor = compactors
            .compactor(
                &thread,
                &header,
                &[],
                CompactorInput {
                    settings: CompactSettings { context_window: Some(200_000), ..CompactSettings::default() },
                    rows: Arc::new(StoredRows::new()),
                    archive: Arc::new(Archive),
                    blobs: Arc::new(NoBlobs),
                },
            )
            .await
            .unwrap();

        let latest = provider("summary of the settled work");
        let mut messages = vec![
            AgentMessage::user("current request"),
            AgentMessage::assistant(
                "checking the build",
                vec![ToolCall { id: "check".into(), name: "check_build".into(), arguments: json!({}), native_type: None }],
            ),
            AgentMessage::tool_text("check", "Build succeeded", ToolKind::Normal),
        ];
        tap(thread, latest.clone()).begin(&request(&messages)).settle(&reply("second round"));
        messages.push(AgentMessage::assistant("second round", Vec::new()));
        let other = provider("summary of a different session");
        tap(ThreadId::from("other"), other.clone()).begin(&request(&messages)).settle(&reply("unrelated reply"));

        let output = compactor
            .compact(CompactRequest {
                messages: &messages,
                budget_tokens: 10_000,
                trigger: CompactTrigger::Auto,
                require_reduction: false,
                reference_latest_attachments: false,
                active_turn: true,
                latest_user_prefix: "",
                tail_reminder: None,
                spent: None,
            })
            .await
            .unwrap();

        assert!(output.summary_route.is_some_and(|route| route.forked));
        assert!(output.messages.iter().any(|m| content_text(&m.message.content).contains("summary of the settled work")));
        let calls = |provider: &MockProvider| provider.attempts.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!((calls(&latest), calls(&old), calls(&other)), (1, 0, 0));
    }

    /// The merge a compaction left waits for the next note only where that is a fork of the session's own request which writes its
    /// addition: another summary model, a Maintainer of the same model, another mode or a session that has sent none leaves it to be
    /// written at once.
    #[tokio::test]
    async fn the_merge_waits_for_the_next_note_only_where_the_session_can_be_forked() {
        use mixdog_agent::compact::kept::{Held, Kept};
        use mixdog_agent::compact::recap::Recap;
        use mixdog_agent::compact::running::RunningSummary;

        let held = |n: usize| Held { recap: Recap { text: format!("{n} {}", "was done ".repeat(800)), ..Recap::default() }, ..Held::default() };
        let running = RunningSummary { rules: Vec::new(), history: "- it began".into() };
        let kept = Kept { running, recaps: (0..14).map(held).collect(), ..Kept::default() };
        let messages = [kept.message(mixdog_agent::compact::fresh::SUMMARY_PREFIX)];
        for (name, mode, maintainer, summary_model, sent, leaves) in [
            ("its own model", "smart", "mini", None, true, true),
            ("its own model, named", "smart", "mini", Some("m"), true, true),
            ("another model", "smart", "mini", Some("another"), true, false),
            ("the Maintainer's model", "smart", "m", None, true, false),
            ("another mode", "self", "mini", None, true, false),
            ("nothing sent", "smart", "mini", None, false, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let config = json!({
                "compaction": { "summaryMode": mode },
                "enabledAgents": ["maintainer"],
                "agents": { "maintainer": { "provider": "openai", "model": maintainer } },
            });
            let snapshot = config.as_object().unwrap().clone();
            let services = services_over(dir.path(), config, Arc::default(), Arc::default(), registry().await, snapshot).await;
            let store = services.requests.saved.clone();
            if sent {
                let request = SavedRequest {
                    provider_name: "openai".into(),
                    model: "m".into(),
                    cache_strategy: None,
                    catalog_supports_prompt_caching: true,
                    sent_at: 1,
                    settled: true,
                    compacted: false,
                    prompt_tokens: 1,
                    shared_prefix_messages: 1,
                };
                let sent = ModelRequest { model: "m".into(), messages: Vec::new(), tools: Vec::new(), options: Default::default() };
                let side = crate::run_host::side_question_store::SideMaterial { request: Arc::new(sent), provider: Arc::new(MockProvider::new(None)) };
                let capture = store.capture(&thread(), request, Arc::new(NoSavedRequest), side, false);
                store.settle(&capture, Some(Default::default()));
                store.retire_compaction_fork(&thread());
            }
            let mut header = header("openai");
            if let Some(model) = summary_model {
                header.insert("compaction".into(), json!({ "summaryModel": model }));
            }
            let settings = CompactSettings { context_window: Some(200_000), ..CompactSettings::default() };
            let input = CompactorInput { settings, rows: Arc::new(StoredRows::new()), archive: Arc::new(Archive), blobs: Arc::new(NoBlobs) };
            let compactors = SessionCompactors::new(Arc::new(ProcessCompactionWorld::new(services)), Arc::new(Fixed));
            let compactor = compactors.compactor(&thread(), &header, &[], input).await.unwrap();
            assert!(compactor.merge_due(&messages), "{name}");
            assert_eq!(compactor.leaves_merge(&messages), leaves, "{name}");
        }
    }

    #[tokio::test]
    async fn smart_compaction_keeps_the_first_failure_when_the_maintenance_chain_also_fails() {
        use mixdog_agent::boundary::CompactPolicy;
        use mixdog_agent::env::{CompactRequest, CompactTrigger};
        use mixdog_agent::response::ModelResponse;

        use crate::run_host::side_requests::{RunSide, SideRequests};

        let dir = tempfile::tempdir().unwrap();
        let cfg = json!({
            "compaction": { "summaryMode": "smart" },
            "enabledAgents": ["maintainer"],
            "providers": { "openai": { "enabled": true, "refusal": 403 }, "anthropic": { "enabled": true, "exhausted": true } },
            "agents": { "maintainer": { "provider": "anthropic", "model": "haiku", "fallbacks": [{ "provider": "openai", "model": "sol" }] } }
        });
        let registry = registry_of(cfg["providers"].clone()).await;
        let services = services_over(dir.path(), cfg.clone(), Arc::default(), Arc::default(), registry, cfg.as_object().unwrap().clone()).await;
        let side = SideRequests {
            store: services.requests.saved.clone(),
            caching: Arc::new(|_, _| true),
            docs: services.docs.clone(),
            reader: services.reader.clone(),
            facts: services.attachment_facts.clone(),
            clock: Arc::new(Fixed),
        };
        let thread = thread();
        let provider = Arc::new(MockProvider::new([rejected(502)]));
        let tap = side.tap(RunSide { thread: thread.clone(), provider_name: "openai".into(), provider, agent_owner: false });
        let mut messages = vec![AgentMessage::user("private input ".repeat(1400))];
        let request =
            ModelRequest { model: "astra".into(), messages: messages.iter().map(AgentMessage::wire).collect(), tools: vec![], options: Default::default() };
        tap.begin(&request).settle(&ModelResponse { content: "private reply".into(), ..ModelResponse::default() });
        messages.push(AgentMessage::assistant("private reply", vec![]));
        messages.push(AgentMessage::user("continue"));
        let settings = CompactSettings { auto: true, context_window: Some(16_384), auto_limit: Some(4_096), target_tokens: Some(2_048), ..Default::default() };
        let policy = CompactPolicy::resolve(&settings).unwrap();
        let mut header = header("openai");
        header.insert("contextWindow".into(), json!(settings.context_window));
        header.insert("model".into(), json!("astra"));
        let compactors = SessionCompactors::new(Arc::new(ProcessCompactionWorld::new(services)), Arc::new(Fixed));
        let input = CompactorInput { settings, rows: Arc::new(StoredRows::new()), archive: Arc::new(Archive), blobs: Arc::new(NoBlobs) };
        let compactor = compactors.compactor(&thread, &header, &[], input).await.unwrap();
        assert!(compactor.estimate_tokens(&messages) >= policy.trigger_tokens);
        let (lines, _guard) = mixdog_rt::node_log::capture_trace();
        let outcome = compactor
            .compact(CompactRequest {
                messages: &messages,
                budget_tokens: policy.target_tokens,
                trigger: CompactTrigger::Auto,
                require_reduction: true,
                reference_latest_attachments: false,
                active_turn: true,
                latest_user_prefix: "",
                tail_reminder: None,
                spent: None,
            })
            .await;
        let captured = lines.lock().unwrap();
        let log = captured.iter().map(|(_, _, text)| text.as_str()).collect::<Vec<_>>().join("\n");
        assert!(!log.contains("private input") && !log.contains("private reply") && !log.contains("private refusal"));
        let error = outcome.err().expect("all summary routes failed");
        assert!(matches!(&error, CompactError::RouteFailed(_, route) if route.model == "sol"), "{error:?}\n{log}");
        assert!(log.contains("maintenance/anthropic/haiku fallback"), "{log}");
        let failures: Vec<_> = log.lines().filter(|line| line.contains("[compact] provider-failure")).collect();
        assert_eq!(failures.len(), 3, "{log}");
        assert!(failures[0].contains("model=astra request=fork") && failures[0].contains("status=502"), "{log}");
        assert!(failures[1].contains("model=haiku request=isolated") && failures[1].contains("code=provider_accounts_exhausted delivery=NotSent"), "{log}");
        assert!(failures[2].contains("model=sol request=isolated") && failures[2].contains("status=403"), "{log}");
    }

    /// For the shared statistics a summary is one task of the Maintainer over all its models, and one that is over only
    /// where one of them wrote the summary that was taken.
    #[tokio::test]
    async fn a_summary_is_one_task_of_the_maintainer_over_when_an_answer_of_its_models_is_taken() {
        use std::collections::{HashMap, VecDeque};
        use std::sync::Mutex;

        use mixdog_agent::env::{CompactRequest, CompactTrigger};

        #[derive(Default)]
        struct Seen {
            /// The model of each request, and its task.
            requests: Mutex<Vec<(String, Option<String>)>>,
            hangs: tokio::sync::Notify,
        }
        /// Answers with its script, and then never.
        struct Scripted(MockProvider, Mutex<VecDeque<MockAttempt>>, Arc<Seen>);
        #[async_trait]
        impl ProviderAdapter for Scripted {
            fn release_send(&self, _: &str) {}
            fn id(&self) -> &ProviderId {
                self.0.id()
            }
            fn codec(&self) -> &dyn WireCodec {
                self.0.codec()
            }
            fn retry_policy(&self) -> &RetryPolicy {
                self.0.retry_policy()
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                self.0.keepalive()
            }
            async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                self.2.requests.lock().unwrap().push((request.model.clone(), request.options.usage_task_id.clone()));
                let answer = self.1.lock().unwrap().pop_front();
                let Some(answer) = answer else {
                    self.2.hangs.notify_one();
                    return std::future::pending().await;
                };
                MockProvider::new([answer]).attempt(request).await
            }
        }
        struct Scripts(HashMap<&'static str, Vec<MockAttempt>>, Arc<Seen>);
        #[async_trait]
        impl ProviderBuilder for Scripts {
            async fn build(&self, name: &str, _: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
                let script = self.0.get(name).cloned().unwrap_or_default();
                Ok(Arc::new(Scripted(MockProvider::new([]), Mutex::new(script.into()), self.1.clone())))
            }
            async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
                Ok(Vec::new())
            }
            fn available(&self, _: &str) -> bool {
                true
            }
            async fn oauth_credentials_usable(&self, _: &str) -> Result<bool, String> {
                Ok(false)
            }
        }

        mixdog_rt::uses::offer();
        mixdog_rt::uses::listen(true);
        let cfg = json!({
            "compaction": { "summaryMode": "maintainer" },
            "enabledAgents": ["maintainer"],
            "providers": { "anthropic": { "enabled": true }, "openai": { "enabled": true }, "groq": { "enabled": true } },
            "agents": { "maintainer": { "provider": "anthropic", "model": "haiku", "fallbacks": [{ "provider": "openai", "model": "sol" }] } }
        });
        let summary = || MockAttempt::Body(b"t:the summary\ndone\n".to_vec());
        let empty = || MockAttempt::Body(b"done\n".to_vec());
        let scripts = [
            (vec![("anthropic", vec![summary()])], vec!["haiku"], true),
            (vec![("anthropic", vec![empty()]), ("openai", vec![summary()])], vec!["haiku", "sol"], true),
            (vec![("anthropic", vec![empty()]), ("openai", vec![rejected(404)]), ("groq", vec![summary()])], vec!["haiku", "sol", "m"], false),
            // Cancelled while the second model writes.
            (vec![("anthropic", vec![empty()])], vec!["haiku", "sol"], false),
        ];
        // The models asked, whether each request of the Maintainer's is of one task and the session's of none, and the ends of it.
        let (mut told, mut expected) = (Vec::new(), Vec::new());
        for (script, models, over) in scripts {
            let (dir, seen) = (tempfile::tempdir().unwrap(), Arc::new(Seen::default()));
            let registry = Arc::new(ProviderRegistry::new(Arc::new(Scripts(script.into_iter().collect(), seen.clone()))));
            registry.init_providers(cfg["providers"].as_object().unwrap()).await.unwrap();
            let services = services_over(dir.path(), cfg.clone(), Arc::default(), Arc::default(), registry, cfg.as_object().unwrap().clone()).await;
            let compactors = SessionCompactors::new(Arc::new(ProcessCompactionWorld::new(services)), Arc::new(Fixed));
            let mut header = header("groq");
            header.insert("contextWindow".into(), json!(1_048_576));
            let settings = CompactSettings { auto: true, context_window: Some(1_048_576), ..CompactSettings::default() };
            let input = CompactorInput { settings, rows: Arc::new(StoredRows::new()), archive: Arc::new(Archive), blobs: Arc::new(NoBlobs) };
            let compactor = compactors.compactor(&thread(), &header, &[], input).await.unwrap();
            let messages =
                [AgentMessage::user("asked ".repeat(2_000)), AgentMessage::assistant("answered ".repeat(2_000), Vec::new()), AgentMessage::user("go on")];
            let request = CompactRequest {
                messages: &messages,
                budget_tokens: 157_286,
                trigger: CompactTrigger::Auto,
                require_reduction: false,
                reference_latest_attachments: false,
                active_turn: false,
                latest_user_prefix: "",
                tail_reminder: None,
                spent: None,
            };
            let taken = tokio::select! {
                outcome = compactor.compact(request) => outcome.unwrap().summarized(),
                () = seen.hangs.notified() => false,
            };
            assert_eq!(taken, over || models.contains(&"m"), "{models:?}");
            let requests = std::mem::take(&mut *seen.requests.lock().unwrap());
            let task = requests[0].1.clone();
            let one = task.is_some() && requests.iter().all(|(model, of)| *of == task.clone().filter(|_| model != "m"));
            let ended: Vec<_> = mixdog_rt::uses::take_ended().into_iter().map(|end| (Some(end.turn) == task, end.tools)).collect();
            told.push((requests.into_iter().map(|(model, _)| model).collect::<Vec<_>>(), one, ended));
            expected.push((models.into_iter().map(str::to_owned).collect::<Vec<_>>(), true, over.then_some((true, false)).into_iter().collect()));
        }
        assert_eq!(told, expected);
    }

    /// `SessionCompactors` builds a real compactor over the real world: the session's threshold of
    /// 1 token summarizes even a one-line chat, and a window-less route has no policy.
    #[tokio::test]
    async fn session_compactors_build_a_compactor_over_the_real_world() {
        let dir = tempfile::tempdir().unwrap();
        let world = Arc::new(world(dir.path(), json!({ "compaction": { "summaryMode": "self" } }), Arc::default()).await);
        let compactors = SessionCompactors::new(world, Arc::new(Fixed));
        let rows = Arc::new(StoredRows::new());
        let input = |window: Option<u64>| CompactorInput {
            settings: CompactSettings {
                context_window: window,
                request_reserve_tokens: 1_200,
                configured_reserve_tokens: 800,
                token_calibration: 1.25,
                ..CompactSettings::default()
            },
            rows: rows.clone(),
            archive: Arc::new(Archive),
            blobs: Arc::new(NoBlobs),
        };
        let compactor = compactors.compactor(&thread(), &header("anthropic"), &[], input(Some(200_000))).await.expect("a compactor");
        assert!(compactor.estimate_tokens(&[AgentMessage::user("hello"), AgentMessage::assistant("hi", Vec::new())]) > 0);
        assert!(compactors.compactor(&thread(), &header("anthropic"), &[], input(None)).await.is_none(), "no window, no policy");
    }

    #[tokio::test]
    async fn acp_handoff_overflow_prevents_rebuilt_turn_retries_and_clears_on_recovery_end_or_route_change() {
        use std::collections::VecDeque;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use mixdog_agent::env::{CompactRequest, CompactTrigger, Compactor};
        use mixdog_agent::project::project_for_wire;
        use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
        use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};
        use mixdog_core_api::domain::provider::{StopReason, StreamEvent};
        use mixdog_core_session::session::turn_ops::SideEnd;

        struct SingleTextStream(VecDeque<StreamEvent>);
        #[async_trait]
        impl ModelStream for SingleTextStream {
            async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
                self.0.pop_front().map(Ok)
            }
            fn delivery(&self) -> DeliveryState {
                DeliveryState::Accepted
            }
            fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
        }

        struct ScriptedSummaryProvider {
            inner: MockProvider,
            replies: Arc<Mutex<VecDeque<String>>>,
            calls: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl ProviderAdapter for ScriptedSummaryProvider {
            fn release_send(&self, _group: &str) {}
            fn id(&self) -> &ProviderId {
                self.inner.id()
            }
            fn codec(&self) -> &dyn WireCodec {
                self.inner.codec()
            }
            fn retry_policy(&self) -> &RetryPolicy {
                self.inner.retry_policy()
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                self.inner.keepalive()
            }
            async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                let asked = format!("{:?}", request.messages);
                let text = if asked.contains(mixdog_agent::compact::summary::NOTE_SYSTEM) {
                    self.calls.fetch_add(1, Ordering::SeqCst);
                    self.replies.lock().unwrap().pop_front().expect("a scripted note")
                } else if asked.contains("RUNNING HISTORY:") {
                    "HISTORY:\nm\nRULES:\nEND".to_owned()
                } else {
                    "k|fact\nr".to_owned()
                };
                Ok(Box::new(SingleTextStream(VecDeque::from([
                    StreamEvent::TextDelta(text),
                    StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
                ]))))
            }
        }

        struct ScriptedBuilder {
            replies: Arc<Mutex<VecDeque<String>>>,
            calls: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl ProviderBuilder for ScriptedBuilder {
            async fn build(&self, _: &str, _: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
                Ok(Arc::new(ScriptedSummaryProvider { inner: MockProvider::new(None), replies: self.replies.clone(), calls: self.calls.clone() }))
            }
            async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
                Ok(Vec::new())
            }
            fn available(&self, _: &str) -> bool {
                true
            }
            async fn oauth_credentials_usable(&self, _: &str) -> Result<bool, String> {
                Ok(false)
            }
        }

        let short_note = "short";
        let long_note = "- detail ".repeat(50);

        let replies = Arc::new(Mutex::new(VecDeque::from([short_note.to_owned()])));
        let calls = Arc::new(AtomicUsize::new(0));
        let cfg = json!({
            "compaction": { "summaryMode": "smart" },
            "enabledAgents": ["maintainer"],
            "providers": {
                "openai": { "enabled": true },
                ACP_ANTIGRAVITY: { "enabled": true },
                "anthropic": { "enabled": true }
            },
            "agents": { "maintainer": { "provider": "openai", "model": "gpt-5-mini" } }
        });
        let registry = Arc::new(ProviderRegistry::new(Arc::new(ScriptedBuilder { replies: replies.clone(), calls: calls.clone() })));
        registry.init_providers(cfg["providers"].as_object().unwrap()).await.unwrap();

        let dir = tempfile::tempdir().unwrap();
        let saved = Arc::new(SideQuestionStore::new());
        let services = services_over(dir.path(), cfg.clone(), Arc::default(), saved.clone(), registry, cfg.as_object().unwrap().clone()).await;
        let compactors = SessionCompactors::new(Arc::new(ProcessCompactionWorld::new(services)), Arc::new(Fixed));

        let mut acp_header = header(ACP_ANTIGRAVITY);
        acp_header.insert("contextWindow".into(), json!(1_048_576));
        let settings = CompactSettings { auto: true, context_window: Some(1_048_576), ..CompactSettings::default() };
        async fn build_compactor(compactors: &SessionCompactors, settings: &CompactSettings, thread_id: &ThreadId, hdr: &Header) -> Arc<dyn Compactor> {
            let input = CompactorInput { settings: settings.clone(), rows: Arc::new(StoredRows::new()), archive: Arc::new(Archive), blobs: Arc::new(NoBlobs) };
            compactors.compactor(thread_id, hdr, &[], input).await.unwrap()
        }
        fn req(messages: &[AgentMessage], active_turn: bool, require_reduction: bool) -> CompactRequest<'_> {
            CompactRequest {
                messages,
                budget_tokens: 157_286,
                trigger: CompactTrigger::Auto,
                require_reduction,
                reference_latest_attachments: false,
                active_turn,
                latest_user_prefix: "",
                tail_reminder: None,
                spent: None,
            }
        }

        let older_user = format!("이전 대화: {}", "기록".repeat(10_000));
        let older_assistant = format!("이전 응답: {}", "완료".repeat(2_000));
        let base_latest = "요청: ".to_owned();
        let probe_msgs =
            vec![AgentMessage::user(older_user.clone()), AgentMessage::assistant(older_assistant.clone(), Vec::new()), AgentMessage::user(base_latest.clone())];
        let probe_compactor = build_compactor(&compactors, &settings, &ThreadId::from("probe"), &acp_header).await;
        let probe_out = probe_compactor.compact(req(&probe_msgs, false, false)).await.expect("probe fits");
        assert!(probe_out.summarized(), "probe must trigger summary (header sets conversationThresholdTokens=1)");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let summary = probe_out.messages.iter().find(|m| m.source == Some(mixdog_agent::message::Source::CompactSummary)).expect("a summary");
        let body = 2 + mixdog_agent::compact::kept::Kept::of(summary).render().len();
        let base_header_bytes = fresh_prompt_text_bytes(&project_for_wire(&probe_out.messages)) - body;
        calls.store(0, Ordering::SeqCst);
        let padded_latest = |headroom: usize| format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - headroom - base_header_bytes));
        let turn1 =
            vec![AgentMessage::user(older_user.clone()), AgentMessage::assistant(older_assistant.clone(), Vec::new()), AgentMessage::user(padded_latest(400))];
        let turn2 = vec![
            AgentMessage::user(older_user.clone()),
            AgentMessage::assistant(older_assistant.clone(), Vec::new()),
            AgentMessage::user(padded_latest(400)),
            AgentMessage::assistant("ok", Vec::new()),
            AgentMessage::user(padded_latest(400)),
        ];
        let turn_improved = vec![AgentMessage::user(older_user), AgentMessage::assistant(older_assistant, Vec::new()), AgentMessage::user(padded_latest(420))];

        let thread = thread();
        let acp_route = (ACP_ANTIGRAVITY.to_owned(), "m".to_owned());

        // Turn 1: what was written overflows the ACP limit and records the exact available room (400B) in SideQuestionStore.
        replies.lock().unwrap().push_back(long_note.clone());
        let c1 = build_compactor(&compactors, &settings, &thread, &acp_header).await;
        assert!(c1.reduces(&req(&turn1, true, true)).await);
        assert!(c1.compact(req(&turn1, true, true)).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(saved.acp_handoff_room_floor(&thread, &acp_route), Some(401));

        // Turn 2: brand-new compactor on an equally tight next turn skips proactive auto-compact and rejects before summary.
        let c2 = build_compactor(&compactors, &settings, &thread, &acp_header).await;
        assert!(!c2.reduces(&req(&turn2, true, true)).await);
        assert!(c2.compact(req(&turn2, true, false)).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1, "must not pay for a second summary while room has not improved");

        // Manual /compact (active_turn=false) stays allowed and clears the marker on actual success.
        replies.lock().unwrap().push_back(short_note.to_owned());
        let c3 = build_compactor(&compactors, &settings, &thread, &acp_header).await;
        assert!(c3.reduces(&req(&turn2, false, true)).await);
        let manual_out = c3.compact(req(&turn2, false, true)).await.expect("manual override succeeds");
        assert!(!manual_out.skipped);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(saved.acp_handoff_room_floor(&thread, &acp_route), None);

        // Re-arm marker, then verify improved room (420B > 400B, still less than the long note takes) recovers automatically.
        replies.lock().unwrap().extend([long_note.clone(), short_note.to_owned()]);
        assert!(build_compactor(&compactors, &settings, &thread, &acp_header).await.compact(req(&turn1, true, true)).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        let c4 = build_compactor(&compactors, &settings, &thread, &acp_header).await;
        assert!(c4.reduces(&req(&turn_improved, true, true)).await);
        let improved_out = c4.compact(req(&turn_improved, true, true)).await.expect("improved room recovers");
        assert!(!improved_out.skipped);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        assert_eq!(saved.acp_handoff_room_floor(&thread, &acp_route), None);

        // Re-arm marker, then verify session clear/end drops the marker.
        replies.lock().unwrap().extend([long_note.clone(), short_note.to_owned()]);
        assert!(build_compactor(&compactors, &settings, &thread, &acp_header).await.compact(req(&turn1, true, true)).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 5);
        saved.end(&thread, SideEnd::Transcript);
        let c5 = build_compactor(&compactors, &settings, &thread, &acp_header).await;
        assert!(c5.reduces(&req(&turn1, true, true)).await);
        assert!(!c5.compact(req(&turn1, true, true)).await.expect("cleared marker allows retry").skipped);
        assert_eq!(calls.load(Ordering::SeqCst), 6);

        // Re-arm marker, then verify mid-turn route fallback (ACP model change and provider fallback) clears it.
        replies.lock().unwrap().extend([long_note.clone(), short_note.to_owned()]);
        let c6 = build_compactor(&compactors, &settings, &thread, &acp_header).await;
        assert!(c6.compact(req(&turn1, true, true)).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 7);
        let mut model_b_header = acp_header.clone();
        model_b_header.insert("model".into(), json!("m2"));
        let resized_model = c6.resized(&SeatedRoute { header: model_b_header, settings: settings.clone() }).unwrap();
        assert_eq!(saved.acp_handoff_room_floor(&thread, &acp_route), None);
        assert!(resized_model.reduces(&req(&turn1, true, true)).await);
        assert!(!resized_model.compact(req(&turn1, true, true)).await.expect("ACP model switch clears old route marker").skipped);
        assert_eq!(calls.load(Ordering::SeqCst), 8);

        replies.lock().unwrap().extend([long_note.clone(), long_note]);
        let c7 = build_compactor(&compactors, &settings, &thread, &acp_header).await;
        assert!(c7.compact(req(&turn1, true, true)).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 9);
        let mut anthropic_header = header("anthropic");
        anthropic_header.insert("contextWindow".into(), json!(1_000_000));
        let resized_anthropic = c7.resized(&SeatedRoute { header: anthropic_header, settings }).unwrap();
        assert_eq!(saved.acp_handoff_room_floor(&thread, &acp_route), None);
        assert!(!resized_anthropic.compact(req(&turn1, true, true)).await.expect("provider fallback drops ACP byte limit").skipped);
        assert_eq!(calls.load(Ordering::SeqCst), 10);
    }

    impl Blobs for NoBlobs {
        fn text_within(&self, _: &str, _: u64) -> Result<Option<String>, mixdog_protocol::message_class::user_text::ReadError> {
            Ok(None)
        }
    }
}

pub struct ProcessCompactionWorld {
    services: CompactionServices,
    cache_lapse: Option<CacheLapse>,
}

impl ProcessCompactionWorld {
    pub fn new(services: CompactionServices) -> Self {
        Self { services, cache_lapse: None }
    }

    /// Tells the turns whose first request writes the conversation anew.
    pub fn with_cache_lapse(self, cache_lapse: CacheLapse) -> Self {
        Self { cache_lapse: Some(cache_lapse), ..self }
    }
}

struct FoldHandoff {
    planned: PlannedHandoff,
    thread: ThreadId,
    clock: Arc<dyn Clock>,
    store: Arc<SideQuestionStore>,
    summaries: Arc<SummaryServices>,
    /// The provider and model the session is seated on: the only route whose saved request this fold may fork.
    seated: (String, String),
}

/// `planned` for the session of `host`. Its note is forked alone where another model is configured for the session's own summaries,
/// which could fork no request of it, and where the Maintainer is the same model, which mistakes what leaves less often where it is
/// given that alone.
fn plan_on(host: &dyn SummaryHost, mut planned: PlannedHandoff) -> PlannedHandoff {
    let session = host.session();
    let maintains = host.maintainer_routes().first().is_some_and(|route| route.model == session.model);
    planned.config.note_alone = maintains || SummaryRoutes::session_model(&session) != session.model;
    planned
}

/// The provider and model a session header seats it on.
fn seated_identity(header: &Header) -> (String, String) {
    let model = header.get("model").and_then(Value::as_str).map_or("", mixdog_js::js_trim);
    (route_provider(header).to_owned(), model.to_owned())
}

/// The saved request a fold may fork, given the one the store offers (its own selection and forgetting rules are
/// unchanged): only a request sent on the route the session is seated on. The entry a model fallback left behind was sent on
/// the departing route, so it forks nothing here until a request of the destination replaces it and settles.
fn fork_on_seated(seated: &(String, String), offered: Option<(SavedRequest, Arc<dyn ForkSender>)>) -> (Option<SavedRequest>, Arc<dyn ForkSender>) {
    match offered {
        Some((saved, sender)) if saved.provider_name == seated.0 && saved.model == seated.1 => (Some(saved), sender),
        _ => (None, Arc::new(NoSavedRequest) as _),
    }
}

#[async_trait]
impl HandoffSource for FoldHandoff {
    fn acp_handoff_room_floor(&self) -> Option<usize> {
        self.store.acp_handoff_room_floor(&self.thread, &self.seated)
    }

    fn record_acp_handoff_overflow(&self, available_room_bytes: usize) {
        self.store.record_acp_handoff_overflow(&self.thread, &self.seated, available_room_bytes);
    }

    fn clear_acp_handoff_overflow(&self) {
        self.store.clear_acp_handoff_overflow(&self.thread);
    }

    fn triggered(&self, dropped_tokens: u64) -> bool {
        self.planned.triggered(dropped_tokens)
    }

    /// A model fallback moved the run: the summary routes resolve from the seated route, and the budgets are its own.
    fn resized(&self, seated: &SeatedRoute) -> Option<Arc<dyn HandoffSource>> {
        let planned = self.planned.sized(seated)?;
        let next_seated = seated_identity(&seated.header);
        if next_seated != self.seated {
            self.store.clear_acp_handoff_overflow(&self.thread);
        }
        let host = self.summaries.host(&self.thread, &seated.header);
        let planned = plan_on(&*host, planned);
        let resolver = Arc::new(SummaryRoutes::new(host));
        Some(Arc::new(FoldHandoff {
            planned: PlannedHandoff { resolver, ..planned },
            thread: self.thread.clone(),
            clock: self.clock.clone(),
            store: self.store.clone(),
            summaries: self.summaries.clone(),
            seated: next_seated,
        }))
    }

    async fn write(&self, work: Work<'_>) -> Result<Handoff, CompactError> {
        self.forking(false).write(work).await
    }

    fn summary_prep(&self) -> Option<Arc<mixdog_agent::compact::prep::SummaryPrep>> {
        Some(self.store.summary_prep(&self.thread))
    }

    fn can_prepare(&self) -> Result<(), &'static str> {
        self.forking(true).can_prepare()
    }

    fn combines(&self) -> bool {
        self.forking(true).combines()
    }

    fn will_combine(&self) -> bool {
        use mixdog_ai::service::routes::{CacheLifetime, request_cache_lifetime};
        let caches = |saved: &SavedRequest| {
            (&saved.provider_name, &saved.model) == (&self.seated.0, &self.seated.1)
                && request_cache_lifetime(&saved.provider_name, saved.cache_strategy.as_ref(), saved.catalog_supports_prompt_caching) != CacheLifetime::Ms(0)
        };
        let config = &self.planned.config;
        !config.note_alone && config.mode == SummaryMode::Smart && self.store.saved_request(&self.thread).as_ref().is_some_and(caches)
    }

    fn pinned(&self) -> Option<Arc<dyn HandoffSource>> {
        Some(Arc::new(self.forking(true)))
    }
}

impl FoldHandoff {
    /// The plan over this fold's entry of the store: the loop can settle more tool rounds after assembly, so warmth,
    /// sizing and the send all use the entry taken here, not whatever is latest when each looks. A background summary
    /// (`background`) keeps forking that entry after the loop sent a newer request.
    fn forking(&self, background: bool) -> PlannedHandoff {
        let offered = if background { self.store.prep_fork(&self.thread) } else { self.store.compaction_fork(&self.thread) };
        let (saved, sender) = fork_on_seated(&self.seated, offered);
        PlannedHandoff {
            fork: Arc::new(SessionFork::new(saved, self.clock.clone(), sender)),
            resolver: self.planned.resolver.clone(),
            config: self.planned.config.clone(),
        }
    }
}

#[async_trait]
impl CompactionWorld for ProcessCompactionWorld {
    async fn facts(&self, thread: &ThreadId, header: &Header, _prior: &[Value], settings: &CompactSettings) -> CompactionFacts {
        let s = &self.services;
        let provider = route_provider(header);
        let model = header.get("model").and_then(Value::as_str).unwrap_or_default();
        let route = Arc::new(MediaRoute::new(provider, model, Arc::new(s.routes.clone())));
        // One store view serves the priced media, the tool-result media and the references.
        let media = Arc::new(
            MediaLowering::new(
                thread.clone(),
                s.docs.clone(),
                s.reader.clone(),
                s.attachment_facts.clone(),
                s.routes.no_documents(provider),
                ProviderId::from(provider),
            )
            .with_model(model)
            .with_route(route.clone()),
        );
        let native_pdf = s.routes.native_pdf(provider);
        let attachments = Arc::new(
            ReferencedMedia::new(s.files.clone(), s.attachment_facts.clone(), media.clone())
                .with_route(route, native_pdf)
                .with_settings(settings)
                .with_lapsed_cache(self.cache_lapse.as_ref().is_some_and(|lapsed| lapsed(header)))
                .with_reader(s.reader.clone()),
        );
        CompactionFacts {
            media: media.clone(),
            tool_media: media,
            native_pdf,
            attachments: attachments.clone(),
            sent_media: Some(attachments),
            redactor: Arc::new(SensitiveRedactor::new(s.sensitive.clone(), thread.as_str())),
            summary: s.summaries.host(thread, header),
            saved_request: None,
            fork_sender: Arc::new(NoSavedRequest),
        }
    }

    fn handoff(&self, thread: &ThreadId, header: &Header, clock: &Arc<dyn Clock>, planned: PlannedHandoff) -> Arc<dyn HandoffSource> {
        Arc::new(FoldHandoff {
            planned: plan_on(&*self.services.summaries.host(thread, header), planned),
            thread: thread.clone(),
            clock: clock.clone(),
            store: self.services.requests.saved.clone(),
            summaries: self.services.summaries.clone(),
            seated: seated_identity(header),
        })
    }

    /// `config.compaction` of the agent config `loadConfig()` returns.
    fn compaction_config(&self) -> Option<Value> {
        self.services.config.agent().get("compaction").cloned()
    }

    fn retire_fork(&self, thread: &ThreadId) {
        self.services.requests.saved.retire_compaction_fork(thread);
    }
}
