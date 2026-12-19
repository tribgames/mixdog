//! The prompt-cache warmer and what it shares with the sends: the side-question store, the account rotation and the warm gate.

use std::sync::Arc;

use mixdog_core_config::config::Config;

use super::Built;
use crate::compose::ComposeError;

/// The inputs the warm stack takes from the composition root, each the host's one instance.
pub(super) struct WarmInputs<'a> {
    pub boot: &'a crate::daemon_log::DaemonLog,
    pub config: &'a Config,
    pub documents: &'a Arc<mixdog_exthost::ExtDocumentText>,
    pub attachments: &'a Arc<dyn mixdog_ai::service::model_proxy_inline::AttachmentReader>,
    pub attachment_facts: &'a Arc<dyn mixdog_core::run_host::media::AttachmentFacts>,
    pub clock_agent: &'a Arc<dyn mixdog_agent::env::Clock>,
    pub account_store: &'a mixdog_ai::accounts::AccountStore,
    pub oauth_usage: &'a Arc<mixdog_ai::service::oauth_usage::OAuthUsage>,
    pub default_builder: &'a Arc<mixdog_ai::registry::builder::DefaultProviderBuilder>,
    pub admission: &'a Arc<mixdog_ai::admission::Admission>,
    pub gated_off: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub quota_store: &'a Arc<mixdog_core_base::quota_resume::QuotaResumeStore>,
    pub effective: &'a Arc<mixdog_ai::registry::effective::EffectiveProviders>,
    pub registry: &'a Arc<mixdog_ai::registry::providers::ProviderRegistry>,
    pub process: &'a mixdog_core::run_host::process::ProcessServices,
    pub ledger_source: &'a Arc<mixdog_core::run_host::ledger_source::LedgerSource>,
    pub now_ms_epoch: &'a Arc<dyn Fn() -> u64 + Send + Sync>,
}

pub(super) struct WarmParts {
    pub side_store: Arc<mixdog_core::run_host::side_question_store::SideQuestionStore>,
    pub side_wiring: mixdog_core::run_host::side_wiring::SideWiring,
    pub rotation: Arc<mixdog_ai::accounts::rotation::AccountRotation>,
    pub account_gate: Arc<mixdog_ai::warmer::gate::AccountGate>,
    pub warm_touches: Arc<mixdog_ai::warmer::stores::TouchStore>,
    pub warmer: Arc<mixdog_ai::warmer::Warmer>,
}

pub(super) async fn build_warm(b: &Built, inputs: WarmInputs<'_>) -> Result<WarmParts, ComposeError> {
    let WarmInputs {
        boot,
        config,
        documents,
        attachments,
        attachment_facts,
        clock_agent,
        account_store,
        oauth_usage,
        default_builder,
        admission,
        gated_off,
        quota_store,
        effective,
        registry,
        process,
        ledger_source,
        now_ms_epoch,
    } = inputs;
    // The one side-question store and what a capture reads; `SideWiring` hands out the request source, the next-request source (the warmer's and `TurnPathParts.next`) and the questions service.
    let side_store = Arc::new(mixdog_core::run_host::side_question_store::SideQuestionStore::new());
    let side_wiring = mixdog_core::run_host::side_wiring::SideWiring::new(mixdog_core::run_host::side_requests::SideRequests {
        store: side_store.clone(),
        caching: Arc::new({
            let catalog = b.catalog.clone();
            move |provider: &str, model: &str| catalog.prompt_caching(provider, model) // `getCachedModelInfo(model) ?? getModelMetadataSync(model, provider)` (catalog/service.rs)
        }),
        docs: documents.clone(),
        reader: attachments.clone(),
        facts: attachment_facts.clone(),
        clock: clock_agent.clone(),
    });
    // wp-ai-svc-warm-1..-7: the gate a warm passes before it spends a model call.
    let rotation = Arc::new(mixdog_ai::accounts::rotation::AccountRotation::new(
        account_store.clone(),
        Arc::new(oauth_usage.clone()),
        Arc::new(mixdog_ai::oauth::SystemPace),
    ));
    // The sends of every account provider walk their roster with this one rotation (`createAccountPoolProvider`): a quota refusal blocks the account and the next one serves the same request.
    default_builder.bind_account_rotation((*rotation).clone());
    // A provider with no roster is refused before the wire on its stored plan reading once that proves the window spent.
    default_builder.bind_usage_snapshots(oauth_usage.clone());
    let account_gate = Arc::new(mixdog_ai::warmer::gate::AccountGate::new(
        admission.clone(),
        mixdog_ai::admission::provider_lane_settings((b.env)("MIXDOG_PROVIDER_ADMISSION_MAX_QUEUE").as_deref()),
        account_store.clone(),
        rotation.clone(),
        mixdog_ai::warmer::gate::HostSeams {
            switch: Arc::new(mixdog_ai::warmer::gate::GatedOff(gated_off)), // the registry's builder's own live reader (wp-ai-svc-warm-6)
            resumes: quota_store.clone(),
            snapshots: oauth_usage.clone(),
            // The same rule a send follows: a provider the configuration redirects borrows no plan meter.
            scope: Arc::new(mixdog_ai::warmer::gate::ScopeBy({
                let (config, effective) = (config.clone(), effective.clone());
                Arc::new(move |provider: &str| {
                    let (config, effective, provider) = (config.clone(), effective.clone(), provider.to_owned());
                    Box::pin(async move {
                        // Judged on the merged settings a send builds from; an unreadable config proves no scope.
                        let Ok(agent) = config.loaded_agent().await else { return false };
                        let Ok(providers) = effective.load(&agent, false).await else { return false };
                        providers.get(&provider).is_none_or(|cfg| mixdog_ai::registry::builder::plan_meters_describe(&provider, cfg))
                    })
                })
            })),
        },
    ));
    // The warmer: `ProcessWarmDeps` over the ports of `run_host/warm_ports.rs`; `WarmProviders::send` goes through `account_gate`.
    let now_wall: mixdog_ai::warmer::stores::Now = {
        let epoch = now_ms_epoch.clone();
        Arc::new(move || epoch() as f64)
    }; // Date.now()
    let warm_log: mixdog_ai::warmer::stores::Log = b.log.line_log();
    boot.boot_mark("before-warm-touches");
    let warm_touches = Arc::new(
        mixdog_ai::warmer::stores::TouchStore::open(b.data_dir.join("prompt-cache-touches.json"), b.tokens.durability_io, warm_log.clone(), now_wall.clone())
            .await
            .map_err(ComposeError::WarmStore)?,
    );
    let warm_gaps = Arc::new(
        mixdog_ai::warmer::stores::GapStore::open(
            b.data_dir.join("prompt-cache-idle-gaps.json"),
            b.tokens.durability_io,
            mixdog_ai::warmer::stores::GapRules {
                lookback_ms: mixdog_ai::warmer::plan::IDLE_RETURN_LOOKBACK_MS,
                window_ms: mixdog_ai::warmer::plan::IDLE_RETURN_WINDOW_MS,
                min_ms: mixdog_ai::warmer::plan::warm_delay_ms(5.0 * 60_000.0),
            },
            warm_log.clone(),
            now_wall.clone(),
        )
        .await
        .map_err(ComposeError::WarmStore)?,
    );
    let warm_sessions = Arc::new(mixdog_core::run_host::warm_ports::SessionsWarm::new(
        side_wiring.next(), // the ONE `Arc<NextRequestSource>` that is `TurnPathParts.next`, bound by `build_directory`; read at call time
        registry.clone(),
        mixdog_core::run_host::builder_env::CatalogCaps::new(b.catalog.clone(), &*process.env),
        side_wiring.next(), // as `Arc<dyn WarmStore>`: the session's stored request and its language and role per warm (`cache-warm.mjs:207`)
    ));
    let warmer: Arc<mixdog_ai::warmer::Warmer> = mixdog_ai::warmer::Warmer::new(
        Arc::new(mixdog_ai::warmer::process::ProcessWarmDeps {
            now: now_wall,
            timers: mixdog_ai::warmer::process::TokioTimers,
            config: Arc::new(mixdog_core::run_host::warm_ports::ConfigWarm::new(config.clone())),
            sessions: warm_sessions.clone(),
            providers: Arc::new(mixdog_core::run_host::warm_ports::ProvidersWarm::new(
                registry.clone(),
                b.catalog.clone(),
                account_gate.clone(),
                mixdog_ai::warmer::send::deadlines_from_env(|name| (b.env)(name)),
                warm_log.clone(),
            )),
            pricing: Arc::new(mixdog_ai::catalog::pricing::CatalogPricing(b.catalog.clone())),
            ledger: {
                let ledger_source = ledger_source.clone();
                Arc::new(move || (ledger_source.sink())())
            },
            log: warm_log,
        }),
        warm_touches.clone(),
        warm_gaps,
    );
    // The store tells the warmer of every main-loop send (`side-question-store.mjs`): built before it, bound here.
    side_store.bind_warm(Arc::new(mixdog_core::run_host::warm_ports::SessionWarmth::new(warmer.clone(), warm_sessions)));
    Ok(WarmParts { side_store, side_wiring, rotation, account_gate, warm_touches, warmer })
}
