//! The report of a day: medians and counts of the requests of that day, by names of the built-in catalogues.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;

use mixdog_ledger::quota::Worth;
use mixdog_ledger::share::Counted;
use mixdog_ledger::share::DAY_MS;
use mixdog_ledger::share::Spent;
use mixdog_ledger::share::Standing;
use mixdog_ledger::share::Tasks;
use serde::Deserialize;
use serde::Serialize;

use super::catalogue;
use super::catalogue::Id;

/// In place of an effort nobody kept. It is no effort, so such a request tells of its provider alone.
pub(super) const UNTOLD: &str = "untold";
/// The number of the way the figures are measured. It goes up with every change of what one of them means: the server can then
/// leave out those that were measured wrongly, and the app tells the last days anew.
pub(super) const MEASURE: u32 = 7;
/// Since this one a line is kept that stands in the work tree, committed or not. What was looked at before is told no more: which of
/// its lines stood uncommitted is not known.
const KEPT_SINCE: u32 = 7;
/// The server takes no larger report than 32 KB, the revision ([`sent`]) included.
const MAX_BYTES: usize = 32 * 1024 - 64;
/// So many languages of a day go by their names, those with the most lines.
const MOST_LANGUAGES: usize = 8;
/// The field that tells which of two reports of a day is the later one. The server knows it by this name.
const REVISION: &str = "rev";

/// A report as it is sent. Every text in it is an [`Id`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub v: u8,
    pub measure: u32,
    pub models: Vec<ModelRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub code: Vec<CodeRow>,
    pub plans: Vec<PlanRow>,
    pub providers: Vec<Id>,
    /// Absent on a day without use, which says nothing of them; empty where there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<AddOn>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connectors: Option<Vec<AddOn>>,
    /// The fields that may say less than was used, as the day was made after some of its sources were gone: where the server has
    /// them already, it keeps what it has.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub partial: &'static [&'static str],
}

/// What an agent ran on a model. A figure that was not measured is absent.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRow {
    pub role: Id,
    pub provider: Id,
    pub model: Id,
    pub effort: Id,
    /// The automatic adjustment chose the effort.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    pub requests: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tok_s: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_tokens: Option<u64>,
    /// What a task is worth at API prices, of those that ran at standard speed alone, as a plan's `usd_per_pct` is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_usd: Option<f64>,
    /// How long a task takes, without its waits on the person and the PC's sleep.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_ms: Option<u64>,
}

/// The lines an agent wrote whose 24 hours ended on the day of the report, how many of them stood as they were looked at after that, and what the tasks that
/// wrote them took together. A task that wrote in several languages, or lines that are not all counted here, is shared out by its
/// lines. `usd` is none where one of them ran at a paid speed.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CodeRow {
    pub role: Id,
    pub provider: Id,
    pub model: Id,
    pub effort: Id,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    pub lang: Id,
    pub written: u32,
    pub kept: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
}

/// A connected account of a subscription, used on the day or not.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRow {
    pub provider: Id,
    /// [`catalogue::NO_TIER`] where it is not known.
    pub tier: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub week_pct: Option<u32>,
    /// What a percent of its weekly limit was worth at API prices, by all models but Claude's Fable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd_per_pct: Option<f64>,
    /// The same by Fable alone, where the plan has a limit for it beside the shared one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fable_usd_per_pct: Option<f64>,
}

/// What was read of an account's plan, as it is kept on this PC. A report has the `row` alone.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AccountPlan {
    /// Tells the account from the others.
    pub account: String,
    #[serde(flatten)]
    pub row: PlanRow,
    /// What a percent of the limit was measured to be worth, which the `row` tells only while the limit is read; none where that
    /// could not be measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worth: Option<Worth>,
}

pub fn plan_rows(plans: Vec<AccountPlan>) -> Vec<PlanRow> {
    plans.into_iter().map(|plan| plan.row).collect()
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AddOn {
    pub id: Id,
    pub used: bool,
}

/// The extensions and connectors that are on when the day is summed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Setup {
    pub extensions: BTreeSet<Id>,
    pub connectors: BTreeSet<Id>,
}

/// Role, provider, model, effort and whether the automatic adjustment chose it.
type Key = (Id, Id, Id, Id, bool);

/// Lines written, lines kept, and the dollars, time and tokens of the tasks behind them.
type CodeTally = (u32, u32, [Option<f64>; 3]);

/// The requests of a day, added up.
#[derive(Clone, Debug, Default)]
pub struct Tally {
    models: BTreeMap<Key, ModelTally>,
    /// By the turn each began with.
    tasks: HashMap<String, Task>,
    /// The turns that came to their end by themselves.
    ended: HashMap<String, End>,
    providers: BTreeSet<Id>,
    extensions: BTreeSet<Id>,
    connectors: BTreeSet<Id>,
}

#[derive(Clone, Debug, Default)]
struct ModelTally {
    requests: u32,
    tok_s: Vec<f64>,
    ttft_ms: Vec<f64>,
}

/// The end of a turn: how long it took, where that is known, and whether a tool ran in it.
#[derive(Clone, Copy, Debug)]
struct End {
    ms: Option<f64>,
    tools: bool,
}

/// What a task came to; a figure is none where one of its requests has none, and its worth where one ran at a paid speed.
#[derive(Clone, Debug)]
struct Task {
    /// That of its first request; none for a task that went on with another model: it is neither's.
    key: Option<Key>,
    /// Its effort changed: it tells of its model, and of no effort.
    mixed: bool,
    /// Its requests of the day.
    requests: BTreeMap<Key, u32>,
    /// Without its time.
    spent: Spent,
    /// Its turns, those the app went on with it in included, each with the time it had taken by its last request.
    turns: BTreeMap<String, Option<f64>>,
    /// It is at work here, but was asked on a day before, which tells of it.
    of_before: bool,
}

impl Task {
    fn of(key: Option<Key>, spent: Spent) -> Self {
        Self { key, mixed: false, requests: BTreeMap::new(), spent, turns: BTreeMap::new(), of_before: false }
    }

    /// Takes what goes on with `next` in it.
    fn go_on_with(&mut self, next: Key) {
        self.key.take_if(|first| !is_same_model(first, &next));
        self.mixed |= self.key.is_some_and(|first| first != next);
    }

    /// With what it had taken `before` this day.
    fn after(self, before: &Self) -> Self {
        let spent = Spent { usd: sum(self.spent.usd, before.spent.usd), tokens: sum(self.spent.tokens, before.spent.tokens), ..before.spent.clone() };
        let turns = before.turns.clone().into_iter().chain(self.turns).collect();
        let (key, mixed) = (before.key.filter(|_| self.key.is_some()), before.mixed || self.mixed);
        let mut task = Self { key, mixed, requests: self.requests, spent, turns, of_before: false };
        if let Some(key) = self.key {
            task.go_on_with(key);
        }
        task
    }
}

/// Whether two are of one agent and one model by one provider.
fn is_same_model(one: &Key, other: &Key) -> bool {
    (one.0, one.1, one.2) == (other.0, other.1, other.2)
}

/// When a turn began, which its name holds.
pub(super) fn began_at(turn: &str) -> Option<i64> {
    let (seconds, nanos) = uuid::Uuid::parse_str(turn).ok()?.get_timestamp()?.to_unix();
    Some(seconds as i64 * 1000 + i64::from(nanos / 1_000_000))
}

/// The middle one, or the mean of the two in the middle, of the values above 0, which is no measurement.
fn median(values: impl IntoIterator<Item = f64>) -> Option<f64> {
    let mut values: Vec<f64> = values.into_iter().filter(|value| *value > 0.0).collect();
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    let upper = *values.get(middle)?;
    Some(if values.len().is_multiple_of(2) { f64::midpoint(values[middle - 1], upper) } else { upper })
}

fn whole(value: f64) -> u64 {
    value.round() as u64
}

fn dollars(value: f64) -> f64 {
    (value * 1e6).round() / 1e6
}

fn key_of(role: &str, provider: &str, model: &str, effort: &str, auto: bool) -> Option<Key> {
    Some((catalogue::agent(role)?, catalogue::provider(provider), catalogue::model(provider, model)?, catalogue::effort(effort)?, auto))
}

fn sum(one: Option<f64>, other: Option<f64>) -> Option<f64> {
    one.zip(other).map(|(one, other)| one + other)
}

/// The rows for the lines that were looked at for a day, the largest first.
pub fn code_rows(standing: &[Standing], tasks: &Tasks) -> Vec<CodeRow> {
    let standing: Vec<&Standing> = standing.iter().filter(|file| file.measure >= KEPT_SINCE).collect();
    let mut of_task: HashMap<&str, u32> = HashMap::new();
    let mut languages: BTreeMap<Id, u32> = BTreeMap::new();
    for file in &standing {
        *of_task.entry(&file.turn).or_default() += file.written;
        *languages.entry(catalogue::language(&file.path)).or_default() += file.written;
    }
    let mut named: Vec<(Id, u32)> = languages.into_iter().filter(|(id, _)| *id != catalogue::OTHER).collect();
    named.sort_by_key(|(_, lines)| std::cmp::Reverse(*lines));
    named.truncate(MOST_LANGUAGES);
    let mut rows: BTreeMap<(Key, Id), CodeTally> = BTreeMap::new();
    for file in standing {
        let Some((task, key)) = tasks.get(&file.turn).and_then(|task| Some((task, key_of(&task.role, &task.provider, &task.model, &task.effort, task.auto)?)))
        else {
            continue;
        };
        let lang = Some(catalogue::language(&file.path)).filter(|lang| named.iter().any(|(id, _)| id == lang)).unwrap_or(catalogue::OTHER);
        let part = f64::from(file.written) / f64::from(of_task[file.turn.as_str()].max(file.of));
        let (written, kept, figures) = rows.entry((key, lang)).or_insert((0, 0, [Some(0.0); 3]));
        *written += file.written;
        *kept += file.kept;
        for (figure, of_task) in figures.iter_mut().zip([task.usd, task.ms, task.tokens]) {
            *figure = sum(*figure, of_task.map(|value| value * part));
        }
    }
    let mut rows: Vec<CodeRow> = rows
        .into_iter()
        .map(|(((role, provider, model, effort, auto), lang), (written, kept, figures))| {
            let [usd, ms, tokens] = figures.map(|figure| figure.filter(|value| *value > 0.0));
            let (usd, ms, tokens) = (usd.map(dollars), ms.map(whole), tokens.map(whole));
            CodeRow { role, provider, model, effort, auto, lang, written, kept, usd, ms, tokens }
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.written));
    rows
}

impl Tally {
    pub fn add(&mut self, row: Counted) {
        let own = if row.part.is_empty() { row.turn.clone() } else { row.part };
        if row.ended {
            self.ended.insert(own, End { ms: row.task_ms, tools: row.tools });
            return;
        }
        for id in &row.used {
            self.extensions.extend(catalogue::extension(id));
            self.connectors.extend(catalogue::connector(id));
        }
        let provider = catalogue::provider(&row.provider);
        if row.request {
            self.providers.insert(provider);
        }
        if provider == catalogue::LOCAL {
            self.extensions.extend(catalogue::extension("localProvider"));
        }
        let Some(key) = key_of(&row.role, &row.provider, &row.model, &row.effort, row.auto) else {
            if row.effort == UNTOLD && !row.turn.is_empty() {
                // What this request has to do with its task is not known, so what the task took is not either.
                self.tasks.entry(row.turn).or_insert_with(|| Task::of(None, Spent::default())).key = None;
            }
            return;
        };
        let tally = self.models.entry(key).or_default();
        if row.request {
            tally.requests += 1;
            tally.tok_s.extend(row.speed.map(|(output, ms)| 1000.0 * output / ms));
            tally.ttft_ms.extend(row.ttft_ms);
        }
        // A request that failed without a bill used nothing.
        let none = row.failed.then_some(0.0);
        let (tokens, usd) = (row.tokens.or(none), row.usd.or(none).filter(|_| !row.paid_speed));
        if !row.turn.is_empty() {
            let task = self.tasks.entry(row.turn).or_insert_with(|| {
                let (role, provider, model, effort) = (row.role, row.provider, row.model, row.effort);
                Task::of(Some(key), Spent { role, provider, model, effort, auto: row.auto, usd: Some(0.0), ms: None, tokens: Some(0.0) })
            });
            task.go_on_with(key);
            *task.requests.entry(key).or_default() += u32::from(row.request);
            task.spent.tokens = sum(task.spent.tokens, tokens);
            task.spent.usd = sum(task.spent.usd, usd);
            let so_far = task.turns.entry(own).or_default();
            *so_far = row.task_ms.or(*so_far);
        }
    }

    /// The extensions and connectors in `used` were used on the day as well.
    pub fn use_too(&mut self, used: Setup) {
        self.extensions.extend(used.extensions);
        self.connectors.extend(used.connectors);
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty() && self.models.is_empty() && self.extensions.is_empty() && self.connectors.is_empty()
    }

    /// Whether a task the person gave is over: the agents that work for it end theirs before.
    pub fn has_ended(&self) -> bool {
        let over = |task: &Task| task.turns.keys().all(|turn| mixdog_rt::uses::task(turn).is_none());
        self.tasks.iter().any(|(turn, task)| task.spent.role == "lead" && task.turns.contains_key(turn) && over(task))
    }

    /// What the tasks among `turns` took. One whose effort changed goes with those the automatic adjustment chose the effort of, whoever
    /// changed it: the server leaves them out of all it says of an effort, and counts them for the model.
    pub fn spent(&self, turns: &BTreeSet<String>) -> Tasks {
        let task = |turn: &String| {
            let task = self.tasks.get(turn).filter(|task| task.key.is_some())?;
            let ms = task.turns.iter().map(|(turn, so_far)| self.ended.get(turn).and_then(|end| end.ms).or(*so_far)).sum();
            Some((turn.clone(), Spent { ms, auto: task.mixed || task.spent.auto, ..task.spent.clone() }))
        };
        turns.iter().filter_map(task).collect()
    }

    /// The turn the task of `turn` began with, as far as it is known here.
    pub fn task_of(&self, turn: &str) -> Option<&str> {
        self.tasks.iter().find(|(_, task)| task.turns.contains_key(turn)).map(|(first, _)| first.as_str())
    }

    /// The tasks at work on this day, which began at `begin`, that were at work before it already.
    fn going_on(&self, begin: i64) -> BTreeSet<String> {
        self.tasks.keys().chain(self.ended.keys()).filter(|turn| began_at(turn).is_some_and(|at| at < begin)).cloned().collect()
    }

    /// The tasks asked on this day, which ended at `end`, that were at work or ended on the day `after`: their first request may
    /// have been answered then.
    fn going_over(&self, after: &Self, end: i64) -> BTreeSet<String> {
        if self.is_empty() {
            return BTreeSet::new();
        }
        let ends_after = |(_, task): &(&String, &Task)| task.turns.keys().any(|turn| after.ended.contains_key(turn));
        let ended = self.tasks.iter().filter(ends_after).map(|(turn, _)| turn);
        let asked = |turn: &&String| began_at(turn).is_some_and(|at| (end - DAY_MS..end).contains(&at));
        ended.chain(after.tasks.keys()).filter(asked).cloned().collect()
    }

    /// Whether [`Self::go_over`] adds something.
    pub fn goes_over(&self, after: &Self, end: i64) -> bool {
        !self.going_over(after, end).is_empty()
    }

    /// Adds what the tasks asked on this day, which ended at `end`, took on the day `after`.
    pub fn go_over(&mut self, after: &Self, end: i64) {
        for turn in self.going_over(after, end) {
            let task = match (self.tasks.remove(&turn), after.tasks.get(&turn)) {
                (Some(task), Some(rest)) => Task { requests: task.requests.clone(), ..rest.clone().after(&task) },
                (Some(task), None) => task,
                (None, Some(rest)) => Task { requests: BTreeMap::new(), ..rest.clone() },
                (None, None) => continue,
            };
            self.know_ends(&task, after);
            self.tasks.insert(turn, task);
        }
    }

    /// Takes the ends of the turns of `task` that came on the `other` day.
    fn know_ends(&mut self, task: &Task, other: &Self) {
        let ends = task.turns.keys().filter_map(|turn| Some((turn.clone(), *other.ended.get(turn)?)));
        self.ended.extend(ends);
    }

    /// Whether [`Self::go_on`] is to be told of the day before.
    pub fn goes_on(&self, begin: i64) -> bool {
        !self.going_on(begin).is_empty()
    }

    /// Adds what the tasks that were at work already as this day began, at `begin`, had taken on the day `before`: a task is one of
    /// the day it was asked on. One of which not all is known is none.
    pub fn go_on(&mut self, before: &Self, begin: i64) {
        for turn in self.going_on(begin) {
            let whole = began_at(&turn).is_some_and(|at| at >= begin - DAY_MS);
            let task = match (self.tasks.remove(&turn), before.tasks.get(&turn).filter(|_| whole)) {
                (Some(task), Some(before)) => task.after(before),
                (None, Some(before)) => Task { requests: BTreeMap::new(), ..before.clone() },
                (Some(task), None) => Task { key: None, ..task },
                (None, None) => continue,
            };
            self.know_ends(&task, before);
            self.tasks.insert(turn, Task { of_before: true, ..task });
        }
    }

    /// `setup` is none on a day without use.
    pub fn report(mut self, setup: Option<&Setup>, mut plans: Vec<PlanRow>, code: Vec<CodeRow>) -> Report {
        // Accounts in another order are the same report.
        let order = |plan: &PlanRow| (plan.provider, plan.tier, plan.week_pct);
        let by = |one: Option<f64>, other: Option<f64>| one.unwrap_or(0.0).total_cmp(&other.unwrap_or(0.0));
        plans.sort_by(|a, b| order(a).cmp(&order(b)).then_with(|| by(a.usd_per_pct, b.usd_per_pct)).then_with(|| by(a.fable_usd_per_pct, b.fable_usd_per_pct)));
        let mut told: Vec<(Key, bool, (Spent, Option<f64>))> = Vec::new();
        for (turn, task) in self.tasks {
            let Some(key) = task.key else { continue };
            let ends: Vec<Option<&End>> = task.turns.keys().map(|turn| self.ended.get(turn)).collect();
            // The Maintainer's answer is its work.
            let worked = ends.iter().flatten().any(|end| end.tools || key.0 == catalogue::MAINTAINER);
            if !worked && ends.iter().all(Option::is_some) {
                // Talk without a tool is no work.
                for (key, requests) in &task.requests {
                    if let Some(tally) = self.models.get_mut(key) {
                        tally.requests -= requests;
                    }
                }
            }
            if worked && !task.of_before && task.turns.contains_key(&turn) {
                told.push((key, task.mixed, (task.spent, ends.into_iter().map(|end| end?.ms).sum())));
            }
        }
        let mut tasks: HashMap<Key, Vec<(Spent, Option<f64>)>> = HashMap::new();
        for (key, mixed, took) in told {
            // The server counts such a row for the model alone, not for its effort. A task it has no row for is not told.
            let adjusted = self.models.iter().filter(|(row, tally)| row.4 && is_same_model(row, &key) && tally.requests > 0);
            let row = if mixed { adjusted.max_by_key(|(_, tally)| tally.requests).map(|(row, _)| *row) } else { Some(key) };
            if let Some(row) = row {
                tasks.entry(row).or_default().push(took);
            }
        }
        let mut models: Vec<ModelRow> = self
            .models
            .into_iter()
            .filter(|(_, tally)| tally.requests > 0)
            .map(|(key, tally)| {
                let tasks = tasks.remove(&key).unwrap_or_default();
                let of_tasks = |figure: fn(&(Spent, Option<f64>)) -> Option<f64>| median(tasks.iter().filter_map(figure));
                let (role, provider, model, effort, auto) = key;
                ModelRow {
                    role,
                    provider,
                    model,
                    effort,
                    auto,
                    requests: tally.requests,
                    tok_s: median(tally.tok_s).map(whole).filter(|speed| *speed > 0),
                    ttft_ms: median(tally.ttft_ms).map(whole).filter(|ms| *ms > 0),
                    task_tokens: of_tasks(|(spent, _)| spent.tokens).map(whole),
                    task_usd: of_tasks(|(spent, _)| spent.usd).map(dollars).filter(|usd| *usd > 0.0),
                    task_ms: of_tasks(|(_, ms)| *ms).map(whole),
                }
            })
            .collect();
        models.sort_by_key(|row| std::cmp::Reverse(row.requests));
        let judged = catalogue::extension("autoEffort").filter(|_| models.iter().any(|row| row.auto));
        let add_ons = |on: &BTreeSet<Id>, used: &BTreeSet<Id>| -> Vec<AddOn> {
            on.union(used).map(|id| AddOn { id: *id, used: used.contains(id) || Some(*id) == judged }).collect()
        };
        Report {
            v: 1,
            measure: MEASURE,
            models,
            code,
            plans,
            providers: self.providers.into_iter().collect(),
            extensions: setup.map(|setup| add_ons(&setup.extensions, &self.extensions)),
            connectors: setup.map(|setup| add_ons(&setup.connectors, &self.connectors)),
            partial: &[],
        }
    }
}

/// What goes to the server of a report: its `body` with its `revision`; 0 is none.
pub fn sent(body: &str, revision: u64) -> String {
    match body.strip_prefix('{') {
        Some(rest) if revision > 0 => format!("{{\"{REVISION}\":{revision},{rest}"),
        _ => body.to_owned(),
    }
}

/// The [`MEASURE`] of the app that made `told`, the body of an earlier report.
pub fn measure_of(told: &str) -> u32 {
    #[derive(Default, Deserialize)]
    struct Body {
        #[serde(default)]
        measure: u32,
    }
    serde_json::from_str::<Body>(told).unwrap_or_default().measure
}

/// The `plans`, each with its account, and the extensions and connectors in the `report` of a day as they are kept once it is
/// closed, for [`account_plans_in`], [`setup_in`] and [`used_in`].
pub fn stood(report: &impl Serialize, plans: &[AccountPlan]) -> String {
    let report = serde_json::to_value(report).unwrap_or_default();
    serde_json::json!({ "plans": plans, "extensions": report.get("extensions"), "connectors": report.get("connectors") }).to_string()
}

/// The extensions and connectors in `told`, the body of an earlier report or what is [`stood`] of a day: with those that were
/// used, a report made anew says the same of them.
pub fn setup_in(told: &str) -> Option<Setup> {
    add_ons_in(told, false)
}

/// Those of them that were used.
pub fn used_in(told: &str) -> Setup {
    add_ons_in(told, true).unwrap_or_default()
}

fn add_ons_in(told: &str, used: bool) -> Option<Setup> {
    #[derive(Deserialize)]
    struct Named {
        id: String,
        #[serde(default)]
        used: bool,
    }
    #[derive(Deserialize)]
    struct Body {
        extensions: Option<Vec<Named>>,
        connectors: Option<Vec<Named>>,
    }
    let body: Body = serde_json::from_str(told).ok()?;
    let ids = |named: Vec<Named>, find: fn(&str) -> Option<Id>| named.iter().filter(|one| one.used || !used).filter_map(|one| find(&one.id)).collect();
    Some(Setup { extensions: ids(body.extensions?, catalogue::extension), connectors: ids(body.connectors?, catalogue::connector) })
}

/// The plans in `kept`, each with its account; that is empty where none was kept.
pub fn account_plans_in(kept: &str) -> Vec<AccountPlan> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        #[serde(default)]
        account: String,
        provider: String,
        tier: String,
        week_pct: Option<u32>,
        usd_per_pct: Option<f64>,
        fable_usd_per_pct: Option<f64>,
        worth: Option<Worth>,
    }
    #[derive(Deserialize)]
    struct Body {
        plans: Vec<Row>,
    }
    let plan = |Row { account, provider, tier, week_pct, usd_per_pct, fable_usd_per_pct, worth }| {
        let (provider, tier) = catalogue::plan(&provider, &tier)?;
        Some(AccountPlan { account, row: PlanRow { provider, tier, week_pct, usd_per_pct, fable_usd_per_pct }, worth })
    };
    serde_json::from_str(kept).map_or_else(|_| Vec::new(), |body: Body| body.plans.into_iter().filter_map(plan).collect())
}

impl Report {
    /// The body, without the smallest rows where it would be too large.
    pub fn body(mut self) -> String {
        loop {
            let body = serde_json::to_string(&self).unwrap_or_default();
            if body.len() <= MAX_BYTES {
                return body;
            }
            let popped = if self.code.len() > self.models.len() { self.code.pop().is_some() } else { self.models.pop().is_some() };
            if !popped {
                return body;
            }
        }
    }
}
