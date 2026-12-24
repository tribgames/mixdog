use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::compact::estimate::MediaMeter;
use mixdog_agent::compact::estimate::MessageMeter;
use mixdog_agent::compact::execution_tail::MessageRows;
use mixdog_agent::compact::pressure::CountSource;
use mixdog_agent::compact::pressure::FixedContent;
use mixdog_agent::compact::pressure::FixedPart;
use mixdog_agent::compact::pressure::ImageIdentities;
use mixdog_agent::compact::pressure::Inspections;
use mixdog_agent::compact::pressure::Route;
use mixdog_agent::compact::pressure::StatusInput;
use mixdog_agent::compact::pressure::TOOL_OVERHEAD_CATEGORY;
use mixdog_agent::compact::pressure::TextCounter;
use mixdog_agent::compact::pressure::TranscriptSigner;
use mixdog_agent::compact::pressure::context_status;
use mixdog_agent::compact::pressure::fixed_parts;
use mixdog_agent::compact::pressure::with_composition;
use mixdog_agent::compact::tool_schema::RequestTools;
use mixdog_agent::compact::tool_schema::ToolAnnotations;
use mixdog_agent::compact::tool_schema::tool_schema_breakdown;
use mixdog_agent::message::AgentMessage;
use mixdog_ai::input_count::CountRoute;
use mixdog_ai::input_count::CountWatch;
use mixdog_ai::input_count::Part;
use mixdog_ai::input_count::PartCounter;
use mixdog_ai::tokenizer::TextCounts;
use mixdog_app_protocol::v2::params::ThreadContextStatusParams;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::call::Reply;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::error::CoreError;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_core_base::support::decode;
use mixdog_core_base::support::wrong_method;
use mixdog_protocol::ProviderId;
use serde_json::Map;
use serde_json::Value;

pub const CONTEXT_STATUS: &str = "thread/contextStatus";
const DOMAIN: &str = "thread context";

/// The session side: the status record of one thread (`None` = the current session), built from
/// that session's live inputs by `context_status`. A thread that is not loaded answers the empty
/// status of no session.
#[async_trait]
pub trait ContextStatusHost: Send + Sync {
    async fn context_status(&self, thread: Option<ThreadId>, options: Option<Value>) -> Result<Value, CoreError>;

    /// The status of `thread` as it will be once its header is `header`: a route move reads its new figures before the thread
    /// shows the new route.
    async fn context_status_for(&self, thread: ThreadId, _header: Map<String, Value>) -> Result<Value, CoreError> {
        self.context_status(Some(thread), None).await
    }

    async fn header_status(&self, thread: ThreadId) -> Result<Value, CoreError> {
        self.context_status(Some(thread), None).await
    }
}

pub struct ThreadContextService {
    host: Arc<dyn ContextStatusHost>,
}

impl ThreadContextService {
    pub fn new(host: Arc<dyn ContextStatusHost>) -> Self {
        Self { host }
    }
}

#[async_trait]
impl DomainService for ThreadContextService {
    fn methods(&self) -> &'static [&'static str] {
        &[CONTEXT_STATUS]
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        match req.method.as_str() {
            CONTEXT_STATUS => {
                let params: ThreadContextStatusParams = decode(&req)?;
                Ok(Reply::Value(self.host.context_status(params.thread_id, params.options).await?))
            }
            other => Err(wrong_method(DOMAIN, other)),
        }
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

/// What one status computation reads of a loaded session (the `StatusInput` fields the session
/// owns): its header, the route it runs on, the working transcript (the in-flight turn's while one
/// runs, else the committed one) and the tools the next request carries.
pub struct ContextSnapshot {
    pub header: Map<String, Value>,
    pub provider: String,
    pub model: String,
    /// `route.contextWindow`, `Null` when the route states none.
    pub context_window: Value,
    /// The whole window of the session's model, whose headroom the trigger keeps free; `None` when unknown.
    pub model_window: Option<u64>,
    /// `getCurrentCwd()` and `getMode()`.
    pub cwd: Value,
    pub mode: Value,
    pub messages: Vec<AgentMessage>,
    /// `hasRouteHistoryMessage(messages)`.
    pub active: bool,
    /// The request's provider-native wire tools and its defined tools, and the session's own tool list.
    pub request_native: Vec<Value>,
    pub request_defined: Vec<ToolDefinition>,
    pub session_defined: Vec<ToolDefinition>,
    /// `isAgentModeSession(session)`.
    pub agent_mode: bool,
    /// The annotations of the defined tools, by name (`tool.annotations`), for the breakdown buckets.
    pub annotations: HashMap<String, ToolAnnotations>,
    /// The session's meters: the run host's media lowering (the one compaction uses, so the gauge
    /// and the trigger never disagree) and the stored message rows.
    pub media: Arc<dyn MediaMeter>,
    pub images: Arc<dyn ImageIdentities>,
    pub rows: Arc<dyn MessageRows>,
    /// The provider whose replay payloads the transcript is metered for.
    pub replay_owner: ProviderId,
}

/// The run host's side of the gauge: the live facts of a session.
#[async_trait]
pub trait ContextWorld: Send + Sync {
    /// The snapshot of `thread` (`None` = the current session); `None` when no such session is loaded.
    async fn snapshot(&self, thread: Option<&ThreadId>) -> Result<Option<ContextSnapshot>, CoreError>;

    /// The snapshot of `thread` read with `header` in place of the one it holds now.
    async fn snapshot_for(&self, thread: &ThreadId, _header: Map<String, Value>) -> Result<Option<ContextSnapshot>, CoreError> {
        self.snapshot(Some(thread)).await
    }

    /// The snapshot [`ContextStatusHost::header_status`] reads: the measurement and display figures of the full snapshot's
    /// status, without the conversation's counts.
    async fn header_snapshot(&self, thread: &ThreadId) -> Result<Option<ContextSnapshot>, CoreError> {
        self.snapshot(Some(thread)).await
    }

    /// The media meter and the image identities of `thread` on `provider` (the ones its snapshot carries).
    fn lowering(&self, thread: &ThreadId, provider: &str) -> (Arc<dyn MediaMeter>, Arc<dyn ImageIdentities>);
}

/// [`ContextStatusHost`] over the live world: `context_status` (the compaction meter and pressure
/// code) fed by the session's own snapshot. No loaded session answers `null`.
pub struct LiveContextStatus {
    world: Arc<dyn ContextWorld>,
    /// The readings the Context inspector listed, for its entry previews.
    inspections: Inspections,
    /// `None` for a status that states no composition.
    counts: Option<Counts>,
}

/// The real counts a status states, both made behind it.
struct Counts {
    /// The providers' counts of the request's fixed parts.
    parts: Arc<PartCounter>,
    /// The counts of text with the vocabulary its model publishes.
    texts: Arc<TextCounts>,
    /// The sessions either still counts for.
    watch: Arc<CountWatch>,
}

impl LiveContextStatus {
    pub fn new(world: Arc<dyn ContextWorld>) -> Self {
        Self { world, inspections: Inspections::new(), counts: None }
    }

    /// States what the request is made of, its fixed parts counted through `parts` where the route has a count, its text
    /// through `texts` where the model's vocabulary is published. `watch`: the one both were made with.
    pub fn with_counts(mut self, parts: Arc<PartCounter>, texts: Arc<TextCounts>, watch: Arc<CountWatch>) -> Self {
        self.counts = Some(Counts { parts, texts, watch });
        self
    }
}

/// Puts the provider's count on every part that has none yet. `texts_counted`: the model's vocabulary counts the text here,
/// now or for a later read, so the provider is not asked for it.
fn count_parts(parts: &mut [FixedPart], counts: &Arc<PartCounter>, route: &CountRoute, texts_counted: bool) {
    let open: Vec<(&mut FixedPart, Part)> = parts
        .iter_mut()
        .filter(|part| part.counted.is_none())
        .filter_map(|part| {
            let asked = match &part.content {
                FixedContent::Text(_) if texts_counted => return None,
                FixedContent::Text(text) => Part::Text(text.clone()),
                FixedContent::Tools(tools) => Part::Tools { tools: tools.clone(), with_overhead: part.category == TOOL_OVERHEAD_CATEGORY },
                FixedContent::Native => return None,
            };
            Some((part, asked))
        })
        .collect();
    let (open, asked): (Vec<&mut FixedPart>, Vec<Part>) = open.into_iter().unzip();
    for (part, tokens) in open.into_iter().zip(counts.counts(route, asked)) {
        part.counted = tokens.map(|tokens| (tokens as f64, CountSource::Provider));
    }
}

/// The route `thread`'s next request is sent on, as the account pool places it: its pin, and the account its history says it
/// runs on.
fn count_route(thread: &ThreadId, snapshot: &ContextSnapshot) -> CountRoute {
    let routed = snapshot.messages.iter().rev().find_map(|m| m.message.account_routing.as_ref().filter(|routing| routing.provider == snapshot.provider));
    CountRoute {
        provider: snapshot.provider.clone(),
        model: snapshot.model.clone(),
        account_pin: snapshot.header.get("account").and_then(Value::as_str).filter(|account| !account.is_empty()).map(str::to_owned),
        session_id: thread.as_str().to_owned(),
        bound: routed.cloned(),
    }
}

#[async_trait]
impl ContextStatusHost for LiveContextStatus {
    /// With `whenCounted` the answer waits for the counts still to come: the one word a client with an open inspector gets of them.
    async fn context_status(&self, thread: Option<ThreadId>, options: Option<Value>) -> Result<Value, CoreError> {
        if let Some(counts) = &self.counts
            && options.as_ref().and_then(|options| options.get("whenCounted")) == Some(&Value::Bool(true))
        {
            counts.watch.settled(watched(thread.as_ref())).await;
        }
        Ok(self.world.snapshot(thread.as_ref()).await?.map_or(Value::Null, |snapshot| self.status_of(thread.as_ref(), &snapshot, options.as_ref())))
    }

    async fn context_status_for(&self, thread: ThreadId, header: Map<String, Value>) -> Result<Value, CoreError> {
        Ok(self.world.snapshot_for(&thread, header).await?.map_or(Value::Null, |snapshot| self.status_of(Some(&thread), &snapshot, None)))
    }

    async fn header_status(&self, thread: ThreadId) -> Result<Value, CoreError> {
        Ok(self.world.header_snapshot(&thread).await?.map_or(Value::Null, |snapshot| self.status_of(Some(&thread), &snapshot, None)))
    }
}

/// The name the counts of `thread` are watched under.
fn watched(thread: Option<&ThreadId>) -> &str {
    thread.map_or("", ThreadId::as_str)
}

impl LiveContextStatus {
    /// `context_status` over one snapshot of `thread`, with the inspections the caller's options ask for attached.
    fn status_of(&self, thread: Option<&ThreadId>, snapshot: &ContextSnapshot, options: Option<&Value>) -> Value {
        let meter = MessageMeter { media: &*snapshot.media, replay_owner: &snapshot.replay_owner };
        let signer = TranscriptSigner { meter: &meter, images: &*snapshot.images, rows: &*snapshot.rows };
        let request_tools = RequestTools { native: &snapshot.request_native, defined: &snapshot.request_defined };
        let session_tools = RequestTools { native: &[], defined: &snapshot.session_defined };
        let breakdown = tool_schema_breakdown(&request_tools, &|name| snapshot.annotations.get(name).cloned().unwrap_or_default());
        let input = StatusInput {
            session: &snapshot.header,
            route: Route {
                provider: &snapshot.provider,
                model: &snapshot.model,
                context_window: snapshot.context_window.clone(),
                model_window: snapshot.model_window.map(|window| window as f64),
            },
            cwd: snapshot.cwd.clone(),
            mode: snapshot.mode.clone(),
            messages: &snapshot.messages,
            active: snapshot.active,
            request_tools,
            session_tools,
            tool_breakdown: &breakdown,
            agent_mode: snapshot.agent_mode,
            meter: &meter,
            signer: &signer,
            env: &mixdog_ai::registry::keys::ProcessEnv,
        };
        let annotations_of = |name: &str| snapshot.annotations.get(name).cloned().unwrap_or_default();
        let status = context_status(&input);
        let Some(counts) = &self.counts else {
            return self.inspections.attach(status, &input, &annotations_of, options, None, &[]);
        };
        // Before the counts are read: those that end during the reading may be missing from it.
        let counting = counts.watch.counting(watched(thread));
        let texts = mixdog_ai::tokenizer::vocabulary(&snapshot.provider, &snapshot.model).map(|vocabulary| counts.texts.read(vocabulary));
        let count = texts.as_ref().map(|texts| move |text: &str| texts.count(text));
        let counter = count.as_ref().map(|count| TextCounter { count });
        let mut parts = fixed_parts(&input, &annotations_of, counter.as_ref());
        // A measured request already took these parts to the provider; before one, nothing of the session is sent to it.
        if let Some(thread) = thread
            && status.pointer("/measurement/source").and_then(Value::as_str) == Some("last_api_request")
        {
            count_parts(&mut parts, &counts.parts, &count_route(thread, snapshot), texts.is_some());
        }
        let mut status = self.inspections.attach(with_composition(status, &parts), &input, &annotations_of, options, counter.as_ref(), &parts);
        let missed = texts.is_some_and(|texts| texts.count_missing(watched(thread)));
        if (counting || missed || counts.watch.counting(watched(thread)))
            && let Some(inspection) = status.get_mut("inspection").and_then(Value::as_object_mut)
        {
            inspection.insert("counting".into(), Value::Bool(true));
        }
        status
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_base::support::testing::request;
    use mixdog_core_base::support::testing::value;
    use serde_json::json;

    use super::*;

    /// A host answering each golden case's status for the thread named after the case.
    struct Recorded(Vec<(String, Value)>);

    #[async_trait]
    impl ContextStatusHost for Recorded {
        async fn context_status(&self, thread: Option<ThreadId>, options: Option<Value>) -> Result<Value, CoreError> {
            assert_eq!(options, Some(json!({ "probe": true })), "options reach the host untouched");
            let wanted = thread.map(|t| t.as_str().to_owned()).unwrap_or_default();
            Ok(self.0.iter().find(|(name, _)| *name == wanted).map(|(_, status)| status.clone()).unwrap_or(Value::Null))
        }
    }

    #[tokio::test]
    async fn other_methods_refused() {
        let service = ThreadContextService::new(Arc::new(Recorded(Vec::new())));
        let error = value(&service, request("thread/list", json!({}), None)).await.expect_err("refused");
        assert!(matches!(error, CoreError::InvalidParams { .. }), "{error:?}");
    }

    struct TextOnly;
    impl MediaMeter for TextOnly {
        fn part(&self, part: &mixdog_core_api::domain::provider::ContentPart) -> mixdog_agent::compact::estimate::PartMeter {
            panic!("media part in a text-only golden: {part:?}")
        }
    }
    impl ImageIdentities for TextOnly {
        fn images(&self, _: &AgentMessage) -> Vec<mixdog_agent::compact::pressure::ImageDescriptor> {
            Vec::new()
        }
    }
    impl MessageRows for TextOnly {
        fn row(&self, message: &AgentMessage) -> Value {
            json!(format!("{:?}", message.message))
        }
    }

    /// A loaded session whose header is the one a model call's usage leaves (`usage_books::usage_change`, the producer of the persisted
    /// reading), with a conversation in it.
    struct StoredWorld(Map<String, Value>);

    #[async_trait]
    impl ContextWorld for StoredWorld {
        async fn snapshot(&self, _: Option<&ThreadId>) -> Result<Option<ContextSnapshot>, CoreError> {
            use mixdog_core_api::domain::provider::Content;
            use mixdog_core_api::domain::provider::Message;
            use mixdog_core_api::domain::provider::Role;
            let mut answer = Message::new(Role::Assistant, Content::Text("done".into()));
            answer.account_routing = Some(routing());
            Ok(Some(ContextSnapshot {
                header: self.0.clone(),
                provider: "openai".into(),
                model: self.0["model"].as_str().expect("a model").into(),
                context_window: json!(200_000),
                model_window: None,
                cwd: Value::Null,
                mode: Value::Null,
                messages: vec![AgentMessage::new(Message::new(Role::System, Content::Text("# Session\nCwd: /w".into()))), AgentMessage::new(answer)],
                active: true,
                request_native: Vec::new(),
                request_defined: Vec::new(),
                session_defined: Vec::new(),
                agent_mode: false,
                annotations: HashMap::new(),
                media: Arc::new(TextOnly),
                images: Arc::new(TextOnly),
                rows: Arc::new(TextOnly),
                replay_owner: ProviderId::from("openai"),
            }))
        }

        fn lowering(&self, _: &ThreadId, _: &str) -> (Arc<dyn MediaMeter>, Arc<dyn ImageIdentities>) {
            let media: Arc<dyn MediaMeter> = Arc::new(TextOnly);
            let images: Arc<dyn ImageIdentities> = Arc::new(TextOnly);
            (media, images)
        }
    }

    /// The account that served the stored conversation's answer.
    fn routing() -> mixdog_core_api::domain::provider::AccountRouting {
        mixdog_core_api::domain::provider::AccountRouting { provider: "openai".into(), account_id: "acct-b".into(), session_account_id: None }
    }

    /// A provider whose every count answers 70 for a request with a system text and 50 for one without, and refuses nothing.
    struct Counting {
        inner: mixdog_core_api::domain::mock::MockProvider,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl mixdog_core_api::domain::input_count::InputCount for Counting {
        async fn count_on(
            &self,
            send: &mixdog_core_api::domain::provider::ModelRequest,
        ) -> Result<mixdog_core_api::domain::input_count::CountOn, mixdog_core_api::domain::provider::ProviderError> {
            assert_eq!(send.options.session_id.as_deref(), Some("s"));
            assert_eq!(send.messages.iter().rev().find_map(|message| message.account_routing.clone()), Some(routing()), "the account that served last");
            Ok(mixdog_core_api::domain::input_count::CountOn::This)
        }
        async fn count_input(
            &self,
            request: &mixdog_core_api::domain::provider::ModelRequest,
        ) -> Result<u64, mixdog_core_api::domain::provider::ProviderError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(request.options.account_pin.as_deref(), Some("acct-b"), "the session's own account is asked");
            Ok(if request.messages.len() > 1 { 70 } else { 50 })
        }
    }

    #[async_trait]
    impl mixdog_core_api::domain::provider::ProviderAdapter for Counting {
        fn id(&self) -> &ProviderId {
            self.inner.id()
        }
        fn codec(&self) -> &dyn mixdog_core_api::domain::provider::WireCodec {
            self.inner.codec()
        }
        fn retry_policy(&self) -> &mixdog_core_api::domain::retry::RetryPolicy {
            self.inner.retry_policy()
        }
        fn keepalive(&self) -> &mixdog_core_api::domain::keepalive::KeepaliveSchedule {
            self.inner.keepalive()
        }
        fn release_send(&self, _: &str) {}
        async fn attempt(
            &self,
            _: Arc<mixdog_core_api::domain::provider::ModelRequest>,
        ) -> Result<Box<dyn mixdog_core_api::domain::provider::ModelStream>, mixdog_core_api::domain::provider::ProviderError> {
            unreachable!("a count is no model request")
        }
        fn input_count(&self) -> Option<&dyn mixdog_core_api::domain::input_count::InputCount> {
            Some(self)
        }
    }

    fn counting() -> Arc<Counting> {
        Arc::new(Counting { inner: mixdog_core_api::domain::mock::MockProvider::new([]), calls: Default::default() })
    }

    fn status_over(provider: &Arc<Counting>, header: &Value) -> LiveContextStatus {
        let provider = provider.clone();
        let header = header.as_object().expect("a header").clone();
        let watch = CountWatch::new();
        LiveContextStatus::new(Arc::new(StoredWorld(header))).with_counts(
            PartCounter::new(move |_| Some(provider.clone() as Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>), |_| true, watch.clone()),
            TextCounts::new(mixdog_rt::testing::tokens().cpu_bulk, watch.clone()),
            watch,
        )
    }

    async fn system_row(live: &LiveContextStatus) -> Value {
        let status = live.context_status(Some(ThreadId::from("s")), None).await.expect("status");
        status["composition"].as_array().expect("a composition").iter().find(|row| row["key"] == "system").expect("a row").clone()
    }

    async fn counted_system_row(live: &LiveContextStatus) -> Value {
        loop {
            let shown = system_row(live).await;
            if shown.get("tokenSource").is_some() {
                return shown;
            }
            tokio::task::yield_now().await;
        }
    }

    /// The status answers with estimates while the provider counts, then with its count; a session the provider has not
    /// measured sends it nothing.
    #[tokio::test]
    async fn the_status_states_the_providers_count_of_a_measured_sessions_prompt() {
        let provider = counting();
        let mut header = json!({ "id": "s", "provider": "openai", "model": "m", "contextWindow": 200_000, "account": "acct-b" });
        assert_eq!(system_row(&status_over(&provider, &header)).await.get("tokenSource"), None);
        tokio::task::yield_now().await;
        assert_eq!(provider.calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        header["lastContextTokens"] = json!(1200);
        header["lastContextTokensUpdatedAt"] = json!(5_000);
        let live = status_over(&provider, &header);
        assert_eq!(system_row(&live).await.get("tokenSource"), None, "the first reader does not wait");
        let shown = counted_system_row(&live).await;
        assert_eq!((shown["tokens"].as_f64(), shown["tokenSource"].as_str()), (Some(20.0), Some("provider")));
        assert_eq!(provider.calls.load(std::sync::atomic::Ordering::SeqCst), 2, "the empty request and the prompt, once each");
    }

    /// A model whose vocabulary is published has its text counted here, behind the read that first misses it, and the
    /// provider is not asked for it.
    #[tokio::test]
    async fn the_text_of_a_published_vocabulary_is_counted_behind_the_status_and_not_by_the_provider() {
        let provider = counting();
        let header = json!({
            "id": "s", "provider": "openai", "model": "gpt-5", "contextWindow": 200_000, "account": "acct-b",
            "lastContextTokens": 1200, "lastContextTokensUpdatedAt": 5_000,
        });
        let live = status_over(&provider, &header);
        assert_eq!(system_row(&live).await.get("tokenSource"), None, "the read counts nothing itself");
        let shown = counted_system_row(&live).await;
        let tokens = mixdog_ai::tokenizer::count("o200k_base", "# Session\nCwd: /w") as f64;
        assert_eq!((shown["tokens"].as_f64(), shown["tokenSource"].as_str()), (Some(tokens), Some("tokenizer")));
        assert_eq!(provider.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// An inspector's reading says that counts of its session are still to come, whoever makes them; the one answer asked for
    /// after it holds them all, for the same reading.
    #[tokio::test]
    async fn a_reading_with_counts_to_come_says_so_and_the_answer_once_they_are_made_holds_them() {
        for (model, source) in [("m", "provider"), ("gpt-5", "tokenizer")] {
            let header = json!({
                "id": "s", "provider": "openai", "model": model, "contextWindow": 200_000, "account": "acct-b",
                "lastContextTokens": 1200, "lastContextTokensUpdatedAt": 5_000,
            });
            let live = status_over(&counting(), &header);
            let read = |options: Value| live.context_status(Some(ThreadId::from("s")), Some(options));
            let opened = read(json!({ "inspect": true })).await.expect("status");
            assert_eq!(opened["inspection"]["counting"], true, "{model}");
            let counted = read(json!({ "inspect": true, "whenCounted": true })).await.expect("status");
            assert_eq!(counted["inspection"].get("counting"), None, "{model}");
            assert_eq!(counted["inspection"]["revision"], opened["inspection"]["revision"], "{model}");
            let system = counted["composition"].as_array().expect("a composition").iter().find(|row| row["key"] == "system").expect("a row");
            assert_eq!(system["tokenSource"], source, "{model}");
            assert_eq!(read(json!({ "inspect": true })).await.expect("status")["inspection"].get("counting"), None, "{model}");
        }
    }

    /// The reading a model response recorded is in the stored header, and the real gauge turns that header into the measurement a
    /// restored thread shows: the last measured prompt, not pending.
    #[tokio::test]
    async fn the_gauge_reads_the_stored_reading_of_a_session_whose_response_recorded_usage() {
        let mut header = Map::new();
        for (key, value) in [("id", json!("s")), ("provider", json!("openai")), ("model", json!("m")), ("contextWindow", json!(200_000))] {
            header.insert(key.into(), value);
        }
        let usage = mixdog_core_api::domain::provider::Usage { input_tokens: 1200, output_tokens: 24, ..Default::default() };
        let delta = super::super::live_rows::usage_delta(
            "s",
            &super::super::run::UsageReport {
                iteration: 1,
                usage,
                model: "m".into(),
                requested_model: "m".into(),
                delta_tool_calls: 0,
                request_ms: 10,
                delta_prompt: 1200,
                send_tools: Default::default(),
                reasoning_tokens: None,
                reasoning_tokens_complete: false,
                outgoing: Vec::new().into(),
                sent_at_ms: 4_000,
                input_excludes_cache: false,
                tail_book: None,
            },
            5_000,
        );
        let change = super::super::usage_books::usage_change(&header, false, &delta, &[], &[], None, (4_000.0, 5_000.0)).expect("the call's header change");
        header.extend(change.set);
        let stored = header["lastContextTokens"].as_f64().expect("the response's reading is stored");
        assert!(stored >= 1200.0, "the reading holds the prompt: {stored}");
        let status =
            LiveContextStatus::new(Arc::new(StoredWorld(header.clone()))).context_status(Some(ThreadId::from("s".to_owned())), None).await.expect("status");
        assert_eq!(status["measurement"]["source"], "last_api_request");
        assert_eq!(status["measurement"]["tokens"].as_f64(), Some(stored));
        assert_eq!(status["measurement"]["updatedAt"], header["lastContextTokensUpdatedAt"]);
    }
}
