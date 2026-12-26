use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use mixdog_agent::compact::estimate::MessageMeter;
use mixdog_agent::compact::sizes::CompactSizes;
use mixdog_agent::compact::summary::forked_compaction_prompt;
use mixdog_agent::compact::summary_run::{SHORTER_SUMMARY_REQUEST, SummaryFailure, SummaryResponse, SummaryRoute};
use mixdog_agent::env::{Clock, SendTap, SendTicket};
use mixdog_agent::fork::{at_medium_effort, forked_prompt_tokens, forked_request, send_forked};
use mixdog_agent::kept_messages;
use mixdog_agent::one_shot::on_own_task;
use mixdog_agent::response::ModelResponse;
use mixdog_ai::service::model_proxy_inline::AttachmentReader;
use mixdog_core_api::domain::cache_tail::{Admission, Claim, ColdRequest, Counters, Permit, Resolution, TailGate, TailGateHandle, Unreduced, Verdict};
use mixdog_core_api::domain::ext::DocumentText;
use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ModelRequest, ProviderAdapter, Usage};
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::ProviderId;
use mixdog_rt::CancellationToken;

use super::media::{AttachmentFacts, MediaLowering};
use super::side_question_store::{Capture, ForkScope, SideMaterial, SideQuestionStore};
use super::summary_routes::{ForkSender, SavedRequest};

/// `getCachedModelInfo(model) ?? getModelMetadataSync(model, provider)` marks prompt caching.
pub type CatalogCaching = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// The process's one side-question store and what a capture reads besides the request.
#[derive(Clone)]
pub struct SideRequests {
    pub store: Arc<SideQuestionStore>,
    pub caching: CatalogCaching,
    pub docs: Arc<dyn DocumentText>,
    pub reader: Arc<dyn AttachmentReader>,
    pub facts: Arc<dyn AttachmentFacts>,
    pub clock: Arc<dyn Clock>,
}

/// The run a tap serves.
pub struct RunSide {
    pub thread: ThreadId,
    pub provider_name: String,
    pub provider: Arc<dyn ProviderAdapter>,
    /// `isAgentOwner(session)`: an agent session's sends are kept for its compaction fork only (`/btw` is a Lead command).
    pub agent_owner: bool,
}

impl SideRequests {
    pub fn tap(&self, run: RunSide) -> Arc<dyn SendTap> {
        let RunSide { thread, provider_name, provider, agent_owner } = run;
        Arc::new(RunTap { side: self.clone(), thread, agent_owner, route: Mutex::new((provider_name, provider)) })
    }
}

struct RunTap {
    side: SideRequests,
    thread: ThreadId,
    agent_owner: bool,
    /// The provider name and adapter the run's sends go out on: the departing route's until a model fallback moves them.
    route: Mutex<(String, Arc<dyn ProviderAdapter>)>,
}

/// `cacheStrategy` of the request's model parameters.
fn cache_strategy(request: &ModelRequest) -> Option<serde_json::Value> {
    request.options.model_parameters.as_ref()?.get("cacheStrategy").cloned()
}

impl SendTap for RunTap {
    fn begin(&self, request: &ModelRequest) -> Box<dyn SendTicket> {
        self.begin_shared(&Arc::new(request.clone()))
    }

    fn begin_shared(&self, shared: &Arc<ModelRequest>) -> Box<dyn SendTicket> {
        let shared = shared.clone();
        let request = shared.as_ref();
        let side = &self.side;
        let reply = Arc::new(Mutex::new(None));
        // The route this send goes out on, read once: a fallback between two sends moves the next one only.
        let (provider_name, provider) = self.route.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let sender = Arc::new(RequestFork {
            thread: self.thread.clone(),
            provider_name: provider_name.clone(),
            provider: provider.clone(),
            request: shared.clone(),
            reply: reply.clone(),
            summary_tokens: CompactSizes::of(self.agent_owner).summary,
        });
        let saved = SavedRequest {
            provider_name: provider_name.clone(),
            model: request.model.clone(),
            cache_strategy: cache_strategy(request),
            catalog_supports_prompt_caching: (side.caching)(&provider_name, &request.model),
            sent_at: side.clock.now_ms().max(0) as u64,
            settled: false,
            compacted: false,
            prompt_tokens: 0,
            shared_prefix_messages: kept_messages(request).len(),
        };
        let material = SideMaterial { request: shared.clone(), provider };
        let capture = side.store.capture(&self.thread, saved, sender.clone(), material, self.agent_owner);
        Box::new(Sent { side: side.clone(), run_thread: self.thread.clone(), provider_name, capture, fork: sender, reply })
    }

    fn route_changed(&self, provider_name: &str, provider: &Arc<dyn ProviderAdapter>) {
        *self.route.lock().unwrap_or_else(PoisonError::into_inner) = (provider_name.to_owned(), provider.clone());
    }
}

struct Sent {
    side: SideRequests,
    run_thread: ThreadId,
    provider_name: String,
    capture: Capture,
    fork: Arc<RequestFork>,
    reply: Arc<Mutex<Option<ModelResponse>>>,
}

impl SendTicket for Sent {
    fn settle(self: Box<Self>, response: &ModelResponse) {
        *self.reply.lock().unwrap_or_else(PoisonError::into_inner) = Some(response.clone());
        // What a summary fork weighs against the window: the saved messages, the reply and the prompt.
        let owner = ProviderId::from(self.provider_name.as_str());
        let media =
            MediaLowering::new(self.run_thread.clone(), self.side.docs.clone(), self.side.reader.clone(), self.side.facts.clone(), false, owner.clone())
                .with_model(&self.fork.request.model);
        let meter = MessageMeter { media: &media, replay_owner: &owner };
        let tokens = forked_prompt_tokens(&self.fork.request, Some(response), &forked_compaction_prompt(self.fork.summary_tokens), &meter);
        self.side.store.settle_measured(&self.capture, Some(response.clone()), tokens);
    }

    fn discard(self: Box<Self>) {
        self.side.store.discard(self.capture);
    }
}

/// Sends forks of the saved request: a compaction's on the summary route, a side question's with its own
/// transport scope.
pub(crate) struct RequestFork {
    pub(crate) thread: ThreadId,
    pub(super) provider_name: String,
    pub(crate) provider: Arc<dyn ProviderAdapter>,
    pub(crate) request: Arc<ModelRequest>,
    /// The reply the saved request produced; `None` until its send settles.
    pub(crate) reply: Arc<Mutex<Option<ModelResponse>>>,
    /// The length its summary is asked for.
    pub(crate) summary_tokens: u64,
}

#[async_trait]
impl ForkSender for RequestFork {
    async fn send(&self, route: &SummaryRoute, shorter: bool) -> Result<SummaryResponse, SummaryFailure> {
        if self.provider_name != route.provider_name || self.request.model != route.model {
            return Err(SummaryFailure::Failed("saved compaction request is on a different route".to_owned()));
        }
        self.send_fork(shorter).await
    }
}

impl RequestFork {
    /// The compaction's fork of the saved request, sent on its provider.
    pub(crate) async fn send_fork(&self, shorter: bool) -> Result<SummaryResponse, SummaryFailure> {
        let reply = self
            .reply
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| SummaryFailure::Failed("saved compaction request has no settled reply".to_owned()))?;
        let mut prompt = forked_compaction_prompt(self.summary_tokens);
        if shorter {
            prompt.push_str(SHORTER_SUMMARY_REQUEST);
        }
        let mut fork = forked_request(&self.request, Some(&reply), &prompt);
        at_medium_effort(&mut fork, &self.provider_name);
        // The ledger source, and a transport scope of its own: no pooled socket or response chain of the
        // main session is touched (`forkTransportScope(sessionId, 'compact')`).
        fork.options.request_kind = Some("compaction".to_owned());
        let admitted = fork.options.tail_gate.take().map(|gate| Arc::new(Admitted { gate: gate.0, any: AtomicBool::new(false) }));
        fork.options.tail_gate = admitted.clone().map(|gate| TailGateHandle(gate as Arc<dyn TailGate>));
        // On a task of its own, off the stack of the run whose compaction asks for it; the caller's drop ends it. The scope is
        // the task's: released only once the send is gone, whether it ended, panicked or was aborted.
        let (thread, provider) = (self.thread.clone(), self.provider.clone());
        let sent = on_own_task("compact.fork", async move {
            let scope = ForkScope::new(&thread, "compact", &provider);
            scope.apply(&mut fork);
            let identity = format!("session={} turn=compact request=fork provider={} model={}", thread.as_str(), provider.id().as_str(), fork.model);
            let sent = mixdog_rt::node_log::provider_work(identity, "preparing", send_forked(&provider, fork, &CancellationToken::new())).await;
            drop(scope);
            sent
        })
        .await;
        match sent.unwrap_or(Ok(None)) {
            Ok(Some(response)) => {
                let reported = response.usage != Usage::default();
                Ok(SummaryResponse {
                    text: response.content,
                    tool_call: !response.tool_calls.is_empty(),
                    stop: response.stop.clone(),
                    usage: reported.then_some(response.usage),
                    input_excludes_cache: mixdog_ai::registry::accounted::adapter_input_excludes_cache(&*self.provider),
                    model: (!response.model.is_empty()).then_some(response.model),
                })
            }
            Ok(None) => Err(SummaryFailure::Aborted),
            // A refusal of a resend after an admitted write: that write may have reached the provider. A prompt the provider
            // judged too large before sending it (agy's prompt limit) reached nobody either: the smaller fallback is tried.
            Err(error)
                if (error.tail_refusal.is_some() || (error.kind == ErrorKind::ContextOverflow && error.delivery == DeliveryState::NotSent))
                    && !admitted.is_some_and(|gate| gate.any.load(Ordering::SeqCst)) =>
            {
                Err(SummaryFailure::NotSent)
            }
            Err(error) => {
                mixdog_ai::service::error_text::trace_compaction_error(self.thread.as_str(), &self.provider_name, &self.request.model, "fork", &error);
                Err(SummaryFailure::Failed(mixdog_ai::service::error_text::provider_cause_text(&error)))
            }
        }
    }
}

/// The fork's gate, noting whether the owner admitted any write of the fork.
struct Admitted {
    gate: Arc<dyn TailGate>,
    any: AtomicBool,
}

impl TailGate for Admitted {
    fn admit<'a>(&'a self, admission: Admission<'a>) -> Pin<Box<dyn Future<Output = Verdict> + Send + 'a>> {
        Box::pin(async move {
            let verdict = self.gate.admit(admission).await;
            if matches!(verdict, Verdict::Send(_)) {
                self.any.store(true, Ordering::SeqCst);
            }
            verdict
        })
    }

    fn settle(&self, permit: &Permit, counters: Option<Counters>) {
        self.gate.settle(permit, counters);
    }

    fn claim(&self, request: ColdRequest) -> Claim {
        self.gate.claim(request)
    }

    fn resolve(&self, ticket: u64, resolution: Resolution) -> Option<Unreduced> {
        self.gate.resolve(ticket, resolution)
    }

    fn rebuilt(&self) -> u64 {
        self.gate.rebuilt()
    }

    fn snapshot(&self) -> Option<serde_json::Value> {
        self.gate.snapshot()
    }

    fn generation(&self) -> u64 {
        self.gate.generation()
    }

    fn wait_for(&self, ticket: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.gate.wait_for(ticket)
    }
}

#[cfg(test)]
mod tests {
    use mixdog_agent::compact::summary_run::{RouteStep, SummaryCall, SummarySender};
    use mixdog_core_api::domain::mock::{MockAttempt, MockProvider};
    use mixdog_core_api::domain::provider::{Content, Message, RequestOptions, Role};
    use serde_json::json;

    use super::*;

    struct Fixed;
    impl Clock for Fixed {
        fn now_ms(&self) -> i64 {
            42
        }
    }

    struct Quiet;
    #[async_trait]
    impl SummarySender for Quiet {
        async fn send(&self, _: &str, _: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            unreachable!("the fork sends on its own request")
        }
    }

    fn request(text: &str) -> ModelRequest {
        ModelRequest {
            model: "mock-model".into(),
            messages: vec![Message::new(Role::User, Content::Text(text.into()))],
            tools: Vec::new(),
            options: RequestOptions::default(),
        }
    }

    /// The loop sends the request with its tail reminder (`wire_request`); the store keeps the
    /// messages before it (Node `captureSideQuestionRequest`), so the saved prefix counts them only.
    #[tokio::test]
    async fn the_saved_request_is_kept_without_the_tail_reminder() {
        let dir = tempfile::tempdir().unwrap();
        let side = side(dir.path()).await;
        let provider = Arc::new(MockProvider::new([]));
        let tap = side.tap(run(provider, false));
        let sent = mixdog_agent::wire_request("mock-model", RequestOptions::default(), request("hi").messages, Some("remember"), Vec::new());
        assert_eq!(sent.messages.len(), 2);
        tap.begin(&sent).settle(&reply("ok"));
        let saved = side.store.saved_request(&ThreadId::from("t")).unwrap();
        assert_eq!(saved.shared_prefix_messages, 1, "the reminder is not part of the shared prefix");
    }

    fn reply(content: &str) -> ModelResponse {
        ModelResponse { content: content.into(), ..ModelResponse::default() }
    }

    async fn side(dir: &std::path::Path) -> SideRequests {
        let compaction = super::super::compaction_world::tests::services(dir, json!({}), Arc::default()).await;
        SideRequests {
            store: Arc::new(SideQuestionStore::new()),
            caching: Arc::new(|provider, _| provider == "mock"),
            docs: compaction.docs.clone(),
            reader: compaction.reader.clone(),
            facts: compaction.attachment_facts.clone(),
            clock: Arc::new(Fixed),
        }
    }

    fn run(provider: Arc<MockProvider>, agent_owner: bool) -> RunSide {
        RunSide { thread: ThreadId::from("t"), provider_name: "mock".into(), provider, agent_owner }
    }

    #[tokio::test]
    async fn a_settled_send_is_saved_with_its_facts_and_forks_through_the_provider() {
        let dir = tempfile::tempdir().unwrap();
        let side = side(dir.path()).await;
        let provider = Arc::new(MockProvider::new([MockAttempt::Body(b"t:the summary\ndone\n".to_vec())]));
        let tap = side.tap(run(provider.clone(), false));
        let ticket = tap.begin(&request("hi"));
        let thread = ThreadId::from("t");
        let pending = side.store.saved_request(&thread).unwrap();
        assert!(!pending.settled && pending.catalog_supports_prompt_caching && pending.sent_at == 42 && pending.shared_prefix_messages == 1);
        ticket.settle(&reply("ok"));
        let saved = side.store.saved_request(&thread).unwrap();
        assert!(saved.settled);
        assert!(saved.prompt_tokens > 0);
        let route = SummaryRoute {
            step: RouteStep::Session,
            provider_name: "mock".into(),
            model: "mock-model".into(),
            context_window: 100_000,
            model_window: 100_000,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender: Arc::new(Quiet),
        };
        let response = side.store.fork_sender(&thread).send(&route, false).await.unwrap();
        assert_eq!(response.text, "the summary");
        assert!(!response.tool_call);
    }

    #[tokio::test]
    async fn a_failed_compaction_fork_traces_the_provider_exchange_on_its_own_session() {
        use mixdog_ai::providers::openai::scripted::{self, Dialed, ScriptedDial};
        use mixdog_ai::providers::openai::switch::TransportMode;

        let dial = ScriptedDial::with(vec![Dialed::Rejected { status: 403, body: "Forbidden".into() }]);
        let fork = RequestFork {
            thread: ThreadId::from("fork-session"),
            provider_name: "openai".into(),
            provider: scripted::adapter(dial, mixdog_rt::testing::tokens().cpu_bulk, TransportMode::WsFull),
            request: Arc::new(request("private request")),
            reply: Arc::new(Mutex::new(Some(reply("private answer")))),
            summary_tokens: 6_000,
        };
        let (lines, _guard) = mixdog_rt::node_log::capture_trace();
        assert!(matches!(fork.send_fork(false).await, Err(SummaryFailure::Failed(_))));
        let lines = lines.lock().unwrap();
        let phases: Vec<_> = lines
            .iter()
            .filter(|(_, _, line)| line.contains("[provider] session=fork-session turn=compact request=fork"))
            .filter_map(|(_, _, line)| line.split_once("phase=")?.1.split_whitespace().next())
            .collect();
        assert_eq!(phases, ["attempt-started", "attempt-failed"]);
        assert!(lines.iter().all(|(_, _, line)| !line.contains("private")));
    }

    /// A gate answering the fork's writes in order (`true`: admitted).
    struct Scripted(Mutex<std::collections::VecDeque<bool>>);

    impl TailGate for Scripted {
        fn admit<'a>(&'a self, admission: Admission<'a>) -> Pin<Box<dyn Future<Output = Verdict> + Send + 'a>> {
            use mixdog_core_api::domain::cache_tail::{Cold, TailRefusal};
            let send = self.0.lock().unwrap().pop_front().expect("a scripted verdict");
            let verdict = if send {
                Verdict::Send(Permit {
                    id: 1,
                    route: admission.route.clone(),
                    purpose: admission.purpose,
                    manifest: Arc::new(admission.manifest.clone()),
                    dispatched_at: 0,
                    generation: 0,
                    holds_ms: None,
                })
            } else {
                Verdict::Refuse(TailRefusal::Skip(Cold::Expired))
            };
            Box::pin(async move { verdict })
        }
        fn settle(&self, _: &Permit, _: Option<Counters>) {}
        fn claim(&self, _: ColdRequest) -> Claim {
            Claim::Stale
        }
        fn resolve(&self, _: u64, _: Resolution) -> Option<Unreduced> {
            None
        }
        fn rebuilt(&self) -> u64 {
            0
        }
        fn snapshot(&self) -> Option<serde_json::Value> {
            None
        }
        fn generation(&self) -> u64 {
            0
        }
        fn wait_for(&self, _: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(async {})
        }
    }

    /// Asks the request's gate before each write (a compressed body, then its plain resend) and fails with the refusal.
    struct Resending(MockProvider);

    #[async_trait]
    impl ProviderAdapter for Resending {
        fn release_send(&self, _group: &str) {}
        fn id(&self) -> &ProviderId {
            self.0.id()
        }
        fn codec(&self) -> &dyn mixdog_core_api::domain::provider::WireCodec {
            self.0.codec()
        }
        fn retry_policy(&self) -> &mixdog_core_api::domain::retry::RetryPolicy {
            self.0.retry_policy()
        }
        fn keepalive(&self) -> &mixdog_core_api::domain::keepalive::KeepaliveSchedule {
            self.0.keepalive()
        }
        async fn attempt(
            &self,
            request: Arc<ModelRequest>,
        ) -> Result<Box<dyn mixdog_core_api::domain::provider::ModelStream>, mixdog_core_api::domain::provider::ProviderError> {
            use mixdog_core_api::domain::cache_tail::{TailRoute, WireManifest};
            let gate = request.options.tail_gate.clone().expect("the fork carries the session's gate");
            let (route, manifest) = (TailRoute("r".into()), WireManifest::default());
            loop {
                let admission = Admission { purpose: request.options.tail_purpose, route: &route, manifest: &manifest, generation: None, unreduced: None };
                if let Verdict::Refuse(refusal) = gate.0.admit(admission).await {
                    return Err(mixdog_core_api::domain::provider::ProviderError::tail_refused(refusal));
                }
            }
        }
    }

    /// A refused fork is unsent only when no write of it was admitted: a refused plain resend after an admitted compressed
    /// write may have reached the provider, so the route had its request.
    #[tokio::test]
    async fn a_refused_fork_is_unsent_only_when_no_write_of_it_was_admitted() {
        let _ = mixdog_rt::testing::tokens();
        for (script, unsent) in [(vec![false], true), (vec![true, false], false)] {
            let mut saved = request("hi");
            saved.options.tail_gate = Some(TailGateHandle(Arc::new(Scripted(Mutex::new(script.clone().into())))));
            let fork = RequestFork {
                thread: ThreadId::from("t"),
                provider_name: "mock".into(),
                provider: Arc::new(Resending(MockProvider::new([]))),
                request: Arc::new(saved),
                reply: Arc::new(Mutex::new(Some(reply("ok")))),
                summary_tokens: 6_000,
            };
            let got = fork.send_fork(false).await;
            assert_eq!(matches!(got, Err(SummaryFailure::NotSent)), unsent, "{script:?}");
            assert_eq!(matches!(got, Err(SummaryFailure::Failed(_))), !unsent, "{script:?}");
        }
    }

    /// A prompt the provider refused as too large before sending it (agy's prompt limit) is unsent, so the route's smaller
    /// isolated summary is tried; an overflow the provider answered after the send is a failure of the route.
    #[tokio::test]
    async fn a_fork_refused_as_too_large_before_its_send_is_unsent() {
        use mixdog_core_api::domain::provider::ProviderError;

        struct Overflowing(MockProvider, DeliveryState);

        #[async_trait]
        impl ProviderAdapter for Overflowing {
            fn release_send(&self, _group: &str) {}
            fn id(&self) -> &ProviderId {
                self.0.id()
            }
            fn codec(&self) -> &dyn mixdog_core_api::domain::provider::WireCodec {
                self.0.codec()
            }
            fn retry_policy(&self) -> &mixdog_core_api::domain::retry::RetryPolicy {
                self.0.retry_policy()
            }
            fn keepalive(&self) -> &mixdog_core_api::domain::keepalive::KeepaliveSchedule {
                self.0.keepalive()
            }
            async fn attempt(&self, _: Arc<ModelRequest>) -> Result<Box<dyn mixdog_core_api::domain::provider::ModelStream>, ProviderError> {
                Err(ProviderError::new(ErrorKind::ContextOverflow, self.1))
            }
        }

        let _ = mixdog_rt::testing::tokens();
        for (delivery, unsent) in [(DeliveryState::NotSent, true), (DeliveryState::Accepted, false)] {
            let fork = RequestFork {
                thread: ThreadId::from("t"),
                provider_name: "mock".into(),
                provider: Arc::new(Overflowing(MockProvider::new([]), delivery)),
                request: Arc::new(request("hi")),
                reply: Arc::new(Mutex::new(Some(reply("ok")))),
                summary_tokens: 6_000,
            };
            let got = fork.send_fork(false).await;
            assert_eq!(matches!(got, Err(SummaryFailure::NotSent)), unsent, "{delivery:?}");
            assert_eq!(matches!(got, Err(SummaryFailure::Failed(_))), !unsent, "{delivery:?}");
        }
    }

    /// After a model fallback the run's next send is captured on the destination: its saved request names the destination's
    /// provider, and its fork goes out through the destination's adapter, not the departing one.
    #[tokio::test]
    async fn a_send_after_a_route_change_is_captured_and_forked_on_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let side = side(dir.path()).await;
        let left = Arc::new(MockProvider::new([]));
        let destination = Arc::new(MockProvider::new([MockAttempt::Body(b"t:the summary\ndone\n".to_vec())]));
        let tap = side.tap(run(left, false));
        tap.begin(&request("one")).settle(&reply("ok"));
        let adapter: Arc<dyn ProviderAdapter> = destination.clone();
        tap.route_changed("mock-next", &adapter);
        let thread = ThreadId::from("t");
        tap.begin(&request("two")).settle(&reply("ok"));
        assert_eq!(side.store.saved_request(&thread).unwrap().provider_name, "mock-next");
        let route = SummaryRoute {
            step: RouteStep::Session,
            provider_name: "mock-next".into(),
            model: "mock-model".into(),
            context_window: 100_000,
            model_window: 100_000,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender: Arc::new(Quiet),
        };
        let response = side.store.fork_sender(&thread).send(&route, false).await.unwrap();
        assert_eq!(response.text, "the summary", "only the destination adapter had a scripted reply");
    }

    #[tokio::test]
    async fn a_discarded_send_puts_the_previous_request_back() {
        let dir = tempfile::tempdir().unwrap();
        let side = side(dir.path()).await;
        let provider = Arc::new(MockProvider::new([]));
        let tap = side.tap(run(provider, false));
        tap.begin(&request("one")).settle(&reply("ok"));
        tap.begin(&request("two")).discard();
        let thread = ThreadId::from("t");
        let kept = side.store.saved_request(&thread).unwrap();
        assert!(kept.settled);
        assert_eq!(kept.shared_prefix_messages, 1);
    }

    /// An agent-owned send is kept, measured and forkable for its own compaction like Lead's, and still delivers
    /// `warm.settled` with exact usage, account, material, and send time; displaced captures still settle normally.
    #[tokio::test]
    async fn an_agent_owned_send_is_kept_for_its_compaction_fork_and_still_arms_the_warm() {
        use mixdog_core_api::domain::provider::AccountRouting;

        use super::super::side_question_store::SendWarmth;

        #[derive(Default)]
        struct RecordedWarmth {
            settled: Mutex<Vec<(ThreadId, String, Arc<ModelRequest>, u64, ModelResponse)>>,
        }

        impl SendWarmth for RecordedWarmth {
            fn sending(&self, _: &ThreadId, _: &str, _: &SideMaterial, _: u64) {}
            fn settled(&self, thread: &ThreadId, provider_name: &str, side: &SideMaterial, sent_at: u64, reply: &ModelResponse) {
                self.settled.lock().unwrap().push((thread.clone(), provider_name.to_owned(), side.request.clone(), sent_at, reply.clone()));
            }
            fn forget(&self, _: &ThreadId) {}
            fn cancel(&self, _: &ThreadId) {}
        }

        let dir = tempfile::tempdir().unwrap();
        let side = side(dir.path()).await;
        let warmth = Arc::new(RecordedWarmth::default());
        side.store.bind_warm(warmth.clone());

        let provider = Arc::new(MockProvider::new([MockAttempt::Body(b"t:the agent summary\ndone\n".to_vec())]));
        let shared = Arc::new(request("agent-turn"));
        let response = ModelResponse {
            content: "agent-reply".into(),
            usage: Usage { input_tokens: 12_000, cache_write_tokens: 4_000, cache_write_1h_tokens: 4_000, ..Usage::default() },
            account_routing: Some(AccountRouting { provider: "mock".into(), account_id: "acct-7".into(), session_account_id: None }),
            ..ModelResponse::default()
        };
        side.tap(run(provider, true)).begin_shared(&shared).settle(&response);

        let thread = ThreadId::from("t");
        let saved = side.store.saved_request(&thread).expect("the agent's send is kept for its compaction");
        assert!(saved.settled && saved.prompt_tokens > 0, "settled and measured for the fork's window check");
        let route = SummaryRoute {
            step: RouteStep::Session,
            provider_name: "mock".into(),
            model: "mock-model".into(),
            context_window: 100_000,
            model_window: 100_000,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender: Arc::new(Quiet),
        };
        let (_, fork) = side.store.compaction_fork(&thread).expect("forkable");
        assert_eq!(fork.send(&route, false).await.unwrap().text, "the agent summary");
        let settled = warmth.settled.lock().unwrap();
        assert_eq!(settled.len(), 1, "warm.settled fires for agent-owned sends");
        assert_eq!(settled[0].0, thread);
        assert_eq!(settled[0].1, "mock");
        assert!(Arc::ptr_eq(&settled[0].2, &shared));
        assert_eq!(settled[0].3, 42);
        assert_eq!(settled[0].4.content, response.content);
        assert_eq!(settled[0].4.usage, response.usage);
        assert_eq!(settled[0].4.account_routing, response.account_routing);
        drop(settled);

        // A capture displaced by a second capture still settles and measures tokens so a discard restores it settled.
        let mock = Arc::new(MockProvider::new([]));
        let tap = side.tap(run(mock, false));
        let first = tap.begin(&request("first"));
        let second = tap.begin(&request("second"));
        first.settle(&response);
        second.discard();
        let restored = side.store.saved_request(&thread).expect("displaced predecessor restored");
        assert!(restored.settled);
        assert!(restored.prompt_tokens > 0);
    }
}
