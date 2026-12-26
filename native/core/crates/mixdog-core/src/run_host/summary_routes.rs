use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::compact::summary_run::{
    ForkRequest, ForkSource, RouteCandidate, RouteResolver, RouteStep, SummaryFailure, SummaryResponse, SummaryRoute, SummarySender,
};
use mixdog_agent::env::Clock;
use mixdog_ai::service::routes::{compaction_cache_warm, lighter_subscription_model, request_cache_lifetime};
use serde_json::Value;

/// The conversation's own route.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionRoute {
    pub provider: String,
    pub model: String,
    /// `sessionRef.contextWindow`, when the session holds one.
    pub context_window: Option<u64>,
    /// `resolveHandoffSummaryModel(sessionRef)`: the model an operator configured for the summary
    /// (`compaction.summaryModel`, else `MIXDOG_AGENT_COMPACT_SUMMARY_MODEL`). The session step
    /// runs on it, on the conversation's own provider; `None` is the conversation's own model.
    pub summary_model: Option<String>,
    /// The account the session's route is pinned to; its own provider's steps send through it.
    pub account: Option<String>,
}

pub use mixdog_services::bots::beat::maintainer::MaintainerRoute;

/// `String(route.effort || '').trim() || 'low'`: the effort a Maintainer route carries.
pub fn maintainer_effort(effort: Option<&serde_json::Value>) -> String {
    let trimmed = super::summary_host::trimmed(effort);
    if trimmed.is_empty() { "low".to_owned() } else { trimmed }
}

/// What the route plan reads from the runtime around it.
#[async_trait]
pub trait SummaryHost: Send + Sync {
    fn session(&self) -> SessionRoute;
    /// `resolveMaintenanceRoute({ agent: 'cycle1-agent', includeDefault: false })` when the route
    /// names a model and `config.providers[provider].enabled !== false`; an unrelated global
    /// default is never borrowed.
    fn maintainer_routes(&self) -> Vec<MaintainerRoute>;
    /// `getProvider(provider)` can send, after `initProviders(...)` when `init`. An abort
    /// propagates as [`SummaryFailure::Aborted`]; a provider that is not there is `Ok(false)`.
    async fn provider_ready(&self, provider: &str, init: bool) -> Result<bool, SummaryFailure>;
    /// `resolveSessionContextMeta(provider, model, {}, { wholeWindow: true }).contextWindow`.
    fn whole_window(&self, provider: &str, model: &str) -> u64;
    /// `providerTokenCalibration`.
    fn calibration(&self, provider: &str, model: &str) -> f64;
    /// The sender of `provider`'s requests, through `account_pin` when the route is pinned.
    fn sender(&self, provider: &str, account_pin: Option<&str>, model_parameters: Option<Value>) -> Arc<dyn SummarySender>;
    /// The provider's saved account catalog (disk cache, no auth or network on the compaction
    /// path); `None` without one.
    async fn saved_catalog(&self, provider: &str) -> Option<Vec<Value>>;
    /// Session id for daemon-log attribution; `None` for sessionless callers.
    fn session_id(&self) -> Option<&str> {
        None
    }
}

pub struct SummaryRoutes {
    host: Arc<dyn SummaryHost>,
}

impl SummaryRoutes {
    pub fn new(host: Arc<dyn SummaryHost>) -> Self {
        Self { host }
    }

    /// The provider can send `model`: a route without both names, or whose provider is not there, is unavailable. Only the
    /// Maintainer's step initializes providers (`resolveMaintainerRoute`); the session and lighter steps run on the
    /// conversation's own provider, which is already there.
    async fn ensure_ready(&self, step: RouteStep, provider: &str, model: &str) -> Result<(), SummaryFailure> {
        let ready = !provider.is_empty() && !model.is_empty() && self.host.provider_ready(provider, step == RouteStep::Maintainer).await?;
        if !ready {
            let shown = |text: &str| if text.is_empty() { "unknown".to_owned() } else { text.to_owned() };
            let message = format!("compact summary route unavailable: {}/{}", shown(provider), shown(model));
            return Err(if step == RouteStep::Maintainer { SummaryFailure::NextRoute(message) } else { SummaryFailure::Failed(message) });
        }
        Ok(())
    }

    /// `summaryRoute`: the provider, its model and the window the summary request must fit.
    async fn route(
        &self,
        step: RouteStep,
        provider: &str,
        model: &str,
        maintainer: Option<&MaintainerRoute>,
        account_pin: Option<&str>,
    ) -> Result<SummaryRoute, SummaryFailure> {
        self.ensure_ready(step, provider, model).await?;
        let session = self.host.session();
        let same_model = provider == session.provider && model == session.model;
        let whole_window = self.host.whole_window(provider, model);
        let context_window = match session.context_window.filter(|w| *w > 0) {
            Some(window) if same_model => window,
            _ => whole_window,
        };
        Ok(SummaryRoute {
            step,
            provider_name: provider.to_owned(),
            model: model.to_owned(),
            context_window,
            // The session's sends already fit its chosen window, so the model takes at least that.
            model_window: whole_window.max(context_window),
            calibration: self.host.calibration(provider, model),
            fast: maintainer.is_some_and(|route| route.fast),
            effort: maintainer.map(|route| route.effort.clone()),
            sender: self.host.sender(provider, account_pin, maintainer.and_then(|route| route.model_parameters.clone())),
        })
    }

    /// `model: resolveHandoffSummaryModel(sessionRef) || model` (`pre-send-compact.mjs`, `compaction-runner.mjs`), then
    /// `resolveSessionRoute`: the session's provider with that model.
    fn session_model(session: &SessionRoute) -> &str {
        session.summary_model.as_deref().filter(|model| !model.is_empty()).unwrap_or(&session.model)
    }

    async fn session_route(&self) -> Result<SummaryRoute, SummaryFailure> {
        let session = self.host.session();
        self.route(RouteStep::Session, &session.provider, Self::session_model(&session), None, session.account.as_deref()).await
    }

    async fn maintainer(&self, route: MaintainerRoute) -> Result<Option<SummaryRoute>, SummaryFailure> {
        self.route(RouteStep::Maintainer, &route.provider, &route.model, Some(&route), route.account.as_deref()).await.map(Some)
    }
}

#[async_trait]
impl RouteResolver for SummaryRoutes {
    fn session_id(&self) -> Option<&str> {
        self.host.session_id()
    }

    fn candidates(&self, step: RouteStep) -> Vec<RouteCandidate<'_>> {
        if step != RouteStep::Maintainer {
            return vec![self.resolve(step)];
        }
        self.host.maintainer_routes().into_iter().map(|route| Box::pin(self.maintainer(route)) as RouteCandidate<'_>).collect()
    }

    async fn resolve(&self, step: RouteStep) -> Result<Option<SummaryRoute>, SummaryFailure> {
        match step {
            RouteStep::Session => self.session_route().await.map(Some),
            RouteStep::Maintainer => match self.host.maintainer_routes().into_iter().next() {
                None => Ok(None),
                Some(route) => self.maintainer(route).await,
            },
            // The newest lighter model of a subscription provider's saved catalog; none on any
            // other provider, without a saved catalog, when none is listed, or when the
            // conversation already runs on it.
            RouteStep::Lighter => {
                // The session step's route is only compared against: it is checked as that step checks it, and no sender is made for it.
                let session = self.host.session();
                let model = Self::session_model(&session);
                self.ensure_ready(RouteStep::Session, &session.provider, model).await?;
                let catalog = self.host.saved_catalog(&session.provider).await.unwrap_or_default();
                match lighter_subscription_model(&session.provider, &catalog) {
                    Some(lighter) if lighter != model => {
                        self.route(RouteStep::Lighter, &session.provider, &lighter, None, session.account.as_deref()).await.map(Some)
                    }
                    _ => Ok(None),
                }
            }
        }
    }
}

/// The session's latest request as the side-question store keeps it
/// (`sideQuestionRequestSnapshot`), for the facts a fork reads.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedRequest {
    pub provider_name: String,
    pub model: String,
    /// The `cacheStrategy` of the request's model parameters.
    pub cache_strategy: Option<Value>,
    /// `getCachedModelInfo(model) ?? getModelMetadataSync(model, provider)` marks prompt caching.
    pub catalog_supports_prompt_caching: bool,
    /// When the provider read (and refreshed) its prompt cache; epoch ms.
    pub sent_at: u64,
    /// The reply settled.
    pub settled: bool,
    /// A compaction rewrote the transcript since it was sent.
    pub compacted: bool,
    /// Tokens of the forked messages plus the tool-schema reserve.
    pub prompt_tokens: u64,
    pub shared_prefix_messages: usize,
}

/// Sends the forked request on a route. Cancel-safe.
#[async_trait]
pub trait ForkSender: Send + Sync {
    /// `shorter`: the previous answer was cut off by the output limit.
    async fn send(&self, route: &SummaryRoute, shorter: bool) -> Result<SummaryResponse, SummaryFailure>;
}

/// `compactionForkRequest` and `compactionCacheWarm` of one session at one moment.
pub struct SessionFork {
    saved: Option<SavedRequest>,
    clock: Arc<dyn Clock>,
    sender: Arc<dyn ForkSender>,
}

impl SessionFork {
    pub fn new(saved: Option<SavedRequest>, clock: Arc<dyn Clock>, sender: Arc<dyn ForkSender>) -> Self {
        Self { saved, clock, sender }
    }

    /// The saved request a compaction summary may fork: one whose reply settled and whose
    /// transcript no compaction has rewritten since it was sent.
    fn forkable(&self) -> Option<&SavedRequest> {
        self.saved.as_ref().filter(|r| r.settled && !r.compacted)
    }
}

#[async_trait]
impl ForkSource for SessionFork {
    fn warm(&self) -> bool {
        let request =
            self.forkable().map(|r| (request_cache_lifetime(&r.provider_name, r.cache_strategy.as_ref(), r.catalog_supports_prompt_caching), r.sent_at));
        compaction_cache_warm(request, self.clock.now_ms().max(0) as u64)
    }

    fn request(&self) -> Option<ForkRequest> {
        self.forkable().map(|r| ForkRequest {
            provider_name: r.provider_name.clone(),
            model: r.model.clone(),
            prompt_tokens: r.prompt_tokens,
            shared_prefix_messages: r.shared_prefix_messages,
            cache_strategy: r.cache_strategy.clone(),
        })
    }

    async fn send(&self, route: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        self.sender.send(route, false).await
    }

    async fn send_shorter(&self, route: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        self.sender.send(route, true).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quiet;
    #[async_trait]
    impl SummarySender for Quiet {
        async fn send(&self, _: &str, _: &str, _: &mixdog_agent::compact::summary_run::SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            unreachable!()
        }
    }

    struct Host {
        session: SessionRoute,
        maintainer: Option<MaintainerRoute>,
        missing: &'static [&'static str],
        catalog: Option<Vec<Value>>,
        pins: std::sync::Mutex<Vec<(String, Option<String>)>>,
    }

    #[async_trait]
    impl SummaryHost for Host {
        fn session(&self) -> SessionRoute {
            self.session.clone()
        }
        fn maintainer_routes(&self) -> Vec<MaintainerRoute> {
            self.maintainer.clone().into_iter().collect()
        }
        async fn provider_ready(&self, provider: &str, _: bool) -> Result<bool, SummaryFailure> {
            Ok(!self.missing.contains(&provider))
        }
        fn whole_window(&self, _: &str, model: &str) -> u64 {
            if model == "claude-haiku-4-5" { 200_000 } else { 400_000 }
        }
        fn calibration(&self, _: &str, _: &str) -> f64 {
            1.25
        }
        fn sender(&self, provider: &str, account_pin: Option<&str>, _: Option<Value>) -> Arc<dyn SummarySender> {
            self.pins.lock().unwrap().push((provider.to_owned(), account_pin.map(str::to_owned)));
            Arc::new(Quiet)
        }
        async fn saved_catalog(&self, _: &str) -> Option<Vec<Value>> {
            self.catalog.clone()
        }
    }

    fn host(provider: &str, model: &str) -> Host {
        Host {
            session: SessionRoute { provider: provider.into(), model: model.into(), context_window: Some(272_000), summary_model: None, account: None },
            maintainer: None,
            missing: &[],
            catalog: None,
            pins: Default::default(),
        }
    }

    /// A summary sends through the pin of the route it runs on: the Maintainer's own, else the conversation's.
    #[tokio::test]
    async fn a_summary_sends_through_the_pin_of_the_route_it_runs_on() {
        let mut h = host("anthropic-oauth", "claude-sonnet-4");
        h.session.account = Some("acct-a".into());
        h.catalog = Some(vec![serde_json::json!({ "id": "claude-haiku-4-5", "family": "haiku" })]);
        h.maintainer = Some(MaintainerRoute {
            provider: "openai-oauth".into(),
            model: "gpt-5".into(),
            effort: "low".into(),
            account: Some("acct-m".into()),
            ..Default::default()
        });
        let h = Arc::new(h);
        let routes = SummaryRoutes::new(h.clone());
        for step in [RouteStep::Session, RouteStep::Lighter, RouteStep::Maintainer] {
            routes.resolve(step).await.unwrap().unwrap();
        }
        let pinned = |provider: &str, account: &str| (provider.to_owned(), Some(account.to_owned()));
        assert_eq!(*h.pins.lock().unwrap(), [pinned("anthropic-oauth", "acct-a"), pinned("anthropic-oauth", "acct-a"), pinned("openai-oauth", "acct-m")]);
    }

    #[tokio::test]
    async fn the_conversations_own_window_is_reused_only_for_its_own_model() {
        let mut h = host("openai-oauth", "gpt-5");
        h.maintainer = Some(MaintainerRoute { provider: "openai-oauth".into(), model: "gpt-5".into(), fast: true, effort: "low".into(), ..Default::default() });
        let routes = SummaryRoutes::new(Arc::new(h));
        let own = routes.resolve(RouteStep::Session).await.unwrap().unwrap();
        assert_eq!((own.context_window, own.calibration, own.fast), (272_000, 1.25, false));
        assert_eq!(own.model_window, 400_000, "a fork of the conversation's own request fits the model's whole window");
        let same = routes.resolve(RouteStep::Maintainer).await.unwrap().unwrap();
        assert_eq!((same.step, same.context_window, same.fast), (RouteStep::Maintainer, 272_000, true));
        let mut other = host("openai-oauth", "gpt-5");
        other.maintainer = Some(MaintainerRoute { provider: "anthropic".into(), model: "claude-haiku-4-5".into(), effort: "low".into(), ..Default::default() });
        let routes = SummaryRoutes::new(Arc::new(other));
        assert_eq!(routes.resolve(RouteStep::Maintainer).await.unwrap().unwrap().context_window, 200_000);
    }

    /// `model: resolveHandoffSummaryModel(sessionRef) || model` into `resolveSessionRoute` (`fresh-context.mjs`): the session step
    /// runs on the configured summary model under the conversation's provider, with that model's whole window (`sameModel` is
    /// false), and the lighter step compares against it (`lighter === session.model`).
    #[tokio::test]
    async fn a_configured_summary_model_is_the_session_steps_model() {
        let mut h = host("anthropic-oauth", "claude-sonnet-4");
        h.session.summary_model = Some("claude-haiku-4-5".into());
        h.catalog = Some(vec![serde_json::json!({ "id": "claude-haiku-4-5", "family": "haiku" })]);
        let routes = SummaryRoutes::new(Arc::new(h));
        let own = routes.resolve(RouteStep::Session).await.unwrap().unwrap();
        assert_eq!(
            (own.step, own.provider_name.as_str(), own.model.as_str(), own.context_window),
            (RouteStep::Session, "anthropic-oauth", "claude-haiku-4-5", 200_000)
        );
        assert!(routes.resolve(RouteStep::Lighter).await.unwrap().is_none(), "the summary already runs on the lighter model");
        // The conversation's own model named as the summary model keeps the conversation's window.
        let mut same = host("openai-oauth", "gpt-5");
        same.session.summary_model = Some("gpt-5".into());
        assert_eq!(SummaryRoutes::new(Arc::new(same)).resolve(RouteStep::Session).await.unwrap().unwrap().context_window, 272_000);
    }

    /// `String(route.effort || '').trim() || 'low'`, values checked against Node.
    #[test]
    fn the_maintainer_effort_reads_as_node_does() {
        use serde_json::json;
        let cases = [
            (None, "low"),
            (Some(json!(null)), "low"),
            (Some(json!("")), "low"),
            (Some(json!("  high ")), "high"),
            (Some(json!(0)), "low"),
            (Some(json!(5)), "5"),
            (Some(json!(true)), "true"),
            (Some(json!(false)), "low"),
            (Some(json!(" \u{a0} ")), "low"),
            (Some(json!([])), "low"),
            (Some(json!([" a "])), "a"),
            (Some(json!({})), "[object Object]"),
        ];
        for (value, want) in cases {
            assert_eq!(maintainer_effort(value.as_ref()), want, "{value:?}");
        }
    }

    #[tokio::test]
    async fn no_maintainer_is_no_route_and_an_unavailable_provider_is_named() {
        let routes = SummaryRoutes::new(Arc::new(host("openai-oauth", "gpt-5")));
        assert!(routes.resolve(RouteStep::Maintainer).await.unwrap().is_none());
        let mut gone = host("openai-oauth", "gpt-5");
        gone.missing = &["openai-oauth"];
        let routes = SummaryRoutes::new(Arc::new(gone));
        let Err(SummaryFailure::Failed(text)) = routes.resolve(RouteStep::Session).await else { panic!("fails") };
        assert_eq!(text, "compact summary route unavailable: openai-oauth/gpt-5");
        let mut empty = host("", "");
        empty.session.context_window = None;
        let Err(SummaryFailure::Failed(text)) = SummaryRoutes::new(Arc::new(empty)).resolve(RouteStep::Session).await else { panic!("fails") };
        assert_eq!(text, "compact summary route unavailable: unknown/unknown");
    }

    #[tokio::test]
    async fn the_lighter_step_needs_a_newer_catalog_model_than_the_conversations_own() {
        let catalog =
            vec![serde_json::json!({ "id": "claude-haiku-4-5", "family": "haiku" }), serde_json::json!({ "id": "claude-opus-4-1", "family": "opus" })];
        let mut h = host("anthropic-oauth", "claude-sonnet-4");
        h.catalog = Some(catalog.clone());
        let lighter = SummaryRoutes::new(Arc::new(h)).resolve(RouteStep::Lighter).await.unwrap().unwrap();
        assert_eq!((lighter.step, lighter.model.as_str(), lighter.context_window), (RouteStep::Lighter, "claude-haiku-4-5", 200_000));
        let mut already = host("anthropic-oauth", "claude-haiku-4-5");
        already.catalog = Some(catalog);
        assert!(SummaryRoutes::new(Arc::new(already)).resolve(RouteStep::Lighter).await.unwrap().is_none());
        assert!(SummaryRoutes::new(Arc::new(host("anthropic-oauth", "claude-sonnet-4"))).resolve(RouteStep::Lighter).await.unwrap().is_none());
        assert!(SummaryRoutes::new(Arc::new(host("openai", "gpt-5"))).resolve(RouteStep::Lighter).await.unwrap().is_none());
    }

    struct Fixed(i64);
    impl Clock for Fixed {
        fn now_ms(&self) -> i64 {
            self.0
        }
    }
    struct NoSend;
    #[async_trait]
    impl ForkSender for NoSend {
        async fn send(&self, _: &SummaryRoute, _: bool) -> Result<SummaryResponse, SummaryFailure> {
            unreachable!()
        }
    }

    fn saved(provider: &str, tier: Option<&str>, sent_at: u64) -> SavedRequest {
        SavedRequest {
            provider_name: provider.into(),
            model: "m".into(),
            cache_strategy: tier.map(|messages| serde_json::json!({ "messages": messages })),
            catalog_supports_prompt_caching: false,
            sent_at,
            settled: true,
            compacted: false,
            prompt_tokens: 10,
            shared_prefix_messages: 3,
        }
    }

    #[test]
    fn a_fork_is_warm_inside_the_cache_lifetime_less_its_margin() {
        let fork = |saved: Option<SavedRequest>, now| SessionFork::new(saved, Arc::new(Fixed(now)), Arc::new(NoSend));
        // Anthropic 5m tier: lifetime 300 000, margin 30 000.
        assert!(fork(Some(saved("anthropic", Some("5m"), 0)), 269_999).warm());
        assert!(!fork(Some(saved("anthropic", Some("5m"), 0)), 270_000).warm());
        // A gateway's Claude session stamped with the 1h tail: lifetime 3 600 000, margin 360 000.
        assert!(fork(Some(saved("openrouter", Some("1h"), 0)), 6 * 60_000).warm());
        assert!(!fork(Some(saved("openrouter", Some("1h"), 0)), 3_240_000).warm());
        assert!(fork(Some(saved("openai-oauth", None, 0)), 99_999_999).warm(), "never expires");
        assert!(!fork(None, 0).warm());
        let mut unsettled = saved("openai-oauth", None, 0);
        unsettled.settled = false;
        assert!(!fork(Some(unsettled), 0).warm() && fork(None, 0).request().is_none());
        let mut compacted = saved("openai-oauth", None, 0);
        compacted.compacted = true;
        assert!(fork(Some(compacted), 0).request().is_none(), "a rewritten transcript is not forkable");
        let request = fork(Some(saved("openai", None, 0)), 0).request().unwrap();
        assert_eq!((request.prompt_tokens, request.shared_prefix_messages), (10, 3));
    }
}
