//! What the report says of the app itself, read from the running core: the extensions and connectors that
//! are on, and the plans of the subscriptions used. Nothing here asks a provider anything: a plan and how far its limit is used
//! up are what the app read last.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::effort::EffortSnapshot;
use mixdog_ai::accounts::AccountStore;
use mixdog_core::run_host::accounting_scope::role_of;
use mixdog_core::run_host::workflow_surface::FeatureProbes;
use mixdog_core_config::config::Config;
use mixdog_core_config::tool_modules::value::builtin_feature_active;
use mixdog_core_config::tool_modules::value::module_enabled;
use mixdog_core_domains::domains::ai_account::collaborators::OAuthProvider;
use mixdog_core_domains::domains::ai_account::usage::LedgerAccess;
use mixdog_core_domains::domains::ai_account::usage::dashboard::UsageSources;
use mixdog_ledger::quota::QuotaHistoryOptions;
use mixdog_ledger::quota::get_quota_history;
use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_store::sqlite::SqliteStore;
use serde_json::Map;
use serde_json::Value;

use super::catalogue;
use super::catalogue::Id;
use super::house::AppFacts;
use super::house::Turn;
use super::report::PlanRow;
use super::report::Setup;
use crate::compose_domains::EnvReader;

/// A value per percent rests on at least this many requests, as in the app's own quota page.
const MIN_SAMPLES: u64 = 10;
/// A reading of a limit older than this says nothing of the day.
const READING_MS: f64 = 36.0 * 3_600_000.0;

pub struct HostFacts {
    pub config: Config,
    pub env: EnvReader,
    pub probes: Arc<dyn FeatureProbes>,
    pub accounts: AccountStore,
    pub providers: Vec<Arc<dyn OAuthProvider>>,
    pub usage: Arc<dyn UsageSources>,
    pub ledger: Arc<dyn LedgerAccess>,
    /// Meter provider -> every provider whose turns count against that meter.
    pub meter_providers: BTreeMap<String, Vec<String>>,
    pub sessions: SqliteStore,
    pub lane: MaintenanceIo,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The plan as a signed-in account or a reading of its limits names it.
fn told_plan(value: &Value) -> Option<&str> {
    let mut plans = ["plan", "planType", "tier"].into_iter().filter_map(|key| value.get(key));
    plans.find_map(|plan| plan.as_str().or_else(|| plan.get("name")?.as_str()))
}

/// How far the weekly limit of `history` is used up, and what a percent of it is worth: both of a limit read lately alone, as
/// the last window of a subscription may be months old.
pub(super) fn week_of(history: &Value, now: f64) -> (Option<u32>, Option<f64>) {
    let (focus, summary) = (&history["focus"], &history["summary"]);
    if !focus["readAt"].as_f64().is_some_and(|at| now - at < READING_MS) {
        return (None, None);
    }
    let week = focus["usedPct"].as_f64().filter(|used| (0.0..=100.0).contains(used)).map(|used| used.round() as u32);
    let worth = summary["costPerPercent"].as_f64().filter(|_| summary["estimateSamples"].as_u64().is_some_and(|samples| samples >= MIN_SAMPLES));
    (week, worth.map(|usd| (usd * 1000.0).round() / 1000.0).filter(|usd| (0.001..=1000.0).contains(usd)))
}

impl HostFacts {
    fn extensions(&self, agent: &Map<String, Value>, browser: bool, computer: bool) -> BTreeSet<Id> {
        let env = |name: &str| (self.env)(name);
        // Where the built-in judge cannot run, the switch is not offered.
        let onnx = mixdog_services::tool_state::onnx_runtime_supported();
        let mut on: BTreeSet<Id> = ["git", "memory", "office", "media", "tidy", "localProvider", "autoEffort"]
            .into_iter()
            .filter(|id| builtin_feature_active(agent, id, &env, onnx))
            .filter_map(catalogue::extension)
            .collect();
        let voice = self.config.get("voice").is_some_and(|voice| voice.get("enabled") == Some(&Value::Bool(true)));
        for (id, is_on) in [("browser", browser), ("computer", computer), ("visualize", module_enabled(agent, "visualize")), ("voice", voice)] {
            on.extend(catalogue::extension(id).filter(|_| is_on));
        }
        on
    }

    async fn plan(&self, subscription: Id, known: &[PlanRow]) -> Option<PlanRow> {
        for provider in catalogue::signed_in_as(subscription) {
            let account =
                self.accounts.pool(provider).await.ok().and_then(|pool| pool.selected_id).filter(|id| !id.is_empty()).unwrap_or_else(|| "default".to_owned());
            let described = match self.providers.iter().find(|own| own.id() == provider) {
                Some(own) => own.describe(&account).await,
                None => Value::Null,
            };
            let tier = |value: &Value| told_plan(value).and_then(|told| catalogue::tier(subscription, told));
            let tier = match tier(&described) {
                Some(tier) => Some(tier),
                None => self.usage.cached_oauth(provider, true).await.as_ref().and_then(tier),
            };
            if let Some(tier) = tier {
                if let Some(known) = known.iter().find(|row| row.provider == subscription && row.tier == tier) {
                    return Some(known.clone());
                }
                let (week_pct, usd_per_pct) = self.week(provider, account).await.unwrap_or_default();
                return Some(PlanRow { provider: subscription, tier, week_pct, usd_per_pct });
            }
        }
        None
    }

    /// [`week_of`] the account.
    async fn week(&self, provider: &str, account: String) -> Option<(Option<u32>, Option<f64>)> {
        let options = QuotaHistoryOptions {
            provider: Some(provider.to_owned()),
            account: Some(account.clone()),
            window: Some("7D".to_owned()),
            meter_providers: self.meter_providers.clone(),
            ..QuotaHistoryOptions::default()
        };
        let now = (self.now)();
        let ledger = self.ledger.ledger().await.ok()?;
        ledger.writer.settle_writes().await;
        // Nobody waits for it: `UsageLedger::get_quota_history` reads at the priority of a screen.
        let history = ledger.reader.share(false, move |conn| get_quota_history(conn, &options, &BTreeMap::new(), now)).await.ok()?;
        let selection = &history["selection"];
        if text(selection, "provider") != provider || text(selection, "account") != account || !matches!(text(selection, "label"), "7D" | "W") {
            return None;
        }
        Some(week_of(&history, now as f64))
    }
}

#[async_trait]
impl AppFacts for HostFacts {
    async fn setup(&self) -> Setup {
        let agent = mixdog_core_config::tool_modules::value::adopted_stored_agent(&self.config.agent());
        let up = self.probes.read().await.ok();
        let connectors = agent.get("mcpServers").and_then(Value::as_object).into_iter().flatten();
        Setup {
            extensions: self.extensions(&agent, up.is_some_and(|up| up.browser), up.is_some_and(|up| up.computer)),
            connectors: connectors
                .filter(|(_, server)| server.get("enabled") != Some(&Value::Bool(false)))
                .filter_map(|(_, server)| catalogue::connector(text(server, "connector")))
                .collect(),
        }
    }

    async fn plans(&self, used: &[Id], known: &[PlanRow]) -> Vec<PlanRow> {
        let mut plans = Vec::new();
        for subscription in used {
            plans.extend(self.plan(*subscription, known).await);
        }
        plans
    }

    async fn turn(&self, session: &str, checkpoint: &str) -> Option<Turn> {
        let (sessions, session, checkpoint) = (self.sessions.clone(), session.to_owned(), checkpoint.to_owned());
        let read = move |lane: &InLane<MaintenanceIo>| sessions.turn_input_on_lane(lane, &session, &checkpoint);
        let input = self.lane.submit(&CancellationToken::new(), read).ok()?.await.ok()?.ok()??;
        // The automatic adjustment may have changed the effort at each step of the turn, which its input does not tell.
        let sent = EffortSnapshot::from_body(&input.body).filter(|sent| !sent.judged)?;
        let at = input.body.pointer("/meta/transcript/at")?.as_i64()?;
        Some(Turn { at, role: role_of(&input.header)?, provider: sent.provider, model: sent.model, effort: sent.effort })
    }
}
