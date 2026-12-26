//! The report of a day: medians and counts of the requests of that day, by names of the built-in catalogues.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;

use mixdog_ledger::share::Counted;
use mixdog_ledger::share::Spent;
use mixdog_ledger::share::Tasks;
use serde::Serialize;

use super::catalogue;
use super::catalogue::Id;
use super::code::Standing;

/// The server takes no larger report.
const MAX_BYTES: usize = 32 * 1024;
/// So many languages of a day go by their names, those with the most lines.
const MOST_LANGUAGES: usize = 8;

/// A report as it is sent. Every text in it is an [`Id`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub v: u8,
    pub models: Vec<ModelRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub code: Vec<CodeRow>,
    pub plans: Vec<PlanRow>,
    pub providers: Vec<Id>,
    pub extensions: Vec<AddOn>,
    pub connectors: Vec<AddOn>,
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
    /// What a task is worth at API prices.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_usd: Option<f64>,
    /// How long a task takes, without its waits on the person and the PC's sleep.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_ms: Option<u64>,
}

/// The lines an agent wrote seven days before the day of the report, how many of them stand, and what the tasks that wrote them
/// took together. A task that wrote in several languages is shared out by its lines.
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

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRow {
    pub provider: Id,
    pub tier: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub week_pct: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd_per_pct: Option<f64>,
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

/// The requests of a day, added up.
#[derive(Debug, Default)]
pub struct Tally {
    models: BTreeMap<Key, ModelTally>,
    tasks: HashMap<String, Task>,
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

/// What a task came to; a figure is none where one of its requests has none.
#[derive(Debug)]
struct Task {
    /// None for a task that went on with another model: it is neither's.
    key: Option<Key>,
    spent: Spent,
    /// It ended, and by itself.
    ended: bool,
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
    Some((catalogue::agent(role)?, catalogue::provider(provider), catalogue::model(model)?, catalogue::effort(effort)?, auto))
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
    let mut rows: BTreeMap<(Key, Id), (u32, u32, [Option<f64>; 3])> = BTreeMap::new();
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
        let Some(key) = key_of(&row.role, &row.provider, &row.model, &row.effort, row.auto) else { return };
        let tally = self.models.entry(key).or_default();
        if row.request {
            tally.requests += 1;
            tally.tok_s.extend(row.speed.map(|(output, ms)| 1000.0 * output / ms));
            tally.ttft_ms.extend(row.ttft_ms);
        }
        // A request that failed without a bill used nothing.
        let none = row.failed.then_some(0.0);
        let (tokens, usd) = (row.tokens.or(none), row.usd.or(none));
        if !row.turn.is_empty() {
            let task = self.tasks.entry(row.turn).or_insert_with(|| {
                let (role, provider, model, effort) = (row.role, row.provider, row.model, row.effort);
                Task {
                    key: Some(key),
                    spent: Spent { role, provider, model, effort, auto: row.auto, usd: Some(0.0), ms: None, tokens: Some(0.0) },
                    ended: false,
                }
            });
            task.key.take_if(|first| *first != key);
            task.spent.tokens = sum(task.spent.tokens, tokens);
            task.spent.usd = sum(task.spent.usd, usd);
            task.spent.ms = row.task_ms.or(task.spent.ms);
            if row.request {
                task.ended = row.ended;
            }
        }
    }

    pub fn providers(&self) -> &BTreeSet<Id> {
        &self.providers
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty() && self.models.is_empty()
    }

    /// What the tasks among `turns` took.
    pub fn spent(&self, turns: &BTreeSet<String>) -> Tasks {
        let task = |turn: &String| self.tasks.get(turn).filter(|task| task.key.is_some()).map(|task| (turn.clone(), task.spent.clone()));
        turns.iter().filter_map(task).collect()
    }

    pub fn report(self, setup: &Setup, plans: Vec<PlanRow>, code: Vec<CodeRow>) -> Report {
        let mut tasks: HashMap<Key, Vec<Task>> = HashMap::new();
        for task in self.tasks.into_values() {
            if let Some(key) = task.key {
                tasks.entry(key).or_default().push(task);
            }
        }
        let mut models: Vec<ModelRow> = self
            .models
            .into_iter()
            .filter(|(_, tally)| tally.requests > 0)
            .map(|(key, tally)| {
                let tasks = tasks.remove(&key).unwrap_or_default();
                let of_tasks = |figure: fn(&Task) -> Option<f64>| median(tasks.iter().filter_map(figure));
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
                    task_tokens: of_tasks(|task| task.spent.tokens).map(whole),
                    task_usd: of_tasks(|task| task.spent.usd).map(dollars).filter(|usd| *usd > 0.0),
                    task_ms: of_tasks(|task| task.spent.ms.filter(|_| task.ended)).map(whole),
                }
            })
            .collect();
        models.sort_by_key(|row| std::cmp::Reverse(row.requests));
        let judged = catalogue::extension("autoEffort").filter(|_| !models.is_empty());
        let add_ons = |on: &BTreeSet<Id>, used: &BTreeSet<Id>| -> Vec<AddOn> {
            on.union(used).map(|id| AddOn { id: *id, used: used.contains(id) || Some(*id) == judged }).collect()
        };
        Report {
            v: 1,
            models,
            code,
            plans,
            providers: self.providers.into_iter().collect(),
            extensions: add_ons(&setup.extensions, &self.extensions),
            connectors: add_ons(&setup.connectors, &self.connectors),
        }
    }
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
