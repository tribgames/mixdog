//! What the report says of the app itself, read from the running core: the extensions and connectors that
//! are on, and the plans of the connected accounts. Nothing here asks a provider anything: a plan and how far its limit is used
//! up are what the app read last.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::effort::EffortSnapshot;
use mixdog_agent::effort::model_key;
use mixdog_ai::accounts::AccountStore;
use mixdog_ai::catalog::account_fingerprint;
use mixdog_ai::effort::EffortAuto;
use mixdog_ai::service::oauth_usage::OAuthUsage;
use mixdog_ai::service::oauth_usage::RouteInfo;
use mixdog_core::run_host::accounting_scope::role_of;
use mixdog_core::run_host::workflow_surface::FeatureProbes;
use mixdog_core_config::config::Config;
use mixdog_core_config::tool_modules::value::builtin_feature_active;
use mixdog_core_config::tool_modules::value::module_enabled;
use mixdog_core_domains::domains::ai_account::admin::same_account;
use mixdog_core_domains::domains::ai_account::collaborators::OAuthProvider;
use mixdog_core_domains::domains::ai_account::usage::LedgerAccess;
use mixdog_ledger::quota::QuotaHistoryOptions;
use mixdog_ledger::quota::get_quota_history;
use mixdog_ledger::quota::quota_reading_at;
use mixdog_ledger::quota::quota_selection;
use mixdog_ledger::share::Route;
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
use super::house::Began;
use super::house::Made;
use super::house::Past;
use super::house::Turn;
use super::report::AccountPlan;
use super::report::PlanRow;
use super::report::Setup;
use crate::compose_domains::EnvReader;

/// A value per percent rests on at least this many requests, as in the app's own quota page.
const MIN_SAMPLES: u64 = 10;
/// A reading of a limit older than this says nothing of the day.
const READING_MS: f64 = 36.0 * 3_600_000.0;
/// So many turns of a session are read at once at the most.
const PORTION: usize = 100;
const LATELY: i64 = 3_600_000;

pub struct HostFacts {
    pub config: Config,
    pub env: EnvReader,
    pub probes: Arc<dyn FeatureProbes>,
    pub accounts: AccountStore,
    pub providers: Vec<Arc<dyn OAuthProvider>>,
    pub usage: Arc<OAuthUsage>,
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

/// The plan's id decides over its name, as a provider may name two plans alike.
fn tier_of(subscription: Id, told: &Value) -> Id {
    let words = [Some(text(told, "planId")), told_plan(told)];
    words.into_iter().flatten().find_map(|word| catalogue::tier(subscription, word)).unwrap_or(catalogue::NO_TIER)
}

/// The plan the last reading of its limits names, as a sign-in may hold an older one, else the one its sign-in does, which may
/// hold the id of the plan as well.
pub(super) fn plan_of(subscription: Id, reading: Option<&Value>, described: &Value) -> Id {
    let other = |reading: &&Value| told_plan(reading).is_some_and(|plan| told_plan(described) != Some(plan));
    tier_of(subscription, reading.filter(other).unwrap_or(described))
}

/// An account that is signed in.
pub(super) struct Connected {
    pub(super) subscription: Id,
    provider: &'static str,
    /// Its id in the app's list of accounts.
    id: String,
    described: Value,
    pub(super) tier: Id,
}

impl Connected {
    /// Tells it from the others, and from another account that is signed in in its place, without a name of either.
    pub(super) fn key(&self) -> String {
        let of = |key: &str| text(&self.described, key);
        account_fingerprint(&[self.provider, &self.id, of("identityId"), of("email"), of("orgId")])
    }
}

/// The accounts that are signed in, of every subscription, each with the plan its sign-in names.
pub(super) async fn signed_in(accounts: &AccountStore, providers: &[Arc<dyn OAuthProvider>]) -> Vec<Connected> {
    let mut connected = Vec::new();
    for subscription in catalogue::subscriptions() {
        for provider in catalogue::signed_in_as(subscription) {
            // An id of earlier builds has no sign-in of its own.
            let Some(own) = providers.iter().find(|own| own.id() == provider) else { continue };
            let mut ids: Vec<String> = accounts.accounts(provider).await.unwrap_or_default().into_iter().map(|account| account.id).collect();
            if ids.is_empty() {
                // A provider with a single sign-in may have no list.
                ids.push("default".to_owned());
            }
            for id in ids {
                let described = own.describe(&id).await;
                if described.get("authenticated") == Some(&Value::Bool(true)) {
                    connected.push(Connected { subscription, provider, id, tier: tier_of(subscription, &described), described });
                }
            }
        }
    }
    connected
}

/// The accounts without those that are signed in under another id of their subscription as well: of these, the first whose plan is
/// known stays.
pub(super) fn each_once(accounts: Vec<Connected>) -> Vec<Connected> {
    let mut once: Vec<Connected> = Vec::new();
    for account in accounts {
        let same = |other: &&mut Connected| {
            other.subscription == account.subscription && other.provider != account.provider && same_account(&other.described, &account.described)
        };
        match once.iter_mut().find(same) {
            Some(other) if other.tier == catalogue::NO_TIER => *other = account,
            Some(_) => {}
            None => once.push(account),
        }
    }
    once
}

/// How far the weekly limit of `history` is used up, and what a percent of it is worth: both of a limit read lately alone, as
/// the last window of a subscription may be months old.
pub(super) fn week_of(history: &Value, now: f64) -> (Option<u32>, Option<f64>) {
    let focus = &history["focus"];
    if !focus["readAt"].as_f64().is_some_and(|at| now - at < READING_MS) {
        return (None, None);
    }
    (focus["usedPct"].as_f64().and_then(percent), worth_of(history))
}

fn percent(used: f64) -> Option<u32> {
    (0.0..=100.0).contains(&used).then(|| used.round() as u32)
}

/// What a percent of the window of `history` is worth.
fn worth_of(history: &Value) -> Option<f64> {
    let summary = &history["summary"];
    let worth = summary["costPerPercent"].as_f64().filter(|_| summary["estimateSamples"].as_u64().is_some_and(|samples| samples >= MIN_SAMPLES));
    worth.map(|usd| (usd * 1000.0).round() / 1000.0).filter(|usd| (0.001..=1000.0).contains(usd))
}

/// When the model's message was done, and the provider and model it is from.
pub(super) type Answer = (i64, String, String);

/// None for a message nobody noted a time of: a part of one that broke off.
fn answer_of(message: &Value) -> Option<Answer> {
    let transcript = message.pointer("/meta/transcript").unwrap_or(&Value::Null);
    let at = message.get("createdAt").or_else(|| transcript.get("at"))?.as_i64()?;
    Some((at, text(transcript, "provider").to_owned(), text(transcript, "modelId").to_owned()))
}

/// Those of the requests `made` during a turn, by time and route, that none of its `count` messages of the model came from: a
/// request of its own is the last one recorded before its message. Of the messages, only those around such others are read.
pub(super) fn others(
    made: &[(i64, i64)],
    routes: &HashMap<i64, Route>,
    until: i64,
    mut count: usize,
    mut read: impl FnMut(usize) -> Option<Answer>,
) -> Vec<(i64, i64)> {
    let mut known = HashMap::new();
    let mut read = |at: usize| known.entry(at).or_insert_with(|| read(at)).clone();
    let mut end = 0;
    while count > 0 {
        if let Some((at, ..)) = read(count - 1).filter(|(at, ..)| *at <= until) {
            end = made.partition_point(|(made, _)| *made <= at);
            break;
        }
        count -= 1;
    }
    let mut others = made[end..].to_vec();
    let mut spans = vec![(0..count, 0..end)];
    while let Some((messages, requests)) = spans.pop() {
        if requests.is_empty() || messages.len() == requests.len() {
            continue;
        }
        // One without a time came before the next that has one.
        let middle = messages.start + messages.len() / 2;
        let first = if messages.len() == 1 { messages.start } else { middle - 1 };
        let Some((at, provider, model)) = (first..count).find_map(&mut read) else { continue };
        if messages.len() == 1 {
            let of = |(_, route): &(i64, i64)| routes.get(route).is_some_and(|route| route.provider == provider && route.model == model);
            let span = &made[requests];
            // Where the route was changed during the turn, the message may name another.
            let own = span.iter().rposition(of).or(span.len().checked_sub(1));
            others.extend(span.iter().enumerate().filter(|(at, _)| Some(*at) != own).map(|(_, other)| *other));
            continue;
        }
        let split = made.partition_point(|(made, _)| *made <= at).clamp(requests.start, requests.end);
        spans.push((messages.start..middle, requests.start..split));
        spans.push((middle..messages.end, split..requests.end));
    }
    others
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

    async fn connected(&self) -> Vec<Connected> {
        let mut accounts = signed_in(&self.accounts, &self.providers).await;
        for account in &mut accounts {
            let route = RouteInfo { provider: account.provider.to_owned(), model: String::new(), account_id: account.id.clone() };
            let reading = self.usage.read_cached(&route, true).await;
            account.tier = plan_of(account.subscription, reading.as_ref(), &account.described);
        }
        each_once(accounts)
    }

    /// The history of a weekly limit of the account: of the window called `anchor`, else of the last one; none, and nothing read,
    /// where it has no such limit.
    async fn window(&self, provider: &str, account: &str, anchor: Option<String>) -> Option<Value> {
        let options = QuotaHistoryOptions {
            provider: Some(provider.to_owned()),
            account: Some(account.to_owned()),
            window: Some("7D".to_owned()),
            anchor,
            meter_providers: self.meter_providers.clone(),
            ..QuotaHistoryOptions::default()
        };
        let (now, own) = ((self.now)(), (provider.to_owned(), account.to_owned()));
        let read = move |conn: &_| {
            let in_use = BTreeMap::new();
            let selection = quota_selection(conn, &options, &in_use)?;
            if !selection.is_some_and(|picked| picked.is_weekly() && (picked.provider, picked.account) == own) {
                return Ok(None);
            }
            get_quota_history(conn, &options, &in_use, now).map(Some)
        };
        let ledger = self.ledger.ledger().await.ok()?;
        ledger.writer.settle_writes().await;
        // Nobody waits for it: `UsageLedger::get_quota_history` reads at the priority of a screen.
        ledger.reader.share(false, read).await.ok()?
    }

    /// How far the weekly limit was used up at each of `times`, the last of which is now, and what a percent of it was worth then.
    async fn weeks(&self, provider: &str, account: &str, times: &[i64]) -> Vec<(Option<u32>, Option<f64>)> {
        let mut weeks = vec![(None, None); times.len()];
        let mut history = self.window(provider, account, None).await;
        let Some(label) = history.as_ref().map(|history| text(&history["selection"], "label").to_owned()) else { return weeks };
        if let (Some(last), Some(history)) = (weeks.last_mut(), &history) {
            *last = week_of(history, (self.now)() as f64);
        }
        let past = times[..times.len().saturating_sub(1)].to_vec();
        let (provider_, account_) = (provider.to_owned(), account.to_owned());
        let read = move |conn: &_| past.iter().map(|at| quota_reading_at(conn, &provider_, &account_, &label, *at)).collect::<Result<Vec<_>, _>>();
        let Some(ledger) = self.ledger.ledger().await.ok() else { return weeks };
        let Ok(readings) = ledger.reader.share(false, read).await else { return weeks };
        let mut open: Vec<usize> = Vec::new();
        for (at, reading) in readings.into_iter().enumerate() {
            if let Some((seen, used)) = reading.filter(|(seen, _)| ((times[at] - seen) as f64) < READING_MS) {
                debug_assert!(seen <= times[at]);
                weeks[at].0 = percent(used);
                open.push(at);
            }
        }
        // From the newest window back to the one the first of them is in.
        while let Some(window) = history {
            let (from, worth) = (window["period"]["fromMs"].as_f64().unwrap_or(f64::MIN), worth_of(&window));
            open.retain(|at| {
                let within = times[*at] as f64 >= from;
                if within {
                    weeks[*at].1 = worth;
                }
                !within
            });
            let Some(before) = window["period"]["previousAnchor"].as_str().filter(|_| !open.is_empty()) else { break };
            history = self.window(provider, account, Some(before.to_owned())).await;
        }
        weeks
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

    async fn plans(&self, known: &[AccountPlan]) -> Vec<AccountPlan> {
        let mut plans = Vec::new();
        for account in self.connected().await {
            let key = account.key();
            // A plan that cannot be read just now is the one that was.
            let same = |tier: Id| account.tier == catalogue::NO_TIER || account.tier == tier;
            if let Some(known) = known.iter().find(|known| known.account == key && same(known.row.tier)) {
                plans.push(known.clone());
                continue;
            }
            let week = self.window(account.provider, &account.id, None).await;
            let (week_pct, usd_per_pct) = week.map(|history| week_of(&history, (self.now)() as f64)).unwrap_or_default();
            plans.push(AccountPlan { account: key, row: PlanRow { provider: account.subscription, tier: account.tier, week_pct, usd_per_pct } });
        }
        plans
    }

    async fn plans_at(&self, times: &[i64]) -> Vec<Vec<AccountPlan>> {
        let mut plans = vec![Vec::new(); times.len()];
        for account in self.connected().await {
            let weeks = self.weeks(account.provider, &account.id, times).await;
            for (plans, (week_pct, usd_per_pct)) in plans.iter_mut().zip(weeks) {
                let row = PlanRow { provider: account.subscription, tier: account.tier, week_pct, usd_per_pct };
                plans.push(AccountPlan { account: account.key(), row });
            }
        }
        plans
    }

    async fn past(&self, session: &str, since: i64, mut made: Made) -> Option<Past> {
        let mut after = uuid::Builder::from_unix_timestamp_millis(since.max(0) as u64, &[0; 10]).into_uuid().to_string();
        let mut past: Option<Past> = None;
        let mut settled = None;
        let mut answers = Vec::new();
        loop {
            let (sessions, id, from) = (self.sessions.clone(), session.to_owned(), after.clone());
            let read = move |lane: &InLane<MaintenanceIo>| sessions.turns_on_lane(lane, &id, &from, PORTION);
            let found = self.lane.submit(&CancellationToken::new(), read).ok()?.await.ok()?.ok()??;
            if past.is_none() {
                let role = role_of(&found.header)?;
                let of = |key: &str| found.header.get(key).and_then(Value::as_str).unwrap_or_default();
                // An agent keeps the route it was made with; the Lead's may have been another then.
                let keeps = of("owner") == "agent" && !EffortAuto::resolve(&found.header, true).is_auto();
                settled = keeps.then(|| (of("provider").to_owned(), model_key(of("model")), of("effort").to_owned()));
                past = Some(Past { role, source: of("sourceType").to_owned(), turns: Vec::new(), others: Vec::new() });
            }
            let read = found.turns.len();
            after = found.turns.last().map(|kept| kept.turn.clone()).unwrap_or_default();
            let past = past.as_mut()?;
            for kept in found.turns {
                // The name of a turn holds the time it was made.
                let Some(at) = uuid::Uuid::parse_str(&kept.turn).ok().and_then(|turn| turn.get_timestamp()) else { continue };
                let (seconds, nanos) = at.to_unix();
                let sent = match EffortSnapshot::from_body(&kept.input) {
                    // The automatic adjustment may have changed the effort at each step, which is not kept in one place.
                    Some(sent) => (!sent.judged).then_some((sent.provider, sent.model, sent.effort)),
                    None => settled.clone(),
                };
                past.turns.push(Began { at: seconds as i64 * 1000 + i64::from(nanos / 1_000_000), turn: kept.turn, sent });
                answers.push((kept.answers, kept.completed));
            }
            if read < PORTION {
                break;
            }
        }
        let mut past = past?;
        made.at.retain(|(_, route)| made.routes.get(route).is_some_and(|route| route.source == past.source));
        let routes = Arc::new(made.routes);
        for (number, (count, completed)) in answers.into_iter().enumerate() {
            let from = made.at.partition_point(|(at, _)| *at < past.turns[number].at);
            let to = past.turns.get(number + 1).map_or(made.at.len(), |next| made.at.partition_point(|(at, _)| *at < next.at));
            let of_turn = made.at.get(from..to).unwrap_or_default();
            let Some((last, _)) = of_turn.last() else { continue };
            // Each message has a request of its own. One that went on until lately may have some that are not among those `made`.
            let over = completed && (number + 1 < past.turns.len() || made.until - last > LATELY);
            if over && of_turn.len() == count {
                continue;
            }
            let (sessions, id, turn) = (self.sessions.clone(), session.to_owned(), past.turns[number].turn.clone());
            let (of_turn, routes, until) = (of_turn.to_vec(), routes.clone(), made.until);
            let read = move |lane: &InLane<MaintenanceIo>| {
                let mut kept = sessions.answers_on_lane(lane, &id, &turn)?;
                Ok::<_, mixdog_store::sqlite::DbError>(others(&of_turn, &routes, until, kept.count(), |at| answer_of(&kept.read(lane, at))))
            };
            past.others.extend(self.lane.submit(&CancellationToken::new(), read).ok()?.await.ok()?.ok()?);
        }
        Some(past)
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
