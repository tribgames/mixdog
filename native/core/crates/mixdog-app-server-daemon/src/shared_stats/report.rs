//! The report of a day: medians and counts of the requests of that day, by names of the built-in catalogues.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;

use mixdog_ledger::share::Counted;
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
/// leave out those that were measured wrongly.
const MEASURE: u32 = 4;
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

/// The lines an agent wrote seven days before the day of the report, how many of them stand, and what the tasks that wrote them
/// took together. A task that wrote in several languages is shared out by its lines. `usd` is none where one of them ran at a paid
/// speed.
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd_per_pct: Option<f64>,
}

/// What was read of an account's plan, as it is kept on this PC. A report has the `row` alone.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AccountPlan {
    /// Tells the account from the others.
    pub account: String,
    #[serde(flatten)]
    pub row: PlanRow,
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
#[derive(Debug, Default)]
pub struct Tally {
    models: BTreeMap<Key, ModelTally>,
    tasks: HashMap<String, Task>,
    /// How long the tasks took that came to their end by themselves.
    ended: HashMap<String, f64>,
    providers: BTreeSet<Id>,
    extensions: BTreeSet<Id>,
    connectors: BTreeSet<Id>,
}

#[derive(Debug, Default)]
struct ModelTally {
    requests: u32,
    tok_s: Vec<f64>,
    ttft_ms: Vec<f64>,
}

/// What a task came to; a figure is none where one of its requests has none, and its worth where one ran at a paid speed.
#[derive(Debug)]
struct Task {
    /// None for a task that went on with another model: it is neither's.
    key: Option<Key>,
    spent: Spent,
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

/// The rows for the lines of a day that could be measured, the largest first.
pub fn code_rows(standing: &[Standing], tasks: &Tasks) -> Vec<CodeRow> {
    let mut of_task: HashMap<&str, u32> = HashMap::new();
    let mut languages: BTreeMap<Id, u32> = BTreeMap::new();
    for file in standing {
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
        let part = f64::from(file.written) / f64::from(of_task[file.turn.as_str()]);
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
        if row.ended {
            self.ended.extend(row.task_ms.map(|ms| (row.turn, ms)));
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
                self.tasks.entry(row.turn).or_insert_with(|| Task { key: None, spent: Spent::default() }).key = None;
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
                Task { key: Some(key), spent: Spent { role, provider, model, effort, auto: row.auto, usd: Some(0.0), ms: None, tokens: Some(0.0) } }
            });
            task.key.take_if(|first| *first != key);
            task.spent.tokens = sum(task.spent.tokens, tokens);
            task.spent.usd = sum(task.spent.usd, usd);
            task.spent.ms = row.task_ms.or(task.spent.ms);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty() && self.models.is_empty()
    }

    /// Whether a task the person gave is over: the agents that work for it end theirs before.
    pub fn has_ended(&self) -> bool {
        self.tasks.iter().any(|(turn, task)| task.spent.role == "lead" && mixdog_rt::uses::task(turn).is_none())
    }

    /// What the tasks among `turns` took.
    pub fn spent(&self, turns: &BTreeSet<String>) -> Tasks {
        let task = |turn: &String| {
            let task = self.tasks.get(turn).filter(|task| task.key.is_some())?;
            Some((turn.clone(), Spent { ms: self.ended.get(turn).copied().or(task.spent.ms), ..task.spent.clone() }))
        };
        turns.iter().filter_map(task).collect()
    }

    /// `setup` is none on a day without use.
    pub fn report(self, setup: Option<&Setup>, mut plans: Vec<PlanRow>, code: Vec<CodeRow>) -> Report {
        // Accounts in another order are the same report.
        let order = |plan: &PlanRow| (plan.provider, plan.tier, plan.week_pct);
        plans.sort_by(|a, b| order(a).cmp(&order(b)).then_with(|| a.usd_per_pct.unwrap_or(0.0).total_cmp(&b.usd_per_pct.unwrap_or(0.0))));
        let mut tasks: HashMap<Key, Vec<(Spent, Option<f64>)>> = HashMap::new();
        for (turn, task) in self.tasks {
            if let Some(key) = task.key {
                tasks.entry(key).or_default().push((task.spent, self.ended.get(&turn).copied()));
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

/// Whether the figures in `told`, the body of an earlier report, were measured the way this app measures.
pub fn is_measured_alike(told: &str) -> bool {
    #[derive(Deserialize)]
    struct Body {
        #[serde(default)]
        measure: u32,
    }
    serde_json::from_str::<Body>(told).is_ok_and(|body| body.measure == MEASURE)
}

/// The plans in `told`, the body of an earlier report.
pub fn plans_in(told: &str) -> Vec<PlanRow> {
    plan_rows(account_plans_in(told))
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
    }
    #[derive(Deserialize)]
    struct Body {
        plans: Vec<Row>,
    }
    let plan = |Row { account, provider, tier, week_pct, usd_per_pct }| {
        let (provider, tier) = catalogue::plan(&provider, &tier)?;
        Some(AccountPlan { account, row: PlanRow { provider, tier, week_pct, usd_per_pct } })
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
