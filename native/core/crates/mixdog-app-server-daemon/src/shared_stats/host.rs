//! What the report says of the app itself, read from the running core: the extensions that are on, the connectors that
//! are connected, and the plans of the connected accounts. A plan and how far its limit is used up are what the app read last; a
//! provider is asked only for an account whose plan is not known ([`HostFacts::asked`]), and never while a turn waits.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::path::PathBuf;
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
use mixdog_core::run_host::prompt_rebuild::ISOLATED_SOURCE_CWD;
use mixdog_core::run_host::workflow_surface::FeatureFacts;
use mixdog_core::run_host::workflow_surface::FeatureProbes;
use mixdog_core::run_host::workflow_surface::denials::feature_disallowed_tools;
use mixdog_core_config::config::Config;
use mixdog_core_config::tool_modules::value::Env;
use mixdog_core_config::tool_modules::value::builtin_feature_active;
use mixdog_core_domains::domains::ai_account::admin::same_account;
use mixdog_core_domains::domains::ai_account::collaborators::OAuthProvider;
use mixdog_core_domains::domains::ai_account::usage::LedgerAccess;
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::continues_work;
use mixdog_ledger::quota::FABLE_LABEL;
use mixdog_ledger::quota::QuotaHistoryOptions;
use mixdog_ledger::quota::Selection;
use mixdog_ledger::quota::Shared;
use mixdog_ledger::quota::Worth;
use mixdog_ledger::quota::quota_moved_at;
use mixdog_ledger::quota::quota_reading_at;
use mixdog_ledger::quota::quota_selection;
use mixdog_ledger::quota::quota_values_by_day;
use mixdog_ledger::share::Route;
use mixdog_mcp::connector_accounts::split_mcp_tool_name;
use mixdog_mcp::connectors::connector;
use mixdog_mcp::connectors::group_id;
use mixdog_mcp::mcp_glue::McpGlue;
use mixdog_protocol::ThreadId;
use mixdog_protocol::tool_visibility::call_display_identity;
use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_store::sqlite::DbError;
use mixdog_store::sqlite::SessionLog;
use mixdog_store::sqlite::SessionTurns;
use mixdog_store::sqlite::SqliteStore;
use mixdog_store::sqlite::TurnKept;
use serde_json::Map;
use serde_json::Value;

use super::catalogue;
use super::catalogue::Id;
use super::code::Copied;
use super::house::AppFacts;
use super::house::Began;
use super::house::Connection;
use super::house::Known;
use super::house::Made;
use super::house::Past;
use super::house::Turn;
use super::report::AccountPlan;
use super::report::PlanRow;
use super::report::Setup;
use super::report::began_at;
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
    pub directory: Arc<SessionDirectory>,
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

/// The plan's id, which decides over its name, as a provider may name two plans alike; and the name.
fn plan_words(told: &Value) -> impl Iterator<Item = &str> {
    [Some(text(told, "planId")), told_plan(told)].into_iter().flatten()
}

fn tier_of(subscription: Id, told: &Value) -> Id {
    plan_words(told).find_map(|word| catalogue::tier(subscription, word)).unwrap_or(catalogue::NO_TIER)
}

/// The last reading of its limits where that names a plan, as a sign-in may hold an older one, else its sign-in, which may hold the
/// id of the plan as well.
fn plan_told<'a>(reading: Option<&'a Value>, described: &'a Value) -> &'a Value {
    let other = |reading: &&Value| told_plan(reading).is_some_and(|plan| told_plan(described) != Some(plan));
    reading.filter(other).unwrap_or(described)
}

pub(super) fn plan_of(subscription: Id, reading: Option<&Value>, described: &Value) -> Id {
    tier_of(subscription, plan_told(reading, described))
}

/// An account that is signed in.
pub(super) struct Connected {
    pub(super) subscription: Id,
    provider: &'static str,
    /// Its id in the app's list of accounts.
    id: String,
    described: Value,
    pub(super) tier: Id,
    /// The words its plan was told by.
    pub(super) told: Vec<String>,
    /// The provider and id of its other sign-ins.
    also: Vec<(&'static str, String)>,
}

impl Connected {
    fn take_plan(&mut self, reading: Option<&Value>) {
        self.tier = plan_of(self.subscription, reading, &self.described);
        self.told = plan_words(plan_told(reading, &self.described)).map(str::to_owned).collect();
    }

    /// Tells it from the others, and from another account that is signed in in its place, without a name of either.
    pub(super) fn key(&self) -> String {
        let of = |key: &str| text(&self.described, key);
        account_fingerprint(&[self.provider, &self.id, of("identityId"), of("email"), of("orgId")])
    }

    /// It by each of its sign-ins.
    pub(super) fn sign_ins(&self) -> SignIns {
        std::iter::once((self.provider.to_owned(), self.id.clone()))
            .chain(self.also.iter().map(|(provider, id)| ((*provider).to_owned(), id.clone())))
            .collect()
    }
}

/// The provider and id of each sign-in of an account, as its limits and requests are recorded under them.
pub(super) type SignIns = Vec<(String, String)>;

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
                    let mut account = Connected { subscription, provider, id, tier: catalogue::NO_TIER, told: Vec::new(), described, also: Vec::new() };
                    account.take_plan(None);
                    connected.push(account);
                }
            }
        }
    }
    connected
}

/// The accounts without those that are signed in under another id of their subscription as well: of these, the first with a paid plan
/// stays, as a sign-in may hold the plan of the day it was made, else the first whose plan is known.
pub(super) fn each_once(accounts: Vec<Connected>) -> Vec<Connected> {
    let known = |tier: Id| (tier != catalogue::NO_TIER, tier != catalogue::FREE);
    let mut once: Vec<Connected> = Vec::new();
    for mut account in accounts {
        let same = |other: &&mut Connected| {
            other.subscription == account.subscription && other.provider != account.provider && same_account(&other.described, &account.described)
        };
        match once.iter_mut().find(same) {
            Some(other) => {
                if known(other.tier) < known(account.tier) {
                    std::mem::swap(other, &mut account);
                }
                other.also.push((account.provider, account.id));
                other.also.append(&mut account.also);
                other.told.append(&mut account.told);
            }
            None => once.push(account),
        }
    }
    once
}

/// Says in the PC's log by which unlisted words the plans of the accounts that have none were told. How many were said now.
pub(super) fn log_unlisted(accounts: &[Connected]) -> usize {
    let unnamed = accounts.iter().filter(|account| account.tier == catalogue::NO_TIER);
    unnamed.flat_map(|account| account.told.iter().map(|word| (account.subscription, word))).filter(|(of, word)| catalogue::log_unlisted(*of, word)).count()
}

/// How far a weekly limit was used up, and what a percent of it was worth.
type Week = (Option<u32>, Worth);

/// How far a weekly limit was used up at `at` by its last `reading`, and what a percent of it was `worth`: both of a limit read
/// lately alone, as the last window of a subscription may be months old. Fable's is `fable`.
pub(super) fn week_at(at: i64, reading: Option<(i64, Option<f64>)>, fable: Option<(i64, Option<f64>)>, worth: Worth) -> Week {
    let lately = |(seen, _): &(i64, Option<f64>)| at - seen < READING_MS;
    let Some((_, used)) = reading.filter(lately) else { return (None, Worth::default()) };
    let told = |usd: Option<f64>| usd.map(|usd| (usd * 1000.0).round() / 1000.0).filter(|usd| (0.001..=1000.0).contains(usd));
    let worth = Worth { usd: told(worth.usd), fable_usd: told(worth.fable_usd).filter(|_| fable.is_some_and(|fable| lately(&fable))) };
    (used.filter(|used| (0.0..=100.0).contains(used)).map(|used| used.round() as u32), worth)
}

/// How far the weekly limit of each of the `accounts` of a plan was used up at the end of each of `days`, or is `now`, by whichever
/// sign-in it was read last, and what a percent of it was worth on the day; nothing where it has no such limit. The worth rests on all
/// of them: an account that was not used on a day says nothing of that day. `meters` is [`HostFacts::meter_providers`]. What was
/// `measured` for each account on a single day, and when, stands while none of their limits has moved since: the worth rests on
/// moves. With each week comes the worth as it was measured, told or not.
pub(super) fn weeks_of(
    conn: &Connection,
    accounts: &[SignIns],
    meters: &BTreeMap<String, Vec<String>>,
    days: &[(i64, i64)],
    now: i64,
    measured: Option<(Vec<Worth>, i64)>,
) -> mixdog_ledger::Result<Vec<Vec<(Week, Worth)>>> {
    let limit_of = |(provider, account): &(String, String)| -> mixdog_ledger::Result<Option<Selection>> {
        let options = QuotaHistoryOptions {
            provider: Some(provider.clone()),
            account: Some(account.clone()),
            window: Some("7D".to_owned()),
            ..QuotaHistoryOptions::default()
        };
        let picked = quota_selection(conn, &options, &BTreeMap::new())?;
        Ok(picked.filter(|picked| picked.is_weekly() && picked.provider == *provider && picked.account == *account))
    };
    let reading_of = |limit: &Selection, label: &str, at: i64| quota_reading_at(conn, &limit.provider, &limit.account, label, at);
    let reading = |limit: &Selection, at: i64| reading_of(limit, &limit.label, at);
    // Of each account, the one read last first.
    let mut limits: Vec<Vec<Selection>> = Vec::new();
    for sign_ins in accounts {
        let mut read = Vec::new();
        for sign_in in sign_ins {
            if let Some(limit) = limit_of(sign_in)? {
                read.push((reading(&limit, now)?.map(|(seen, _)| seen), limit));
            }
        }
        read.sort_by_key(|(seen, _)| std::cmp::Reverse(*seen));
        limits.push(read.into_iter().map(|(_, limit)| limit).collect());
    }
    let shared = |(sign_ins, limits): (&SignIns, &Vec<Selection>)| {
        let limit = limits.first()?.clone();
        let others = sign_ins.iter().map(|(provider, account)| Selection { provider: provider.clone(), account: account.clone(), label: limit.label.clone() });
        Some(Shared { others: others.filter(|other| *other != limit).collect(), limit })
    };
    let shared: Vec<Shared> = accounts.iter().zip(&limits).filter_map(shared).collect();
    let moved = |since: i64| -> mixdog_ledger::Result<bool> {
        for limit in limits.iter().flatten() {
            for label in [limit.label.as_str(), FABLE_LABEL] {
                if quota_moved_at(conn, &limit.provider, &limit.account, label)?.is_some_and(|at| at > since) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    };
    let values: Vec<Vec<Worth>> = match measured {
        Some((measured, at)) if !moved(at)? => measured.into_iter().map(|worth| vec![worth]).collect(),
        _ => vec![quota_values_by_day(conn, &shared, meters, days, now)?; limits.len()],
    };
    let week = |limits: &[Selection], (_, end): (i64, i64), worth: Worth| -> mixdog_ledger::Result<_> {
        let at = (end - 1).min(now);
        let last = |label: Option<&str>| -> mixdog_ledger::Result<_> {
            let read = limits.iter().map(|limit| reading_of(limit, label.unwrap_or(&limit.label), at)).collect::<mixdog_ledger::Result<Vec<_>>>()?;
            Ok(read.into_iter().flatten().max_by_key(|(seen, _)| *seen))
        };
        Ok((week_at(at, last(None)?, last(Some(FABLE_LABEL))?, worth), worth))
    };
    limits.iter().zip(&values).map(|(limits, values)| days.iter().zip(values).map(|(day, worth)| week(limits, *day, *worth)).collect()).collect()
}

/// The plans of the `accounts` on each of `days`, by the `ledger`; what is `known` is of a single one. Where the ledger cannot be
/// read they are as they are known, and measured anew the next time.
pub(super) async fn plans_of(
    ledger: &dyn LedgerAccess,
    meters: &BTreeMap<String, Vec<String>>,
    now: i64,
    accounts: Vec<Connected>,
    days: &[(i64, i64)],
    known: &Known,
) -> Vec<Vec<AccountPlan>> {
    let mut by_plan: Vec<Vec<Connected>> = Vec::new();
    for account in accounts {
        let plan = (account.subscription, account.tier);
        let same = |of: &&mut Vec<Connected>| account.tier != catalogue::NO_TIER && (of[0].subscription, of[0].tier) == plan;
        match by_plan.iter_mut().find(same) {
            Some(of) => of.push(account),
            None => by_plan.push(vec![account]),
        }
    }
    let mut plans = vec![Vec::new(); days.len()];
    for of in by_plan {
        let stood = |account: &Connected| known.of(&account.key()).filter(|known| known.row.tier == account.tier);
        let measured = of.iter().map(|account| stood(account)?.worth).collect::<Option<Vec<_>>>().map(|worths| (worths, known.at));
        let (sign_ins, meters, spans): (Vec<SignIns>, _, _) = (of.iter().map(Connected::sign_ins).collect(), meters.clone(), days.to_vec());
        let read = async {
            let ledger = ledger.ledger().await.ok()?;
            ledger.writer.settle_writes().await;
            // Nobody waits for it.
            ledger.reader.share(false, move |conn| weeks_of(conn, &sign_ins, &meters, &spans, now, measured)).await.ok()
        };
        let weeks = read.await;
        for (at, account) in of.iter().enumerate() {
            let plan = |(week_pct, told): Week, worth: Option<Worth>| {
                let (provider, tier, usd_per_pct, fable_usd_per_pct) = (account.subscription, account.tier, told.usd, told.fable_usd);
                AccountPlan { account: account.key(), row: PlanRow { provider, tier, week_pct, usd_per_pct, fable_usd_per_pct }, worth }
            };
            for (day, plans) in plans.iter_mut().enumerate() {
                plans.push(match &weeks {
                    Some(weeks) => plan(weeks[at][day].0, Some(weeks[at][day].1)),
                    None => stood(account).map_or_else(|| plan(Week::default(), None), |known| AccountPlan { worth: None, ..known.clone() }),
                });
            }
        }
    }
    plans
}

/// The extensions that are on: those the app gives its agents a tool of, by the settings of the `agent` section and the `facts` of the
/// machine, and those without a tool that are switched on.
pub(super) fn extensions(agent: &Map<String, Value>, voice: bool, facts: &FeatureFacts, env: Env<'_>) -> BTreeSet<Id> {
    let denied = feature_disallowed_tools(agent, facts, env);
    let given = mixdog_rt::uses::TOOLS.iter().filter(|(tool, _)| !denied.iter().any(|denied| denied == tool)).map(|(_, extension)| *extension);
    // Where the built-in judge cannot run, the switch is not offered.
    let onnx = mixdog_services::tool_state::onnx_runtime_supported();
    let switched = ["localProvider", "autoEffort"].into_iter().filter(|id| builtin_feature_active(agent, id, env, onnx));
    given.chain(switched).chain(voice.then_some("voice")).filter_map(catalogue::extension).collect()
}

/// When the model's message was done, and the provider and model it is from.
pub(super) type Answer = (i64, String, String);

/// None for a message nobody noted a time of: a part of one that broke off.
fn answer_of(message: &Value) -> Option<Answer> {
    let transcript = message.pointer("/meta/transcript").unwrap_or(&Value::Null);
    let at = message.get("createdAt").or_else(|| transcript.get("at"))?.as_i64()?;
    Some((at, text(transcript, "provider").to_owned(), text(transcript, "modelId").to_owned()))
}

/// The extensions and connectors the tool calls of a `message` of the model are of, as [`mixdog_rt::uses`] notes them when they run.
pub(super) fn used_in(message: &Value) -> Vec<&'static str> {
    let calls = message.get("toolCalls").and_then(Value::as_array).into_iter().flatten();
    let of = |call: &Value| {
        let (name, _) = call_display_identity(text(call, "name"), call.get("arguments"));
        match split_mcp_tool_name(&name) {
            Some((server, _)) => connector(&group_id(&server)).map(|connector| connector.id),
            None => mixdog_rt::uses::extension_of(&name),
        }
    };
    calls.filter_map(of).collect()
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
    async fn connected(&self) -> Vec<Connected> {
        let mut accounts = signed_in(&self.accounts, &self.providers).await;
        for account in &mut accounts {
            let route = RouteInfo { provider: account.provider.to_owned(), model: String::new(), account_id: account.id.clone() };
            let reading = self.usage.read_cached(&route, true).await;
            account.take_plan(reading.as_ref());
        }
        each_once(accounts)
    }

    /// The accounts, those whose plan is not known with what their provider tells of it now.
    async fn asked(&self) -> Vec<Connected> {
        let mut accounts = self.connected().await;
        for account in accounts.iter_mut().filter(|account| account.tier == catalogue::NO_TIER) {
            let route = RouteInfo { provider: account.provider.to_owned(), model: String::new(), account_id: account.id.clone() };
            let reading = self.usage.reading_with_plan(&route).await;
            account.take_plan(reading.as_ref());
        }
        log_unlisted(&accounts);
        accounts
    }

    async fn plans_of(&self, accounts: Vec<Connected>, days: &[(i64, i64)], known: &Known) -> Vec<Vec<AccountPlan>> {
        plans_of(&*self.ledger, &self.meter_providers, (self.now)(), accounts, days, known).await
    }
}

#[async_trait]
impl AppFacts for HostFacts {
    async fn setup(&self) -> Option<Setup> {
        let agent = mixdog_core_config::tool_modules::value::adopted_stored_agent(&self.config.agent());
        let facts = self.probes.read().await.ok()?;
        let voice = self.config.get("voice").is_some_and(|voice| voice.get("enabled") == Some(&Value::Bool(true)));
        Some(Setup {
            extensions: extensions(&agent, voice, &facts, &*self.env),
            connectors: self.mcp.usable_connectors().await.into_iter().filter_map(catalogue::connector).collect(),
        })
    }

    async fn plans(&self, known: &Known, day: (i64, i64)) -> Vec<AccountPlan> {
        let mut accounts = self.connected().await;
        // A plan that cannot be read just now is the one that was.
        for account in accounts.iter_mut().filter(|account| account.tier == catalogue::NO_TIER) {
            account.tier = known.of(&account.key()).map_or(account.tier, |known| known.row.tier);
        }
        self.plans_of(accounts, &[day], known).await.remove(0)
    }

    async fn plans_at(&self, days: &[(i64, i64)]) -> Vec<Vec<AccountPlan>> {
        self.plans_of(self.asked().await, days, &Known::default()).await
    }

    async fn named(&self) -> BTreeSet<String> {
        self.connected().await.iter().filter(|account| account.tier != catalogue::NO_TIER).map(Connected::key).collect()
    }

    async fn past(&self, session: &str, from: (i64, i64), made: Made) -> Option<Past> {
        self.sessions.past(session, from, made).await
    }

    async fn turn(&self, session: &str, checkpoint: &str) -> Option<Turn> {
        self.sessions.turn(session, checkpoint).await
    }

    async fn copied(&self, session: &str) -> Option<Copied> {
        const FIELDS: [&str; 2] = ["isolatedWorktreeRoot", ISOLATED_SOURCE_CWD];
        let header = self.directory.stored_fields(&ThreadId::from(session), &FIELDS).await?;
        let [top, of] = FIELDS.map(|key| header.get(key).and_then(Value::as_str).map(PathBuf::from));
        Some(Copied { top: top?, of: of? })
    }
}

/// The turns of a session as they are read, a portion after another.
struct Turns {
    begin: i64,
    /// The names of the last one that was read and of the first that is not.
    after: String,
    until: String,
    /// The last one somebody asked for.
    asked: Option<String>,
    past: Past,
    /// Of each how many messages the model wrote in it, and whether it came to its end.
    answers: Vec<(usize, bool)>,
}

impl Turns {
    /// Reads the next portion and tells whether there may be more; none for nobody's work.
    fn read(&mut self, log: &mut SessionLog) -> Result<Option<bool>, DbError> {
        let Some(SessionTurns { header, turns }) = log.turns((&self.after, &self.until), PORTION)? else { return Ok(None) };
        let Some(role) = role_of(&header) else { return Ok(None) };
        let of = |key: &str| header.get(key).and_then(Value::as_str).unwrap_or_default();
        // An agent keeps the route it was made with; the Lead's may have been another then.
        let keeps = of("owner") == "agent" && !EffortAuto::resolve(&header, true).is_auto();
        let settled = keeps.then(|| (of("provider").to_owned(), model_key(of("model")), of("effort").to_owned()));
        (self.past.role, self.past.source) = (role, of("sourceType").to_owned());
        let more = turns.len() == PORTION;
        if let Some(last) = turns.last() {
            self.after.clone_from(&last.turn);
        }
        let mut turns: Vec<(i64, TurnKept)> = turns.into_iter().filter_map(|kept| Some((began_at(&kept.turn)?, kept))).collect();
        // Of those that were over by then one of the next may go on with the last that somebody asked for.
        let over = turns.partition_point(|(at, _)| *at < self.begin).saturating_sub(1);
        let asked = turns.drain(..over).rfind(|(_, kept)| !continues_work(&log.read(kept.input)));
        self.asked = asked.map(|(_, kept)| kept.turn).or(self.asked.take());
        for (at, kept) in turns {
            let input = log.read(kept.input);
            let of = continues_work(&input).then(|| self.asked.clone().unwrap_or_else(|| kept.turn.clone()));
            if of.is_none() {
                self.asked = Some(kept.turn.clone());
            }
            let sent = match EffortSnapshot::from_body(&input) {
                // The automatic adjustment may have changed the effort at each step, which is not kept in one place.
                Some(sent) => (!sent.judged).then_some((sent.provider, sent.model, sent.effort)),
                None => settled.clone(),
            };
            let ended = if kept.completed { log.worked(&kept.turn)? } else { None };
            self.past.turns.push(Began { at, turn: kept.turn, of, sent, ended, used: Vec::new() });
            self.answers.push((kept.answers, kept.completed));
        }
        Ok(Some(more))
    }
}

impl Sessions {
    /// What `job` reads of the log of `session`; none where nothing can be read now.
    async fn read<T: Send + 'static>(&self, session: &str, job: impl FnOnce(&mut SessionLog) -> Result<T, DbError> + Send + 'static) -> Option<T> {
        let (store, session) = (self.store.clone(), session.to_owned());
        let read = move |lane: &InLane<MaintenanceIo>| job(&mut store.log_on_lane(lane, &session));
        self.lane.submit(&CancellationToken::new(), read).ok()?.await.ok()?.ok()
    }

    pub(super) async fn past(&self, session: &str, (since, begin): (i64, i64), mut made: Made) -> Option<Past> {
        let first_at = |at: i64| uuid::Builder::from_unix_timestamp_millis(at.max(0) as u64, &[0; 10]).into_uuid().to_string();
        let (after, until) = (first_at(since), first_at(made.until + 1));
        let mut turns = Turns { begin, after, until, asked: None, past: Past::default(), answers: Vec::new() };
        loop {
            let more;
            (turns, more) = self.read(session, move |log| turns.read(log).map(|more| (turns, more))).await?;
            if !more? {
                break;
            }
        }
        let Turns { mut past, answers, .. } = turns;
        made.at.retain(|(_, route)| made.routes.get(route).is_some_and(|route| route.source == past.source));
        let routes = Arc::new(made.routes);
        let (mut unlike, mut wrote) = (Vec::new(), Vec::new());
        for (number, (count, completed)) in answers.into_iter().enumerate() {
            if count > 0 {
                wrote.push((number, past.turns[number].turn.clone()));
            }
            let from = made.at.partition_point(|(at, _)| *at < past.turns[number].at);
            let to = past.turns.get(number + 1).map_or(made.at.len(), |next| made.at.partition_point(|(at, _)| *at < next.at));
            let of_turn = made.at.get(from..to).unwrap_or_default();
            let Some((last, _)) = of_turn.last() else { continue };
            // Each message has a request of its own. One that went on until lately may have some that are not among those `made`.
            let over = completed && (number + 1 < past.turns.len() || made.until - last > LATELY);
            if !over || of_turn.len() != count {
                unlike.push((past.turns[number].turn.clone(), of_turn.to_vec()));
            }
        }
        for portion in unlike.chunks(PORTION) {
            let (portion, routes, until) = (portion.to_vec(), routes.clone(), made.until);
            let read = move |log: &mut SessionLog| {
                let mut found = Vec::new();
                for (turn, made) in portion {
                    let answers = log.answers(&turn)?;
                    found.extend(others(&made, &routes, until, answers.len(), |at| answer_of(&log.read(answers[at]))));
                }
                Ok(found)
            };
            past.others.extend(self.read(session, read).await?);
        }
        for portion in wrote.chunks(PORTION) {
            let (portion, days) = (portion.to_vec(), begin..=made.until);
            let read = move |log: &mut SessionLog| {
                let mut found = Vec::new();
                for (number, turn) in portion {
                    let mut used = BTreeSet::new();
                    for answer in log.answers(&turn)? {
                        let message = log.read(answer);
                        if answer_of(&message).is_none_or(|(at, ..)| days.contains(&at)) {
                            used.extend(used_in(&message));
                        }
                    }
                    found.push((number, used.into_iter().collect()));
                }
                Ok(found)
            };
            for (number, used) in self.read(session, read).await? {
                past.turns[number].used = used;
            }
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
