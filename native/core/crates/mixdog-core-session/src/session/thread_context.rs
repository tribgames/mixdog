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
