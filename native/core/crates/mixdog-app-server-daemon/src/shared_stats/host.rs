//! What the report says of the app itself, read from the running core: the extensions that are on, the connectors that
//! are connected, and the plans of the connected accounts. Nothing here asks a provider anything: a plan and how far its limit is used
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
use mixdog_core_session::session::continues_work;
use mixdog_ledger::quota::QuotaHistoryOptions;
use mixdog_ledger::quota::Selection;
use mixdog_ledger::quota::quota_reading_at;
use mixdog_ledger::quota::quota_selection;
use mixdog_ledger::quota::quota_values_by_day;
use mixdog_ledger::share::Route;
use mixdog_mcp::mcp_glue::McpGlue;
use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_store::sqlite::SqliteStore;
use mixdog_store::sqlite::TurnWorked;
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

/// A reading of a limit older than this says nothing of the day.
const READING_MS: i64 = 36 * 3_600_000;
/// So many turns of a session are read at once at the most.
const PORTION: usize = 100;
const LATELY: i64 = 3_600_000;

pub struct HostFacts {
    pub config: Config,
    pub env: EnvReader,
    pub probes: Arc<dyn FeatureProbes>,
    pub mcp: Arc<McpGlue>,
    pub accounts: AccountStore,
    pub providers: Vec<Arc<dyn OAuthProvider>>,
    pub usage: Arc<OAuthUsage>,
    pub ledger: Arc<dyn LedgerAccess>,
    /// Meter provider -> every provider whose turns count against that meter.
    pub meter_providers: BTreeMap<String, Vec<String>>,
    pub sessions: Sessions,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

/// What the sessions tell of the requests that were not counted as they were made.
pub struct Sessions {
    pub store: SqliteStore,
    pub lane: MaintenanceIo,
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

/// How far a weekly limit was used up at `at` by its last `reading`, and what a percent of it was `worth`: both of a limit read
/// lately alone, as the last window of a subscription may be months old.
pub(super) fn week_at(at: i64, reading: Option<(i64, f64)>, worth: Option<f64>) -> (Option<u32>, Option<f64>) {
    let Some((_, used)) = reading.filter(|(seen, _)| at - seen < READING_MS) else { return (None, None) };
    let worth = worth.map(|usd| (usd * 1000.0).round() / 1000.0).filter(|usd| (0.001..=1000.0).contains(usd));
    ((0.0..=100.0).contains(&used).then(|| used.round() as u32), worth)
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
            let asked = model_key(&model);
            let of = |(_, route): &(i64, i64)| {
                routes.get(route).is_some_and(|route| route.provider == provider && catalogue::is_model(&provider, &route.model, &asked))
            };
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

    /// How far the account's weekly limit was used up at the end of each of `days`, or is now, and what a percent of it was worth on
    /// the day; nothing where it has no such limit.
    async fn weeks(&self, provider: &str, account: &str, days: &[(i64, i64)]) -> Vec<(Option<u32>, Option<f64>)> {
        let options = QuotaHistoryOptions {
            provider: Some(provider.to_owned()),
            account: Some(account.to_owned()),
            window: Some("7D".to_owned()),
            ..QuotaHistoryOptions::default()
        };
        let (now, spans, meters) = ((self.now)(), days.to_vec(), self.meter_providers.clone());
        let read = move |conn: &_| {
            let own = |picked: &Selection| Some(&picked.provider) == options.provider.as_ref() && Some(&picked.account) == options.account.as_ref();
            let picked = quota_selection(conn, &options, &BTreeMap::new())?;
            let Some(limit) = picked.filter(|picked| picked.is_weekly() && own(picked)) else { return Ok(None) };
            let values = quota_values_by_day(conn, std::slice::from_ref(&limit), &meters, &spans, now)?;
            let week = |((_, end), worth): (&(i64, i64), Option<f64>)| {
                let at = (end - 1).min(now);
                Ok(week_at(at, quota_reading_at(conn, &limit.provider, &limit.account, &limit.label, at)?, worth))
            };
            spans.iter().zip(values).map(week).collect::<mixdog_ledger::Result<Vec<_>>>().map(Some)
        };
        let weeks = async {
            let ledger = self.ledger.ledger().await.ok()?;
            ledger.writer.settle_writes().await;
            // Nobody waits for it.
            ledger.reader.share(false, read).await.ok()?
        };
        weeks.await.unwrap_or_else(|| vec![(None, None); days.len()])
    }
}

#[async_trait]
impl AppFacts for HostFacts {
    async fn setup(&self) -> Setup {
        let agent = mixdog_core_config::tool_modules::value::adopted_stored_agent(&self.config.agent());
        let up = self.probes.read().await.ok();
        Setup {
            extensions: self.extensions(&agent, up.is_some_and(|up| up.browser), up.is_some_and(|up| up.computer)),
            connectors: self.mcp.usable_connectors().await.into_iter().filter_map(catalogue::connector).collect(),
        }
    }

    async fn plans(&self, known: &[AccountPlan], day: (i64, i64)) -> Vec<AccountPlan> {
        let mut plans = Vec::new();
        for account in self.connected().await {
            let key = account.key();
            // A plan that cannot be read just now is the one that was.
            let same = |tier: Id| account.tier == catalogue::NO_TIER || account.tier == tier;
            if let Some(known) = known.iter().find(|known| known.account == key && same(known.row.tier)) {
                plans.push(known.clone());
                continue;
            }
            let (week_pct, usd_per_pct) = self.weeks(account.provider, &account.id, &[day]).await[0];
            plans.push(AccountPlan { account: key, row: PlanRow { provider: account.subscription, tier: account.tier, week_pct, usd_per_pct } });
        }
        plans
    }

    async fn plans_at(&self, days: &[(i64, i64)]) -> Vec<Vec<AccountPlan>> {
        let mut plans = vec![Vec::new(); days.len()];
        for account in self.connected().await {
            let weeks = self.weeks(account.provider, &account.id, days).await;
            for (plans, (week_pct, usd_per_pct)) in plans.iter_mut().zip(weeks) {
                let row = PlanRow { provider: account.subscription, tier: account.tier, week_pct, usd_per_pct };
                plans.push(AccountPlan { account: account.key(), row });
            }
        }
        plans
    }

    async fn past(&self, session: &str, since: i64, made: Made) -> Option<Past> {
        self.sessions.past(session, since, made).await
    }

    async fn turn(&self, session: &str, checkpoint: &str) -> Option<Turn> {
        self.sessions.turn(session, checkpoint).await
    }
}

impl Sessions {
    /// How a completed turn came to its end, where that is kept; the outer is none where nothing can be read now.
    async fn worked(&self, session: &str, turn: &str) -> Option<Option<TurnWorked>> {
        let (sessions, session, turn) = (self.store.clone(), session.to_owned(), turn.to_owned());
        let read = move |lane: &InLane<MaintenanceIo>| sessions.turn_worked_on_lane(lane, &session, &turn);
        self.lane.submit(&CancellationToken::new(), read).ok()?.await.ok()?.ok()
    }

    pub(super) async fn past(&self, session: &str, since: i64, mut made: Made) -> Option<Past> {
        let mut after = uuid::Builder::from_unix_timestamp_millis(since.max(0) as u64, &[0; 10]).into_uuid().to_string();
        // The last turn somebody asked for.
        let mut asked: Option<String> = None;
        let mut past: Option<Past> = None;
        let mut settled = None;
        let mut answers = Vec::new();
        loop {
            let (sessions, id, from) = (self.store.clone(), session.to_owned(), after.clone());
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
            let mut more = found.turns.len() == PORTION;
            after = found.turns.last().map(|kept| kept.turn.clone()).unwrap_or_default();
            let past = past.as_mut()?;
            for kept in found.turns {
                // The name of a turn holds the time it was made.
                let Some(at) = uuid::Uuid::parse_str(&kept.turn).ok().and_then(|turn| turn.get_timestamp()) else { continue };
                let (seconds, nanos) = at.to_unix();
                let at = seconds as i64 * 1000 + i64::from(nanos / 1_000_000);
                if at > made.until {
                    more = false;
                    break;
                }
                let of = continues_work(&kept.input).then(|| asked.clone().unwrap_or_else(|| kept.turn.clone()));
                if of.is_none() {
                    asked = Some(kept.turn.clone());
                }
                let sent = match EffortSnapshot::from_body(&kept.input) {
                    // The automatic adjustment may have changed the effort at each step, which is not kept in one place.
                    Some(sent) => (!sent.judged).then_some((sent.provider, sent.model, sent.effort)),
                    None => settled.clone(),
                };
                let ended = if kept.completed { self.worked(session, &kept.turn).await? } else { None };
                past.turns.push(Began { at, turn: kept.turn, of, sent, ended });
                answers.push((kept.answers, kept.completed));
            }
            if !more {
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
            let (sessions, id, turn) = (self.store.clone(), session.to_owned(), past.turns[number].turn.clone());
            let (of_turn, routes, until) = (of_turn.to_vec(), routes.clone(), made.until);
            let read = move |lane: &InLane<MaintenanceIo>| {
                let mut kept = sessions.answers_on_lane(lane, &id, &turn)?;
                Ok::<_, mixdog_store::sqlite::DbError>(others(&of_turn, &routes, until, kept.count(), |at| answer_of(&kept.read(lane, at))))
            };
            past.others.extend(self.lane.submit(&CancellationToken::new(), read).ok()?.await.ok()?.ok()?);
        }
        Some(past)
    }

    pub(super) async fn turn(&self, session: &str, checkpoint: &str) -> Option<Turn> {
        let (sessions, session, checkpoint) = (self.store.clone(), session.to_owned(), checkpoint.to_owned());
        let read = move |lane: &InLane<MaintenanceIo>| sessions.turn_input_on_lane(lane, &session, &checkpoint);
        let input = self.lane.submit(&CancellationToken::new(), read).ok()?.await.ok()?.ok()??;
        // The automatic adjustment may have changed the effort at each step of the turn, which its input does not tell.
        let sent = EffortSnapshot::from_body(&input.body).filter(|sent| !sent.judged)?;
        let at = input.body.pointer("/meta/transcript/at")?.as_i64()?;
        Some(Turn { at, turn: input.turn, role: role_of(&input.header)?, provider: sent.provider, model: sent.model, effort: sent.effort })
    }
}
