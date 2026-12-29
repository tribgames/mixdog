//! What the shared statistics keep in the ledger: the consent, the requests counted for the next reports and the reports waiting
//! to be sent, the ticket for taking part again, and the last published files. What a report was made of stays for [`EXACT_DAYS`], so
//! that an update that measures another way can make it anew ([`Basis`]); after a leaving as long ([`age`]), for joining again. The
//! days before the consent, and those whose rows are gone, are made from the ledger itself ([`untold`]).
//!
//! All of it is rows of `metadata` under `share:`, so an earlier release opens the ledger as before and leaves them alone.
//! A request is counted by one insert inside the transaction that records it, which adds nothing while there is no consent.
//! Every change here is one immediate transaction: several cores may share the ledger, and each decides from what is stored.

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::append::UsageRecord;
use crate::append::decode_usage_id;
use crate::append::route_signature;
use crate::db::Connection;
use crate::db::OptionalExtension;
use crate::db::Transaction;
use crate::db::TransactionBehavior;
use crate::db::params;
use crate::error::Result;
use crate::measure::NO_USAGE_COST_SOURCE;
use crate::measure::SpeedTier;
use crate::measure::is_unmeasuring_provider;
use crate::measure::speed_tier_sql;
use crate::requests::NOT_ABANDONED;

pub const DAY_MS: i64 = 86_400_000;
/// The server takes a report up to this many days after its day.
pub const LATE_DAYS: i64 = 30;
/// What was counted of a day stays for so many days.
pub const EXACT_DAYS: i64 = 7;
/// The published files of so many days are held: twice the longest range the pages can show.
const MOST_DAYS: usize = 180;
/// What they may take together. One is some 50 KB.
const MOST_BYTES: i64 = 16 * 1024 * 1024;
/// A lease nobody renewed for this long is free: its holder ended without giving it back.
const LEASE_MS: i64 = 120_000;

const STATE: &str = "share:ctl:state";
const RETRY: &str = "share:ctl:retry";
const LEASE: &str = "share:ctl:lease";
/// The number of the last report. It only grows, over a leaving too, so of two reports of a day the later one is known.
const REVISION: &str = "share:ctl:revision";
/// Written by `scripts/stats-again.mjs` ([`again`]).
const AGAIN: &str = "share:ctl:again";
/// [`Kept`]
const KEPT: &str = "share:ctl:kept";
const REPORT: &str = "share:out:";
const PUBLISHED: &str = "share:pub:";
/// [`Asked`]
const ASKED: &str = "share:asked:";
const ROW: &str = "share:row:";
/// [`Written`], by the day it was written.
const CODE: &str = "share:code:";
/// The tasks of a closed day that wrote code: turn -> [`Spent`].
const SPENT: &str = "share:spent:";
/// [`Looked`], by the day of the report it is for.
const LOOKED: &str = "share:looked:";
/// [`Basis`], by day.
const BASIS: &str = "share:day:";
/// What an agent wrote is looked at again so many days of 24 hours later, and counts for the day that is then.
pub const KEPT_DAYS: i64 = 1;

/// What the accounting of a send knows for the statistics beside its record.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShareTag {
    pub role: String,
    pub effort: String,
    /// The effort is the automatic adjustment's, not one a person fixed.
    pub auto: bool,
    /// The session the request is of.
    pub thread: String,
    /// The task the request belongs to: the turn it began with.
    pub turn: String,
    /// The turn the request is of, where the app went on in it with the task of another.
    pub part: String,
    /// The change record of the request's turn is kept under it.
    pub checkpoint: String,
    /// The row is the request's outcome, not an attempt it gave up or one the user cancelled.
    pub request: bool,
    /// How long the request's turn has taken so far.
    pub task_ms: Option<f64>,
    /// How long the model wrote, where the record's time holds that in which tools ran as well; 0 where that is not known.
    pub wrote_ms: Option<f64>,
}

/// A request as it is counted; a figure that was not measured is absent. With `ended` it is none, but the end a turn came to
/// by itself, after `task_ms`. One with `used` alone is none either ([`note_ends`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Counted {
    pub role: String,
    pub provider: String,
    pub model: String,
    pub effort: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    /// Stays on this PC, as all but the figures and the names of the built-in catalogues does.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub thread: String,
    pub turn: String,
    /// [`ShareTag::part`]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub part: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub checkpoint: String,
    pub request: bool,
    pub failed: bool,
    /// Input the model had not read before, and output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<f64>,
    /// What it is worth at API prices.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd: Option<f64>,
    /// It ran at a speed that costs more, so `usd` does not compare with what a plan's limit is worth.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paid_speed: bool,
    /// Output and the time it was written in of a request that measured both (the pair tokens per second are made of).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<(f64, f64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_ms: Option<f64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
    /// With `ended`: a tool ran in the turn.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tools: bool,
    /// The extensions and connectors used since the row before that tells of some.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<String>,
}

impl Counted {
    fn of(row: &UsageRecord, tag: &ShareTag, used: Vec<&'static str>) -> Self {
        let rates = row.rates.as_deref().and_then(|rates| serde_json::from_str::<Value>(rates).ok());
        let output_known = rates.as_ref().and_then(|rates| rates.get("outputTokensKnown")) != Some(&Value::Bool(false));
        Self {
            role: tag.role.clone(),
            effort: tag.effort.clone(),
            auto: tag.auto,
            thread: tag.thread.clone(),
            turn: tag.turn.clone(),
            part: tag.part.clone(),
            checkpoint: tag.checkpoint.clone(),
            request: tag.request,
            failed: row.status == "failed",
            usd: row.cost_usd,
            ttft_ms: row.ttft_ms.filter(|ms| *ms > 0.0),
            task_ms: tag.task_ms,
            used: used.into_iter().map(str::to_owned).collect(),
            ..Self::measured(
                row.provider.clone(),
                row.model.clone(),
                output_known,
                row.input + row.cache_write,
                row.output,
                tag.wrote_ms.unwrap_or(row.duration_ms),
            )
        }
    }

    /// The end the turn `part` of the task `turn`, or, without one, that turn itself came to by itself, with its id: after `ms`,
    /// where that is known, and whether `tools` ran in it.
    pub fn end(turn: String, part: String, ms: Option<f64>, tools: bool) -> (String, Self) {
        let id = format!("end:{}", if part.is_empty() { &turn } else { &part });
        (id, Self { turn, part, ended: true, tools, task_ms: ms, ..Self::default() })
    }

    /// The figures of a request; `input` is what the model had not read before.
    fn measured(provider: String, model: String, output_known: bool, input: f64, output: f64, duration_ms: f64) -> Self {
        let tokens = input + output;
        Self {
            tokens: (output_known && tokens > 0.0 && !is_unmeasuring_provider(&provider)).then_some(tokens),
            speed: (output_known && output > 0.0 && duration_ms > 0.0).then_some((output, duration_ms)),
            provider,
            model,
            ..Self::default()
        }
    }
}

/// Whether the requests of the route with `signature` ran at a paid speed. Rates that cannot be read tell of none.
pub(crate) fn paid_speed(conn: &Connection, signature: &str) -> Result<bool> {
    let sql = format!("SELECT CASE WHEN json_valid(json_extract(?1,'$[5]')) THEN {} ELSE 'standard' END", speed_tier_sql("?1"));
    let tier: SpeedTier = conn.prepare_cached(&sql)?.query_row([signature], |r| r.get(0))?;
    Ok(tier != SpeedTier::Standard)
}

fn row_key(ts: i64) -> String {
    format!("{ROW}{:015}", ts.max(0))
}

/// Counts a record that is new in the ledger, while there is a consent.
pub(crate) fn count(tx: &Transaction, row: &UsageRecord) -> Result<()> {
    let Some(tag) = row.share.as_ref().filter(|_| row.origin == "live") else { return Ok(()) };
    let joined = tx.prepare_cached("SELECT 1 FROM metadata WHERE key=?1")?.exists([STATE])?;
    mixdog_rt::uses::listen(joined);
    if joined {
        let paid_speed = paid_speed(tx, &route_signature(row)?)?;
        insert(tx, row.ts, &row.id, &Counted { paid_speed, ..Counted::of(row, tag, mixdog_rt::uses::take()) })?;
        count_ends(tx, mixdog_rt::uses::take_ended())?;
    }
    Ok(())
}

fn insert(tx: &Transaction, ts: i64, id: &str, counted: &Counted) -> Result<()> {
    tx.prepare_cached("INSERT OR IGNORE INTO metadata VALUES (?1,?2)")?.execute(params![format!("{}:{id}", row_key(ts)), serde_json::to_string(counted)?])?;
    Ok(())
}

/// Changes what is counted of a record whose stored figures were corrected, if it still is.
pub(crate) fn recount(tx: &Transaction, ts: i64, id: &str, change: impl FnOnce(&mut Counted)) -> Result<()> {
    let key = format!("{}:{id}", row_key(ts));
    let Some(mut counted) = get::<Counted>(tx, &key)? else { return Ok(()) };
    change(&mut counted);
    put(tx, &key, &counted)
}

/// What was used since, `at` this moment, where no request is counted with it.
fn count_uses(tx: &Transaction, at: i64, used: &[&str]) -> Result<()> {
    if used.is_empty() {
        return Ok(());
    }
    // The same uses at the same moment are one row.
    let id = format!("used:{}", used.join(","));
    insert(tx, at, &id, &Counted { used: used.iter().map(ToString::to_string).collect(), ..Counted::default() })
}

/// The turns that ended since: their run ends after its last request is counted, so they ride on the next write.
fn count_ends(tx: &Transaction, ended: Vec<mixdog_rt::uses::Ended>) -> Result<()> {
    ended.into_iter().try_for_each(|end| {
        let (id, row) = Counted::end(end.turn, end.part, Some(end.ms as f64), end.tools);
        insert(tx, end.at, &id, &row)
    })
}

/// Notes them, and what was used since, up to `now`, without waiting for a write to ride on: a day is told, or closed by another
/// core, or this one stops, before one comes.
pub fn note_ends(conn: &mut Connection, now: i64) -> Result<()> {
    let (ended, used) = (mixdog_rt::uses::take_ended(), mixdog_rt::uses::take());
    if ended.is_empty() && used.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get::<State>(&tx, STATE)?.is_some() {
        count_ends(&tx, ended)?;
        count_uses(&tx, now, &used)?;
    }
    Ok(tx.commit()?)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub id: String,
    pub secret: String,
}

/// What a consent leaves behind: joining again goes on with the ticket, so that the server replaces what it has of a day.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    ticket: Option<Ticket>,
    /// [`State::skew`], which was learned with it.
    skew: i64,
    /// [`State::closed`]. Not the last day alone: a report that waited at leaving was not sent, and nothing may have been told of
    /// the days before a consent.
    #[serde(default)]
    closed: BTreeSet<i64>,
    /// [`State::noted`]; none before the first consent.
    #[serde(default)]
    noted: Option<i64>,
}

/// The consent; it is there exactly while the person takes part.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// Tells this consent from one given after it was withdrawn.
    pub epoch: String,
    pub since: i64,
    #[serde(default)]
    pub ticket: Option<Ticket>,
    /// The server's clock minus this PC's, from the server's last answer.
    #[serde(default)]
    pub skew: i64,
    /// What agents wrote is noted up to here.
    #[serde(default)]
    pub noted: i64,
    /// The next day whose code from before the consent is to be noted; none once all of it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<i64>,
    /// The last day (UTC, by the server's clock) that is closed: nothing more is counted of it.
    pub sealed: i64,
    /// The last report the server took of a day that was not over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<Told>,
    /// The last ones of the days before that of `told` that are not closed yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub told_before: Vec<Told>,
    /// What was used on the open day before the consent is still to be counted ([`begin`]). No day is closed until then.
    #[serde(default)]
    pub earlier: bool,
    /// The last days whose closed report was handed to the network under the ticket, or needed none.
    #[serde(default)]
    pub closed: BTreeSet<i64>,
}

impl State {
    pub fn day_of(&self, ts: i64) -> i64 {
        (ts + self.skew).div_euclid(DAY_MS)
    }

    /// When `day` ends, by this PC's clock.
    pub fn end_of(&self, day: i64) -> i64 {
        (day + 1) * DAY_MS - self.skew
    }

    /// When `day` begins and ends.
    pub fn span(&self, day: i64) -> (i64, i64) {
        (self.end_of(day - 1), self.end_of(day))
    }

    /// The last report the server took of each day that is not closed.
    pub fn all_told(&self) -> impl Iterator<Item = &Told> {
        self.told_before.iter().chain(&self.told)
    }
}

/// What the server knows of a day that was not over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    pub day: i64,
    pub at: i64,
    pub revision: u64,
    /// The counted rows of the day ([`rows_of`]) that are in it.
    pub rows: i64,
    /// It, or one before it, had a task that was over.
    pub ended: bool,
    /// How many of the files that were looked at for the day ([`Looked`]) are in it; less than none where their tasks have other
    /// figures now.
    #[serde(default)]
    pub looked: i64,
    /// The plans whose limits were read, in the shape of a `body`, with a mark of the account each is of.
    #[serde(default)]
    pub plans: String,
    /// When they were read.
    #[serde(default)]
    pub planned: i64,
    pub body: String,
}

/// A report as it is sent, byte for byte at every attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    pub body: String,
    pub due: i64,
    /// Given as it is kept.
    #[serde(default)]
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retry {
    /// Nothing is asked of the server before.
    pub at: i64,
    pub tries: u32,
    /// The server itself named this time.
    #[serde(default)]
    pub told: i64,
    /// `at` was brought forward since the server last took something ([`hasten`]).
    #[serde(default)]
    pub hastened: bool,
}

/// The lines an agent wrote into a file in one task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub turn: String,
    /// The task was at work since.
    pub at: i64,
    /// The last request of the task: the lines were written by then.
    pub last: i64,
    /// How many lines the task wrote in all.
    pub of: u32,
    /// The repository's common Git folder, and the branch and commit that were checked out; empty in a project without Git.
    pub repo: String,
    pub branch: String,
    pub base: String,
    /// The top of the work tree, or the project's folder without Git; empty where an earlier version noted the file.
    #[serde(default)]
    pub top: String,
    /// Below `top`.
    pub path: String,
    /// A short hash of each line, no text of it.
    pub lines: String,
}

impl Written {
    /// When it is looked at again.
    pub fn due(&self) -> i64 {
        self.last + KEPT_DAYS * DAY_MS
    }

    /// The files of one are looked at together.
    pub fn project(&self) -> &str {
        if self.repo.is_empty() { &self.top } else { &self.repo }
    }
}

/// What a task took, whoever's names it has.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spent {
    pub role: String,
    pub provider: String,
    pub model: String,
    pub effort: String,
    #[serde(default)]
    pub auto: bool,
    pub usd: Option<f64>,
    pub ms: Option<f64>,
    pub tokens: Option<f64>,
}

/// The tasks of a day, by turn.
pub type Tasks = std::collections::BTreeMap<String, Spent>;

/// How many of the lines written into a file still stand.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    pub turn: String,
    pub path: String,
    pub written: u32,
    pub kept: u32,
    /// [`Written::of`]
    #[serde(default)]
    pub of: u32,
    /// The number of the way of measuring it was looked at by; 0 where an earlier version did.
    #[serde(default)]
    pub measure: u32,
}

/// What still stood of the code that was looked at for the reports of a day, and what its tasks took.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Looked {
    pub standing: Vec<Standing>,
    pub tasks: Tasks,
}

/// What a report of a closed day is made of beside the counted rows, as it was then.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Basis {
    /// The number of the way its last report was measured; 0 where it has none.
    pub measure: u32,
    /// The plans, each with a mark of its account, the extensions and the connectors, in the shape of a `body`.
    pub stood: String,
    /// How many of the files that were looked at for the day ([`Looked`]) are in it; less than none where it is to be made anew.
    pub looked: i64,
    /// How many of the accounts have no plan that was known.
    pub unnamed: usize,
    /// Given as the day closes.
    pub rows: Option<Rows>,
}

/// The counted rows of a closed day: how many there were from `from` up to `to`, by the PC's clock as it was then.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rows {
    pub from: i64,
    pub to: i64,
    pub count: i64,
}

/// What a day leaves behind when it closes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Closed {
    pub report: Option<Sealed>,
    /// Those that wrote code.
    pub tasks: Tasks,
    pub basis: Basis,
    /// The app went on in it with a task of the day before.
    pub goes_back: bool,
}

/// Everything but the counted rows, the code and the published files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Control {
    pub state: Option<State>,
    pub retry: Retry,
    /// The reports not taken yet, the oldest day first.
    pub reports: Vec<(i64, Sealed)>,
}

/// The server's last answer for a published file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    /// When it last spoke for a file that was taken.
    pub at: i64,
    /// Its `ETag` as it came: the server tells from it when this data folder asked last.
    pub etag: String,
    /// The `etag` is of a file that was not taken: its signature is wrong.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
    /// Whether there is a file, once that stays so for good and the one held is the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled: Option<bool>,
}

fn get<T: for<'de> Deserialize<'de>>(conn: &Connection, key: &str) -> Result<Option<T>> {
    let text: Option<String> = conn.prepare_cached("SELECT value FROM metadata WHERE key=?1")?.query_row([key], |r| r.get(0)).optional()?;
    // A value that cannot be read is one nothing can be done with.
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

fn put(conn: &Connection, key: &str, value: &impl Serialize) -> Result<()> {
    conn.prepare_cached("INSERT INTO metadata VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")?
        .execute(params![key, serde_json::to_string(value)?])?;
    Ok(())
}

fn delete(conn: &Connection, key: &str) -> Result<()> {
    conn.prepare_cached("DELETE FROM metadata WHERE key=?1")?.execute([key])?;
    Ok(())
}

/// Every key that begins with `prefix`, which ends in a colon.
fn delete_all(conn: &Connection, prefix: &str) -> Result<()> {
    delete_range(conn, prefix, &after(prefix))
}

fn delete_range(conn: &Connection, from: &str, to: &str) -> Result<()> {
    conn.prepare_cached("DELETE FROM metadata WHERE key>=?1 AND key<?2")?.execute([from, to])?;
    Ok(())
}

fn after(prefix: &str) -> String {
    format!("{};", prefix.trim_end_matches(':'))
}

fn under(conn: &Connection, prefix: &str) -> Result<Vec<(String, String)>> {
    let mut rows = conn.prepare_cached("SELECT key,value FROM metadata WHERE key>=?1 AND key<?2 ORDER BY key")?;
    let rows = rows.query_map([prefix, after(prefix).as_str()], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?;
    Ok(rows.map(|row| row.map(|(key, value)| (key[prefix.len()..].to_owned(), value))).collect::<std::result::Result<_, _>>()?)
}

pub fn control(conn: &Connection) -> Result<Control> {
    let reports = under(conn, REPORT)?.into_iter().filter_map(|(day, sealed)| Some((day.parse().ok()?, serde_json::from_str(&sealed).ok()?))).collect();
    Ok(Control { state: get(conn, STATE)?, retry: get(conn, RETRY)?.unwrap_or_default(), reports })
}

/// Hands `each` what was counted from `from` up to `to`, with its time, the oldest first.
pub fn counted_between(conn: &Connection, from: i64, to: i64, mut each: impl FnMut(i64, Counted)) -> Result<()> {
    let mut statement = conn.prepare_cached("SELECT key,value FROM metadata WHERE key>=?1 AND key<?2 ORDER BY key")?;
    let mut rows = statement.query([row_key(from), row_key(to)])?;
    while let Some(row) = rows.next()? {
        let (key, value) = (row.get_ref(0)?, row.get_ref(1)?);
        let ts = key.as_str().ok().and_then(|key| key.get(ROW.len()..)?.split(':').next()?.parse().ok());
        let counted = value.as_str().ok().and_then(|value| serde_json::from_str(value).ok());
        if let (Some(ts), Some(counted)) = (ts, counted) {
            each(ts, counted);
        }
    }
    Ok(())
}

/// Hands `each` the rows of the open days up to `last`, with their day.
pub fn counted(conn: &Connection, state: &State, last: i64, mut each: impl FnMut(i64, Counted)) -> Result<()> {
    counted_between(conn, state.end_of(state.sealed), state.end_of(last), |ts, row| each(state.day_of(ts), row))
}

/// How many rows are counted of `day`. While it is open they only become more.
pub fn rows_of(conn: &Connection, state: &State, day: i64) -> Result<i64> {
    count_between(conn, state.end_of(day - 1), state.end_of(day))
}

fn count_between(conn: &Connection, from: i64, to: i64) -> Result<i64> {
    let mut count = conn.prepare_cached("SELECT COUNT(*) FROM metadata WHERE key>=?1 AND key<?2")?;
    Ok(count.query_row([row_key(from), row_key(to)], |r| r.get(0))?)
}

fn basis_key(day: i64) -> String {
    format!("{BASIS}{day:07}")
}

/// What is kept of the closed days, the counted rows of which may be gone.
pub fn all_bases(conn: &Connection) -> Result<BTreeMap<i64, Basis>> {
    Ok(under(conn, BASIS)?.into_iter().filter_map(|(day, basis)| Some((day.parse().ok()?, serde_json::from_str(&basis).ok()?))).collect())
}

/// What is kept of the `wanted` closed days, of those alone whose counted rows are all still there.
pub fn bases(conn: &Connection, wanted: impl Fn(i64, &Basis) -> Result<bool>) -> Result<BTreeMap<i64, Basis>> {
    let mut whole = BTreeMap::new();
    for (day, basis) in all_bases(conn)? {
        if let Some(Rows { from, to, count }) = basis.rows
            && wanted(day, &basis)?
            && count_between(conn, from, to)? >= count
        {
            whole.insert(day, basis);
        }
    }
    Ok(whole)
}

/// Those of `days` whose report was made by a way of measuring before `measure`, or without code that was looked at since, or was
/// told under a ticket that was lost.
pub fn outdated(conn: &Connection, state: &State, measure: u32, days: std::ops::RangeInclusive<i64>) -> Result<BTreeMap<i64, Basis>> {
    bases(conn, |day, basis| {
        let other = basis.measure > 0 && (basis.measure < measure || !is_told(conn, state, day)?);
        Ok(days.contains(&day) && (other || basis.looked != looked(conn, day)?.standing.len() as i64))
    })
}

/// Those of `days` that were told with accounts whose plan was not known.
pub fn unnamed(conn: &Connection, days: std::ops::RangeInclusive<i64>) -> Result<BTreeMap<i64, Basis>> {
    bases(conn, |day, basis| Ok(days.contains(&day) && basis.measure > 0 && basis.unnamed > 0))
}

/// The closed days the server takes and was told nothing of, that nothing counted is kept of to make their reports ([`outdated`]),
/// the newest first. One that was told by another way of measuring is none: the sessions of agents go after some days, so made
/// anew it would say less.
pub fn untold(conn: &Connection, state: &State, now: i64) -> Result<Vec<i64>> {
    let today = state.day_of(now);
    let kept = bases(conn, |day, _| Ok(day >= today - EXACT_DAYS))?;
    let mut untold = Vec::new();
    for day in (today - LATE_DAYS..=state.sealed.min(today - 1)).rev() {
        if !kept.contains_key(&day) && !is_told(conn, state, day)? {
            untold.push(day);
        }
    }
    Ok(untold)
}

/// Keeps the `report` of one of the [`untold`] days for sending, unless another core has told of it; without one the day has
/// nothing to tell. `false` where the consent was withdrawn.
pub fn tell_untold(conn: &mut Connection, epoch: &str, day: i64, report: Option<&Sealed>) -> Result<bool> {
    let mut stands = false;
    within(conn, epoch, |tx, state| {
        stands = true;
        if is_told(tx, state, day)? {
            return Ok(());
        }
        if let Some(report) = report {
            put(tx, &format!("{REPORT}{day:07}"), &Sealed { revision: next_revision(tx)?, ..report.clone() })?;
        } else {
            state.closed.insert(day);
        }
        Ok(())
    })?;
    Ok(stands)
}

fn keep_basis(conn: &Connection, state: &State, day: i64, basis: &Basis) -> Result<()> {
    let rows = match basis.rows {
        Some(rows) => rows,
        None => Rows { from: state.end_of(day - 1), to: state.end_of(day), count: rows_of(conn, state, day)? },
    };
    put(conn, &basis_key(day), &Basis { rows: Some(rows), ..basis.clone() })
}

/// Deletes what the reports were made of that is kept no longer once the day after `last` has begun.
fn drop_outdated(conn: &Connection, state: &State, last: i64) -> Result<()> {
    let first = last - EXACT_DAYS + 1;
    for (prefix, first) in [(BASIS, last - LATE_DAYS + 1), (LOOKED, first), (CODE, first - KEPT_DAYS), (SPENT, first - KEPT_DAYS)] {
        delete_range(conn, prefix, &format!("{prefix}{first:07}"))?;
    }
    delete_range(conn, ROW, &row_key(state.end_of(first - 1)))
}

/// Whether anything was counted since `from`.
pub fn any_since(conn: &Connection, from: i64) -> Result<bool> {
    Ok(conn.prepare_cached("SELECT 1 FROM metadata WHERE key>=?1 AND key<?2 LIMIT 1")?.exists([row_key(from), after(ROW)])?)
}

/// The turns whose end is counted since `from`.
pub fn ended(conn: &Connection, from: i64) -> Result<BTreeSet<String>> {
    const END: &str = "end:";
    // `share:row:<time>:<id>`
    let id = ROW.len() + 15 + 1;
    let mut turns = conn.prepare_cached("SELECT substr(key,?3) FROM metadata WHERE key>=?1 AND key<?2 AND substr(key,?4,4)=?5")?;
    let turns = turns.query_map(params![row_key(from), after(ROW), (id + END.len() + 1) as i64, (id + 1) as i64, END], |r| r.get(0))?;
    Ok(turns.collect::<std::result::Result<_, _>>()?)
}

/// A request of a turn whose changes are recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    pub at: i64,
    pub session: String,
    pub turn: String,
    pub checkpoint: String,
}

/// Those counted from `from` up to `to`, in their order.
pub fn sent(conn: &Connection, from: i64, to: i64) -> Result<Vec<Sent>> {
    let mut sent = Vec::new();
    counted_between(conn, from, to, |at, row| {
        if !row.thread.is_empty() && !row.checkpoint.is_empty() {
            sent.push(Sent { at, session: row.thread, turn: row.turn, checkpoint: row.checkpoint });
        }
    })?;
    Ok(sent)
}

/// The code noted of `day`, or of every day.
pub fn code(conn: &Connection, day: Option<i64>) -> Result<Vec<(i64, Written)>> {
    let prefix = day.map_or_else(|| CODE.to_owned(), |day| format!("{CODE}{day:07}:"));
    let day_of = |key: &str| day.or_else(|| key.split(':').next()?.parse().ok());
    Ok(under(conn, &prefix)?.into_iter().filter_map(|(key, value)| Some((day_of(&key)?, serde_json::from_str(&value).ok()?))).collect())
}

/// What was looked at for the reports of `day` so far.
pub fn looked(conn: &Connection, day: i64) -> Result<Looked> {
    Ok(get(conn, &format!("{LOOKED}{day:07}"))?.unwrap_or_default())
}

/// A noted file whose time to be looked at has come.
#[derive(Clone, Debug, PartialEq)]
pub struct Due {
    key: String,
    /// The day it was written.
    pub day: i64,
    pub file: Written,
    /// A report can still tell of it, and what its task took is known.
    pub wanted: bool,
}

/// Those of the days that are closed, whose tasks are summed.
pub fn due(conn: &Connection, state: &State, now: i64) -> Result<Vec<Due>> {
    let last = state.sealed.min(state.day_of(now) - KEPT_DAYS);
    let mut files = conn.prepare_cached("SELECT key,value FROM metadata WHERE key>=?1 AND key<?2 ORDER BY key")?;
    let files = files.query_map([CODE, &format!("{CODE}{:07}", last + 1)], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let (mut found, mut tasks, told) = (Vec::new(), BTreeMap::new(), all_bases(conn)?);
    for file in files {
        let (key, file) = file?;
        let day = key[CODE.len()..].split(':').next().and_then(|day| day.parse().ok());
        let (Some(day), Ok(file)) = (day, serde_json::from_str::<Written>(&file)) else { continue };
        if file.due() > now {
            continue;
        }
        if let std::collections::btree_map::Entry::Vacant(new) = tasks.entry(day) {
            new.insert(spent(conn, day)?);
        }
        let of = day + KEPT_DAYS;
        found.push(Due { wanted: (of > state.sealed || told.contains_key(&of)) && tasks[&day].contains_key(&file.turn), key, day, file });
    }
    Ok(found)
}

/// Adds what stood of files written on `day` to what the reports of the day after tell, each file once, whichever core looked at it.
/// Nothing is told of one without a figure.
pub fn note_looked(conn: &mut Connection, epoch: &str, day: i64, files: Vec<(Due, Option<Standing>)>) -> Result<()> {
    within(conn, epoch, |tx, state| {
        let of = day + KEPT_DAYS;
        let (mut looked, tasks) = (looked(tx, of)?, spent(tx, day)?);
        let before = looked.standing.len();
        for (Due { key, .. }, standing) in files {
            let noted = tx.prepare_cached("DELETE FROM metadata WHERE key=?1")?.execute([key])? > 0;
            if let Some(standing) = standing.filter(|_| noted)
                && let Some(task) = tasks.get(&standing.turn)
            {
                looked.tasks.entry(standing.turn.clone()).or_insert_with(|| task.clone());
                looked.standing.push(standing);
            }
        }
        if looked.standing.len() > before {
            put(tx, &format!("{LOOKED}{of:07}"), &looked)?;
        }
        if day <= state.sealed && state.back.is_none_or(|back| back > day) && code(tx, Some(day))?.is_empty() {
            delete(tx, &format!("{SPENT}{day:07}"))?;
        }
        Ok(())
    })
}

/// The tasks whose code of `day` is noted, or was looked at.
pub fn wrote(conn: &Connection, day: i64) -> Result<BTreeSet<String>> {
    let noted = code(conn, Some(day))?.into_iter().map(|(_, file)| file.turn);
    Ok(noted.chain(looked(conn, day + KEPT_DAYS)?.tasks.into_keys()).collect())
}

/// Notes what agents wrote on `day` before the consent, and what their `tasks` took, unless another core has.
pub fn note_back(conn: &mut Connection, epoch: &str, day: i64, files: &[Written], tasks: Tasks) -> Result<()> {
    within(conn, epoch, |tx, state| {
        if state.back != Some(day) {
            return Ok(());
        }
        state.back = Some(day + 1).filter(|next| *next <= state.day_of(state.since));
        let noted = wrote(tx, day)?;
        for (n, file) in files.iter().enumerate().filter(|(_, file)| !noted.contains(&file.turn)) {
            put(tx, &format!("{CODE}{day:07}:back:{n:05}"), file)?;
        }
        let known = spent(tx, day)?;
        let tasks = tasks.into_iter().filter(|(turn, _)| !noted.contains(turn)).chain(known).collect();
        put_spent(tx, day, &tasks)
    })
}

fn put_spent(conn: &Connection, day: i64, tasks: &Tasks) -> Result<()> {
    if tasks.is_empty() { Ok(()) } else { put(conn, &format!("{SPENT}{day:07}"), tasks) }
}

/// What the tasks that wrote code on `day` took.
pub fn spent(conn: &Connection, day: i64) -> Result<Tasks> {
    Ok(get(conn, &format!("{SPENT}{day:07}"))?.unwrap_or_default())
}

/// A request of the ledger, whoever took part when it was made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub at: i64,
    pub session: String,
    pub provider: String,
    pub model: String,
}

/// Those from `from` up to `to`, in their order.
pub fn ran(conn: &Connection, from: i64, to: i64) -> Result<Vec<Ran>> {
    let mut rows = conn.prepare_cached(
        "SELECT e.ts,s.value,json_extract(r.signature,'$[0]'),json_extract(r.signature,'$[1]') FROM usage_events e
         JOIN usage_routes r ON r.id=e.route JOIN usage_sessions s ON s.id=e.session WHERE e.ts>=?1 AND e.ts<?2 ORDER BY e.ts",
    )?;
    let rows = rows.query_map([from, to], |r| Ok(Ran { at: r.get(0)?, session: r.get(1)?, provider: r.get(2)?, model: r.get(3)? }))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// So many records are read at once at the most.
const PORTION: usize = 1000;

/// Takes out of what was `found` of a portion of `read` rows the moment it ended in, more of which may follow, and gives where
/// the next portion begins; none after the last.
fn next_portion<T>(found: &mut Vec<T>, read: usize, (from, last): (i64, i64), at: impl Fn(&T) -> i64) -> Option<i64> {
    if read < PORTION {
        return None;
    }
    if last == from {
        return Some(last + 1);
    }
    found.truncate(found.iter().take_while(|row| at(row) < last).count());
    Some(last)
}

/// When a request was recorded, for which session and by which route, both by their numbers in the ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Made {
    pub at: i64,
    pub session: i64,
    pub route: i64,
}

/// A portion of those from `from` through `to`, the oldest first, without the attempts a request gave up, and where the next
/// one begins.
pub fn made(conn: &Connection, from: i64, to: i64) -> Result<(Vec<Made>, Option<i64>)> {
    let sql = format!("SELECT e.ts,e.session,e.route FROM usage_events e WHERE e.ts>=?1 AND e.ts<=?2 AND {NOT_ABANDONED} ORDER BY e.ts LIMIT ?3");
    let mut rows = conn.prepare_cached(&sql)?;
    let rows = rows.query_map(params![from, to, PORTION as i64], |r| Ok(Made { at: r.get(0)?, session: r.get(1)?, route: r.get(2)? }))?;
    let mut found = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    let (read, last) = (found.len(), found.last().map_or(from, |made| made.at));
    let next = next_portion(&mut found, read, (from, last), |made| made.at);
    Ok((found, next))
}

/// What the requests of a route have in common.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub provider: String,
    pub model: String,
    /// The kind of session, or of request, they were sent for.
    pub source: String,
}

/// Every route of requests this app sent, by its number.
pub fn routes(conn: &Connection) -> Result<std::collections::HashMap<i64, Route>> {
    let mut rows = conn.prepare_cached(
        "SELECT id,json_extract(signature,'$[0]'),json_extract(signature,'$[1]'),COALESCE(json_extract(signature,'$[3]'),'') FROM usage_routes
         WHERE json_extract(signature,'$[6]')='live'",
    )?;
    let rows = rows.query_map([], |r| Ok((r.get(0)?, Route { provider: r.get(1)?, model: r.get(2)?, source: r.get(3)? })))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// A request of the ledger as it is counted, but for what the ledger does not hold: its agent, effort and task. `row.thread` is
/// its session.
#[derive(Clone, Debug, PartialEq)]
pub struct Earlier {
    pub at: i64,
    pub id: String,
    /// Its session and its route, by their numbers.
    pub session: i64,
    pub route: i64,
    /// An attempt a request gave up, which has a record of its own.
    pub abandoned: bool,
    /// The kind of session it was sent for.
    pub source: String,
    pub row: Counted,
}

/// A [`PORTION`] of those from `from` through `to`, the oldest first, and where the next one begins; none after the last. One that
/// is counted already is left out where only the `uncounted` are asked for.
pub fn earlier(conn: &Connection, from: i64, to: i64, uncounted: bool) -> Result<(Vec<Earlier>, Option<i64>)> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT e.ts,e.id,e.route,s.value,e.input,e.output,e.cache_write,e.cost_usd,e.duration_ms,COALESCE(r.status,'completed'),f.ttft_ms,
         e.session,{NOT_ABANDONED}
         FROM usage_events e CROSS JOIN usage_sessions s ON s.id=e.session LEFT JOIN usage_requests r ON r.id=e.id
         LEFT JOIN usage_request_first_output f ON f.id=e.id WHERE e.ts>=?1 AND e.ts<=?2 ORDER BY e.ts LIMIT ?3",
    ))?;
    let mut routes = std::collections::HashMap::new();
    let (mut read, mut last, mut found) = (0, from, Vec::new());
    let mut rows = statement.query(params![from, to, PORTION as i64])?;
    while let Some(row) = rows.next()? {
        (read, last) = (read + 1, row.get(0)?);
        let (number, abandoned) = (row.get::<_, i64>(2)?, !row.get::<_, bool>(12)?);
        let (route, paid_speed) = match routes.entry(number) {
            std::collections::hash_map::Entry::Occupied(known) => known.into_mut(),
            std::collections::hash_map::Entry::Vacant(new) => {
                let route = conn.prepare_cached("SELECT signature FROM usage_routes WHERE id=?1")?.query_row([*new.key()], |r| r.get::<_, String>(0))?;
                let parts = serde_json::from_str::<Vec<Value>>(&route).unwrap_or_default();
                let paid_speed = !parts.is_empty() && paid_speed(conn, &route)?;
                new.insert((parts, paid_speed))
            }
        };
        let part = |at: usize| route.get(at).and_then(Value::as_str).unwrap_or_default().to_owned();
        let status: String = row.get(9)?;
        // A step that only waits has no usage and is none; its request is recorded when it is answered. After a fallback it is
        // "substituted". One that failed is a request.
        if part(6) != "live" || (part(4) == NO_USAGE_COST_SOURCE && status != "failed") {
            continue;
        }
        let id = decode_usage_id(row.get_ref(1)?.as_blob().unwrap_or_default());
        if uncounted && conn.prepare_cached("SELECT 1 FROM metadata WHERE key=?1")?.exists([format!("{}:{id}", row_key(last))])? {
            continue;
        }
        let known = !part(5).contains("\"outputTokensKnown\":false");
        let (provider, tokens, output, duration): (_, f64, f64, f64) = (part(0), row.get::<_, f64>(4)? + row.get::<_, f64>(6)?, row.get(5)?, row.get(8)?);
        let counted = Counted {
            thread: row.get(3)?,
            request: status != "cancelled" && !abandoned,
            failed: status == "failed",
            usd: row.get(7)?,
            paid_speed: *paid_speed,
            ttft_ms: row.get::<_, Option<f64>>(10)?.filter(|ms| *ms > 0.0),
            ..Counted::measured(provider, part(1), known, tokens, output, duration)
        };
        found.push(Earlier { at: last, id, session: row.get(11)?, route: number, abandoned, source: part(3), row: counted });
    }
    let next = next_portion(&mut found, read, (from, last), |request| request.at);
    Ok((found, next))
}

/// Counts requests made on the open day before the consent: time, id and row. One that is counted already is not again.
pub fn count_earlier(conn: &mut Connection, epoch: &str, rows: &[(i64, String, Counted)]) -> Result<()> {
    within(conn, epoch, |tx, state| if state.earlier { rows.iter().try_for_each(|(at, id, row)| insert(tx, *at, id, row)) } else { Ok(()) })
}

/// What was used of the open day before the consent is counted. The days up to `last`, those before it, are open no more: what the
/// server was not told of them is [`untold`].
pub fn begin(conn: &mut Connection, epoch: &str, last: i64) -> Result<()> {
    within(conn, epoch, |tx, state| {
        if !std::mem::take(&mut state.earlier) {
            return Ok(());
        }
        state.sealed = state.sealed.max(last);
        drop_outdated(tx, state, last)
    })
}

/// Keeps what was made anew of the closed `day`, its report for sending in place of one that waits, unless another core has made one
/// that says as much. Without a report the one that was told stands.
pub fn retell(conn: &mut Connection, epoch: &str, day: i64, Closed { report, tasks, basis, .. }: &Closed) -> Result<()> {
    within(conn, epoch, |tx, state| {
        let told = is_told(tx, state, day)?;
        let says = |basis: &Basis| (basis.measure, basis.looked, std::cmp::Reverse(basis.unnamed));
        let says_more = |known: &Basis| !told || says(known) < says(basis);
        let Some(known) = get::<Basis>(tx, &basis_key(day))?.filter(|known| !state.earlier && says_more(known)) else { return Ok(()) };
        if let Some(report) = report {
            let key = format!("{REPORT}{day:07}");
            // One that waits for its time still does, where it lacks some code alone.
            let due = get::<Sealed>(tx, &key)?.filter(|_| known.measure == basis.measure).map_or(report.due, |waits| waits.due);
            put(tx, &key, &Sealed { due, revision: next_revision(tx)?, ..report.clone() })?;
            // It waits: a leaving keeps it.
            state.closed.remove(&day);
        }
        keep_basis(tx, state, day, basis)?;
        renew_tasks(tx, state, day, tasks)
    })
}

/// Puts what the `tasks` of `day` that wrote code took, summed anew, in place of what is known, also where the open day told of that
/// code: it is then to be told again.
fn renew_tasks(tx: &Transaction, state: &mut State, day: i64, tasks: &Tasks) -> Result<()> {
    let renew = |known: &mut Tasks| {
        let before = known.clone();
        for (turn, spent) in known.iter_mut() {
            if let Some(anew) = tasks.get(turn) {
                spent.clone_from(anew);
            }
        }
        *known != before
    };
    let (of, mut known) = (day + KEPT_DAYS, spent(tx, day)?);
    if renew(&mut known) {
        put_spent(tx, day, &known)?;
    }
    let mut looked = looked(tx, of)?;
    if renew(&mut looked.tasks) {
        put(tx, &format!("{LOOKED}{of:07}"), &looked)?;
        if let Some(told) = state.told.as_mut().filter(|told| told.day == of) {
            told.looked = -1;
        }
    }
    Ok(())
}

/// Notes the code written between `from` and `to`, unless another core has, and the tasks of this one that ended and what was
/// used in it since.
pub fn note_code(conn: &mut Connection, epoch: &str, from: i64, to: i64, files: &[(i64, Written)]) -> Result<()> {
    within(conn, epoch, |tx, state| {
        count_ends(tx, mixdog_rt::uses::take_ended())?;
        count_uses(tx, to, &mixdog_rt::uses::take())?;
        if state.noted != from {
            return Ok(());
        }
        state.noted = to;
        for (n, (day, file)) in files.iter().enumerate() {
            put(tx, &format!("{CODE}{day:07}:{to:015}:{n:05}"), file)?;
        }
        Ok(())
    })
}

/// The published file called `name` as it was received, and the last answer for it.
pub fn kept(conn: &Connection, name: &str) -> Result<(Option<String>, Option<Asked>)> {
    Ok((get(conn, &format!("{PUBLISHED}{name}"))?, get(conn, &format!("{ASKED}{name}"))?))
}

/// The server answered for the file called `name`, with `file` where it is another than the one kept. Of the files of days
/// [`MOST_DAYS`] and [`MOST_BYTES`] stay, those answered for last.
pub fn keep(conn: &mut Connection, name: &str, file: Option<&str>, asked: &Asked) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    put(&tx, &format!("{ASKED}{name}"), asked)?;
    if asked.settled == Some(false) {
        delete(&tx, &format!("{PUBLISHED}{name}"))?;
    }
    if let Some(file) = file {
        put(&tx, &format!("{PUBLISHED}{name}"), &file)?;
        bound_days(&tx, name)?;
    }
    Ok(tx.commit()?)
}

/// The file called `newest` stays in any case. A day that has none for good takes no file's place.
fn bound_days(conn: &Connection, newest: &str) -> Result<()> {
    let days: Vec<(Asked, String, i64)> = conn
        .prepare_cached(
            "SELECT substr(a.key,length(?1)+1), a.value, coalesce(octet_length(p.value),0) FROM metadata a
             LEFT JOIN metadata p ON p.key=?2||substr(a.key,length(?1)+1) WHERE a.key>=?1||'2' AND a.key<?1||'3'",
        )?
        .query_map([ASKED, PUBLISHED], |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?)))?
        .map(|row| {
            let (name, asked, size) = row?;
            Ok((serde_json::from_str(&asked).unwrap_or_default(), name, size))
        })
        .collect::<Result<_>>()?;
    let files = days.into_iter().filter(|(asked, ..)| asked.settled != Some(false));
    let mut days: Vec<_> = files.map(|(asked, name, size)| (if name == newest { i64::MAX } else { asked.at }, name, size)).collect();
    days.sort_unstable_by(|a, b| b.cmp(a));
    let mut bytes = 0;
    for (n, (_, name, size)) in days.iter().enumerate() {
        bytes += size;
        if n > 0 && (n >= MOST_DAYS || bytes > MOST_BYTES) {
            delete(conn, &format!("{PUBLISHED}{name}"))?;
            delete(conn, &format!("{ASKED}{name}"))?;
        }
    }
    Ok(())
}

/// Runs `change` on the stored consent of `epoch` in one transaction; does nothing when it was withdrawn.
fn within(conn: &mut Connection, epoch: &str, change: impl FnOnce(&Transaction, &mut State) -> Result<()>) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(mut state) = get::<State>(&tx, STATE)?.filter(|state| state.epoch == epoch) else { return Ok(()) };
    let before = state.clone();
    change(&tx, &mut state)?;
    if state != before {
        put(&tx, STATE, &state)?;
    }
    Ok(tx.commit()?)
}

/// Records the consent, with what the last one left behind; one that stands is left as it is. Yesterday stays open too, for a
/// server whose day is behind this PC's: with nothing counted of it, it has no report.
pub fn join(conn: &mut Connection, epoch: &str, now: i64) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get::<State>(&tx, STATE)?.is_none() {
        delete(&tx, RETRY)?;
        let kept = match get::<Kept>(&tx, KEPT)? {
            Some(kept) => {
                outdate(&tx, &kept, now)?;
                kept
            }
            None => {
                [ROW, CODE, SPENT, LOOKED, BASIS].iter().try_for_each(|prefix| delete_all(&tx, prefix))?;
                Kept::default()
            }
        };
        delete(&tx, KEPT)?;
        // The days before are told at once.
        for (day, report) in control(&tx)?.reports {
            put(&tx, &format!("{REPORT}{day:07}"), &Sealed { due: report.due.min(now), revision: next_revision(&tx)?, ..report })?;
        }
        let Kept { ticket, skew, closed, noted } = kept;
        let today = (now + skew).div_euclid(DAY_MS);
        // A day whose rows were summed is not open again.
        let summed = all_bases(&tx)?.into_keys().rfind(|day| *day < today);
        let sealed = summed.map_or(today - 2, |day| day.max(today - 2));
        delete_range(&tx, &basis_key(sealed + 1), &after(BASIS))?;
        let state = State {
            epoch: epoch.to_owned(),
            since: now,
            ticket,
            skew,
            noted: noted.unwrap_or(now),
            back: Some(today - KEPT_DAYS),
            sealed,
            told: None,
            told_before: Vec::new(),
            earlier: true,
            closed,
        };
        put(&tx, STATE, &state)?;
    }
    Ok(tx.commit()?)
}

/// Withdraws the consent: nothing is counted or sent from here on. What was counted waits on this PC for the next one.
pub fn leave(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(state) = get::<State>(&tx, STATE)? {
        count_ends(&tx, mixdog_rt::uses::take_ended())?;
        let State { ticket, skew, noted, closed, .. } = state;
        // One that is under way counts as told.
        for day in &closed {
            delete(&tx, &format!("{REPORT}{day:07}"))?;
        }
        put(&tx, KEPT, &Kept { ticket, skew, closed, noted: Some(noted) })?;
    }
    delete(&tx, STATE)?;
    delete(&tx, RETRY)?;
    Ok(tx.commit()?)
}

/// Deletes what is left of the days that is kept no longer, while nobody takes part.
pub fn age(conn: &mut Connection, now: i64) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get::<State>(&tx, STATE)?.is_none()
        && let Some(kept) = get::<Kept>(&tx, KEPT)?
    {
        outdate(&tx, &kept, now)?;
    }
    Ok(tx.commit()?)
}

fn outdate(conn: &Connection, kept: &Kept, now: i64) -> Result<()> {
    let today = (now + kept.skew).div_euclid(DAY_MS);
    let first = today - EXACT_DAYS;
    delete_range(conn, ROW, &row_key(first * DAY_MS - kept.skew))?;
    for (prefix, first) in [(REPORT, today - LATE_DAYS), (BASIS, today - LATE_DAYS), (CODE, first), (SPENT, first), (LOOKED, first)] {
        delete_range(conn, prefix, &format!("{prefix}{first:07}"))?;
    }
    Ok(())
}

fn waits(conn: &Connection, day: i64) -> Result<bool> {
    Ok(get::<Sealed>(conn, &format!("{REPORT}{day:07}"))?.is_some())
}

/// Whether the server was told of the closed `day`, or its report waits.
fn is_told(conn: &Connection, state: &State, day: i64) -> Result<bool> {
    Ok(state.closed.contains(&day) || waits(conn, day)?)
}

/// Notes that `days` are closed; those with a report are when it is sent ([`hand_over`]).
fn close(conn: &Connection, state: &mut State, days: std::ops::RangeInclusive<i64>) -> Result<()> {
    for day in days {
        if !waits(conn, day)? {
            state.closed.insert(day);
        }
    }
    state.closed.retain(|day| *day >= state.sealed - LATE_DAYS);
    Ok(())
}

/// The report of the closed `day` is about to be sent, and counts as told from here on, whatever becomes of the consent before the
/// answer; `false` where it was withdrawn.
pub fn hand_over(conn: &mut Connection, epoch: &str, day: i64) -> Result<bool> {
    let mut stands = false;
    within(conn, epoch, |_, state| {
        state.closed.insert(day);
        stands = true;
        Ok(())
    })?;
    Ok(stands)
}

/// Keeps a ticket the server issued, and follows the clock its answer told. One that came after the consent was withdrawn waits
/// for the next; one beside another was never used and goes.
pub fn issued(conn: &mut Connection, ticket: Ticket, server_now: Option<i64>, now: i64) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match get::<State>(&tx, STATE)? {
        Some(mut state) if state.ticket.is_none() => {
            state.ticket = Some(ticket);
            if let Some(server_now) = server_now {
                set_clock(&tx, &mut state, server_now, now)?;
            }
            put(&tx, STATE, &state)?;
        }
        None => {
            let mut kept = get::<Kept>(&tx, KEPT)?.unwrap_or_default();
            if kept.ticket.is_none() {
                (kept.ticket, kept.skew) = (Some(ticket), server_now.map_or(0, |server_now| server_now - now));
                put(&tx, KEPT, &kept)?;
            }
        }
        _ => {}
    }
    Ok(tx.commit()?)
}

/// The server does not know the ticket any more, nor what was told under it: the next report asks for another, and the last days
/// are told again.
pub fn forgotten(conn: &mut Connection, epoch: &str, id: &str) -> Result<()> {
    within(conn, epoch, |_, state| {
        if state.ticket.take_if(|ticket| ticket.id == id).is_some() {
            (state.told, state.told_before, state.earlier, state.closed) = (None, Vec::new(), true, BTreeSet::new());
        }
        Ok(())
    })
}

/// Whether `scripts/stats-again.mjs` asked for all days to be told anew.
pub fn is_asked_again(conn: &Connection) -> Result<bool> {
    Ok(conn.prepare_cached("SELECT 1 FROM metadata WHERE key=?1")?.exists([AGAIN])?)
}

/// Does as if the server had been told of no day, the open one included, under the ticket that stands.
pub fn again(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    delete(&tx, AGAIN)?;
    if let Some(state) = get::<State>(&tx, STATE)? {
        delete_all(&tx, REPORT)?;
        delete(&tx, RETRY)?;
        put(&tx, STATE, &State { told: None, told_before: Vec::new(), closed: BTreeSet::new(), ..state })?;
    }
    Ok(tx.commit()?)
}

/// Closes the days up to `last`: their reports wait to be sent. What they were made of goes with the days the server takes no more.
/// Where another core has closed some of them, nothing is done.
pub fn seal(conn: &mut Connection, epoch: &str, from: i64, last: i64, days: &[(i64, Closed)]) -> Result<()> {
    within(conn, epoch, |tx, state| {
        if state.sealed != from || last <= from {
            return Ok(());
        }
        for (day, Closed { report, tasks, basis, goes_back }) in days {
            if let Some(report) = report {
                put(tx, &format!("{REPORT}{day:07}"), &Sealed { revision: next_revision(tx)?, ..report.clone() })?;
            }
            let mut known = spent(tx, *day)?;
            known.extend(tasks.clone());
            put_spent(tx, *day, &known)?;
            keep_basis(tx, state, *day, basis)?;
            let before = basis_key(from);
            if *goes_back
                && *day == from + 1
                && let Some(basis) = get::<Basis>(tx, &before)?
            {
                // Its report lacks what its tasks took since: it is made anew ([`outdated`]).
                put(tx, &before, &Basis { looked: -1, ..basis })?;
            }
        }
        state.sealed = last;
        state.told_before.retain(|told| told.day > last);
        close(tx, state, from + 1..=last)?;
        drop_outdated(tx, state, last)
    })
}

fn next_revision(conn: &Connection) -> Result<u64> {
    let next = get::<u64>(conn, REVISION)?.unwrap_or_default() + 1;
    put(conn, REVISION, &next)?;
    Ok(next)
}

/// A revision for a report of `day`, made after the one with the revision `last`. None when the day was closed or another core
/// told of it meanwhile.
pub fn revise(conn: &mut Connection, epoch: &str, day: i64, last: Option<u64>) -> Result<Option<u64>> {
    let mut revision = None;
    within(conn, epoch, |tx, state| {
        if state.sealed < day && state.told.as_ref().map(|told| told.revision) == last {
            revision = Some(next_revision(tx)?);
        }
        Ok(())
    })?;
    Ok(revision)
}

/// The server has the report `told`, unless it is known to have a later one.
pub fn told(conn: &mut Connection, epoch: &str, told: Told) -> Result<()> {
    within(conn, epoch, |_, state| {
        if state.told.as_ref().is_none_or(|last| last.revision <= told.revision) {
            let day = told.day;
            state.told_before.extend(state.told.replace(told));
            state.told_before.retain(|last| (state.sealed + 1..day).contains(&last.day));
        }
        Ok(())
    })
}

/// The report of the closed `day` is done with, where it is still the one with `revision`.
pub fn settled(conn: &mut Connection, epoch: &str, day: i64, revision: u64) -> Result<()> {
    let key = format!("{REPORT}{day:07}");
    within(conn, epoch, |tx, _| match get::<Sealed>(tx, &key)? {
        Some(report) if report.revision == revision => delete(tx, &key),
        _ => Ok(()),
    })
}

/// Follows the server's clock. While this PC's ran ahead, days were closed too early. The report of the server's own day waits
/// for its end, without what is still to come of it: a closed day is not opened again. Those of days after it go.
pub fn follow_clock(conn: &mut Connection, epoch: &str, server_now: i64, now: i64) -> Result<()> {
    within(conn, epoch, |tx, state| set_clock(tx, state, server_now, now))
}

fn set_clock(tx: &Transaction, state: &mut State, server_now: i64, now: i64) -> Result<()> {
    // The server tells whole seconds, and its answer took its time.
    if (server_now - now - state.skew).abs() <= 60_000 {
        return Ok(());
    }
    state.skew = server_now - now;
    let today = server_now.div_euclid(DAY_MS);
    if state.sealed >= today {
        state.sealed = today;
        state.closed.retain(|day| *day <= today);
        delete_range(tx, &format!("{REPORT}{:07}", today + 1), &after(REPORT))?;
        let early = format!("{REPORT}{today:07}");
        if let Some(report) = get::<Sealed>(tx, &early)? {
            put(tx, &early, &Sealed { due: report.due.max(state.end_of(today)), ..report })?;
        }
    }
    // The open days are told apart from the closed ones by the time alone: the rows of a closed day may not become theirs.
    let open = state.end_of(state.sealed);
    for (day, basis) in all_bases(tx)? {
        if let Some(Rows { from, to, .. }) = basis.rows
            && (day > state.sealed || to > open)
        {
            delete_range(tx, &row_key(from), &row_key(to))?;
            delete(tx, &basis_key(day))?;
        }
    }
    delete_range(tx, &row_key(state.end_of(today)), &after(ROW))
}

/// Nothing is asked before `retry`; the closed day whose report was not taken, if it was one, waits on.
pub fn retry(conn: &mut Connection, epoch: &str, untaken: Option<i64>, retry: Retry) -> Result<()> {
    within(conn, epoch, |tx, state| {
        if let Some(day) = untaken {
            state.closed.remove(&day);
        }
        if retry == Retry::default() { delete(tx, RETRY) } else { put(tx, RETRY, &retry) }
    })
}

/// What holds the requests back after a failure.
pub fn waiting(conn: &Connection) -> Result<Option<Retry>> {
    get(conn, RETRY)
}

/// Puts `sooner` in the place of `retry`, while that one stands.
pub fn hasten(conn: &mut Connection, retry: Retry, sooner: Retry) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get(&tx, RETRY)? == Some(retry) {
        put(&tx, RETRY, &sooner)?;
    }
    Ok(tx.commit()?)
}

#[derive(Serialize, Deserialize)]
struct Lease {
    by: String,
    until: i64,
}

/// Takes or renews the right to talk to the server; `false` while another core has it.
pub fn claim(conn: &mut Connection, by: &str, now: i64) -> Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // One that ends later than a lease can was written by a clock that has been set since.
    let taken = get::<Lease>(&tx, LEASE)?.is_some_and(|lease| lease.by != by && lease.until > now && lease.until <= now + LEASE_MS);
    if !taken {
        put(&tx, LEASE, &Lease { by: by.to_owned(), until: now + LEASE_MS })?;
    }
    tx.commit()?;
    Ok(!taken)
}

pub fn release(conn: &mut Connection, by: &str) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get::<Lease>(&tx, LEASE)?.is_some_and(|lease| lease.by == by) {
        delete(&tx, LEASE)?;
    }
    Ok(tx.commit()?)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn earlier_requests_are_read_in_portions_each_once_and_whole_moments() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        let route = json!(["openai", "m", "api", "cli", "catalog", r#"{"outputTokensKnown":false}"#, "live", 0]).to_string();
        conn.execute("INSERT INTO usage_routes VALUES (1,?1)", [route]).unwrap();
        conn.execute("INSERT INTO usage_sessions VALUES (1,'s')", []).unwrap();
        for n in 0..PORTION as i64 + 3 {
            // The end of the first portion is in the middle of a moment.
            let (id, ts) = (crate::append::encode_usage_id(&format!("{n:064x}")), n.min(PORTION as i64 - 2));
            conn.execute("INSERT INTO usage_events VALUES (?1,?2,20260101,1,1,1,1,1,0,0.5,9)", params![id, ts]).unwrap();
        }
        let (first, next) = earlier(&conn, 0, i64::MAX, true).unwrap();
        let (second, end) = earlier(&conn, next.unwrap(), i64::MAX, true).unwrap();
        assert_eq!((first.len(), second.len(), end), (PORTION - 2, 5, None));
        let ids: std::collections::BTreeSet<_> = first.iter().chain(&second).map(|request| request.id.clone()).collect();
        assert_eq!((ids.len(), ids.first().unwrap().len()), (PORTION + 3, 64));
        let row = &first[0].row;
        assert_eq!((row.thread.as_str(), row.request, row.tokens, row.speed, row.usd), ("s", true, None, None, Some(0.5)));
    }

    #[test]
    fn an_attempt_that_was_given_up_is_no_request_of_the_days_before() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        let route = json!(["anthropic-oauth", "m", "oauth", "lead", "catalog", "{}", "live", 0]).to_string();
        conn.execute("INSERT INTO usage_routes VALUES (1,?1)", [route]).unwrap();
        conn.execute("INSERT INTO usage_sessions VALUES (1,'s')", []).unwrap();
        for (ts, id) in [(1, "a:abandoned:0"), (2, "a")] {
            let id = crate::append::encode_usage_id(id);
            conn.execute("INSERT INTO usage_events VALUES (?1,?2,20260101,1,1,10,1,1,0,0.5,9)", params![id, ts]).unwrap();
        }
        let (found, _) = earlier(&conn, 0, i64::MAX, true).unwrap();
        let told = |request: &Earlier| (request.abandoned, request.row.request, request.row.tokens);
        assert_eq!(found.iter().map(told).collect::<Vec<_>>(), [(true, false, Some(11.0)), (false, true, Some(11.0))]);
        assert_eq!(made(&conn, 0, i64::MAX).unwrap(), (vec![Made { at: 2, session: 1, route: 1 }], None));
    }

    #[test]
    fn a_step_that_only_waited_after_a_fallback_is_no_request_of_the_days_before() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        conn.execute("INSERT INTO usage_sessions VALUES (1,'s')", []).unwrap();
        for (route, source) in [(1, "subscription"), (2, NO_USAGE_COST_SOURCE)] {
            let route_of = json!(["acp-antigravity", "m", "oauth", "lead", source, "{}", "live", 0]).to_string();
            conn.execute("INSERT INTO usage_routes VALUES (?1,?2)", params![route, route_of]).unwrap();
        }
        for (id, ts, route, status) in [("step", 1, 2, "substituted"), ("answered", 2, 1, "substituted"), ("failed", 3, 2, "failed")] {
            let id = crate::append::encode_usage_id(id);
            conn.execute("INSERT INTO usage_events VALUES (?1,?2,20260101,?3,1,10,100,1,0,0.5,9)", params![id, ts, route]).unwrap();
            conn.execute("INSERT INTO usage_requests VALUES (?1,?2,'m',?3,1,NULL,NULL)", params![id, ts, status]).unwrap();
        }
        let (found, _) = earlier(&conn, 0, i64::MAX, true).unwrap();
        assert_eq!(found.iter().map(|request| request.id.as_str()).collect::<Vec<_>>(), ["answered", "failed"]);
    }

    #[test]
    fn what_was_used_without_a_request_is_kept_at_its_time_while_the_person_takes_part() {
        let mut conn = closed_up_to(100);
        let noted = 101 * DAY_MS + 5;
        mixdog_rt::uses::listen(true);
        mixdog_rt::uses::note("notion");
        note_code(&mut conn, "e", noted - 1, noted, &[]).unwrap();
        mixdog_rt::uses::note("office");
        for _core in 0..2 {
            note_ends(&mut conn, noted + 9).unwrap();
        }
        let rows = |conn: &Connection| {
            let mut rows = Vec::new();
            counted_between(conn, 101 * DAY_MS, 102 * DAY_MS, |at, row| rows.push((at, row))).unwrap();
            rows
        };
        let used = |id: &str| Counted { used: vec![id.to_owned()], ..Counted::default() };
        assert_eq!(rows(&conn), [(noted, used("notion")), (noted + 9, used("office"))]);

        leave(&mut conn).unwrap();
        mixdog_rt::uses::note("office");
        note_ends(&mut conn, noted + 10).unwrap();
        assert_eq!(rows(&conn).len(), 2);
    }

    #[test]
    fn the_files_of_the_days_answered_for_last_stay_within_a_number_and_a_size() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        let held = |conn: &Connection| {
            let names = |prefix| under(conn, prefix).unwrap().into_iter().map(|(name, _)| name).collect::<Vec<_>>();
            assert_eq!(names(PUBLISHED), names(ASKED));
            names(PUBLISHED)
        };
        let mut answer = |name: &str, at: i64, file: Option<&str>| {
            keep(&mut conn, name, file, &Asked { at, ..Asked::default() }).unwrap();
            held(&conn)
        };
        let day = |n: usize| format!("{}-01-01", 2001 + n);
        answer("30", 0, Some("file"));
        for n in 0..MOST_DAYS {
            answer(&day(n), n as i64 + 1, Some("file"));
        }
        // The first of them is answered for once more, so the second is the one that goes, whichever day is the older one.
        assert_eq!(answer(&day(0), 1000, None).len(), MOST_DAYS + 1);
        let left = answer("2000-12-31", 0, Some("file"));
        assert_eq!((left.len(), left.contains(&day(0)), left.contains(&day(1))), (MOST_DAYS + 1, true, false));

        let large = "a".repeat(MOST_BYTES as usize / 2);
        answer("2000-12-30", 1001, Some(&large));
        assert_eq!(answer("2000-12-29", 1002, Some(&large)), ["2000-12-29", "30"]);
        assert_eq!(answer("7", 1003, Some(&large)), ["2000-12-29", "30", "7"]);

        let none = Asked { at: 2000, settled: Some(false), ..Asked::default() };
        for n in 0..MOST_DAYS {
            keep(&mut conn, &day(n), None, &none).unwrap();
        }
        keep(&mut conn, "2000-12-28", Some("file"), &Asked::default()).unwrap();
        let is_held = |conn: &Connection, name: &str| kept(conn, name).unwrap().0.is_some();
        assert!(is_held(&conn, "2000-12-29") && is_held(&conn, "2000-12-28"));
        keep(&mut conn, "2000-12-29", None, &none).unwrap();
        assert_eq!((is_held(&conn, "2000-12-29"), kept(&conn, "2000-12-29").unwrap().1), (false, Some(none)));
    }

    /// A consent with a ticket, begun at noon of day 100, whose days up to `last` are closed: each has two requests.
    fn closed_up_to(last: i64) -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        let noon = 100 * DAY_MS + DAY_MS / 2;
        join(&mut conn, "e", noon).unwrap();
        issued(&mut conn, Ticket { id: "t".to_owned(), secret: "s".to_owned() }, None, noon).unwrap();
        begin(&mut conn, "e", 99).unwrap();
        for day in 100..=last {
            for at in [1, 2] {
                put(&conn, &format!("{}:{at}", row_key(day * DAY_MS + at)), &Counted { turn: "turn".to_owned(), ..Counted::default() }).unwrap();
            }
            seal(&mut conn, "e", day - 1, day, &[(day, closed(3))]).unwrap();
        }
        conn
    }

    fn closed(measure: u32) -> Closed {
        let report = Some(Sealed { body: format!("measured by {measure}"), due: 0, revision: 0 });
        Closed { report, basis: Basis { measure, stood: "stood".to_owned(), ..Basis::default() }, ..Closed::default() }
    }

    fn days(conn: &Connection) -> Vec<i64> {
        bases(conn, |_, _| Ok(true)).unwrap().into_keys().collect()
    }

    fn rows(conn: &Connection) -> usize {
        under(conn, ROW).unwrap().len()
    }

    #[test]
    fn what_a_report_was_made_of_stays_while_the_server_takes_its_day_whoever_leaves() {
        let mut conn = closed_up_to(110);
        assert_eq!((days(&conn), rows(&conn)), ((104..=110).collect(), 14));
        let state = control(&conn).unwrap().state.unwrap();
        let mut open = 0;
        counted(&conn, &state, 111, |_, _| open += 1).unwrap();
        assert_eq!(open, 0, "a closed day is not counted again");

        let now = 111 * DAY_MS;
        leave(&mut conn).unwrap();
        age(&mut conn, now + DAY_MS).unwrap();
        assert_eq!((days(&conn), rows(&conn)), ((105..=110).collect(), 12));
        join(&mut conn, "f", now + DAY_MS).unwrap();
        assert_eq!((days(&conn), control(&conn).unwrap().state.unwrap().sealed), ((105..=110).collect(), 110));
        leave(&mut conn).unwrap();
        for (after, left) in [(EXACT_DAYS, 11), (LATE_DAYS, 0)] {
            age(&mut conn, now + (after + 1) * DAY_MS).unwrap();
            assert_eq!((under(&conn, BASIS).unwrap().len(), rows(&conn)), (left, 0));
        }

        // The build before this one deletes the rows of the days it closes, and knows nothing of the rest.
        let conn = closed_up_to(102);
        delete_range(&conn, ROW, &row_key(102 * DAY_MS)).unwrap();
        assert_eq!(days(&conn), [102]);
    }

    #[test]
    fn a_closed_day_is_told_anew_once_for_a_way_of_measuring() {
        let mut conn = closed_up_to(101);
        let told = |conn: &Connection| control(conn).unwrap().reports.into_iter().map(|(day, report)| (day, report.body, report.revision)).collect::<Vec<_>>();
        let basis = bases(&conn, |day, _| Ok(day == 100)).unwrap().remove(&100).unwrap();
        let anew = Closed { basis: Basis { rows: basis.rows, ..closed(4).basis }, ..closed(4) };
        hand_over(&mut conn, "e", 100).unwrap();
        settled(&mut conn, "e", 100, 1).unwrap();
        for epoch in ["withdrawn", "e", "e"] {
            retell(&mut conn, epoch, 100, &anew).unwrap();
        }
        assert_eq!(told(&conn), [(100, "measured by 4".to_owned(), 3), (101, "measured by 3".to_owned(), 2)]);
        // The answer to the report before it does not settle it, and one that waits is kept at leaving.
        settled(&mut conn, "e", 100, 1).unwrap();
        leave(&mut conn).unwrap();
        assert_eq!(told(&conn).len(), 2);
        join(&mut conn, "f", 102 * DAY_MS).unwrap();
        assert_eq!(told(&conn)[0], (100, "measured by 4".to_owned(), 4));
        let state = control(&conn).unwrap().state.unwrap();
        assert_eq!(outdated(&conn, &state, 4, 0..=200).unwrap().into_keys().collect::<Vec<_>>(), [101]);
    }

    #[test]
    fn the_closed_days_are_told_again_once_under_another_ticket() {
        let mut conn = closed_up_to(101);
        for (day, revision) in [(100, 1), (101, 2)] {
            hand_over(&mut conn, "e", day).unwrap();
            settled(&mut conn, "e", day, revision).unwrap();
        }
        let again = |conn: &Connection| outdated(conn, &control(conn).unwrap().state.unwrap(), 3, 0..=200).unwrap();
        assert_eq!(again(&conn).len(), 0);
        forgotten(&mut conn, "e", "t").unwrap();
        begin(&mut conn, "e", 101).unwrap();
        let days = again(&conn);
        assert_eq!(days.keys().copied().collect::<Vec<_>>(), [100, 101]);
        for (day, basis) in days {
            retell(&mut conn, "e", day, &Closed { basis, ..closed(3) }).unwrap();
        }
        assert_eq!((again(&conn).len(), control(&conn).unwrap().reports.len()), (0, 2));
    }

    #[test]
    fn what_a_task_took_is_renewed_where_the_open_day_tells_of_its_code() {
        let mut conn = closed_up_to(106);
        let tasks = |usd: f64| Tasks::from([("turn".to_owned(), Spent { usd: Some(usd), ..Spent::default() })]);
        put(&conn, &format!("{LOOKED}{:07}", 107), &Looked { standing: Vec::new(), tasks: tasks(1.0) }).unwrap();
        told(&mut conn, "e", Told { day: 107, at: 0, revision: 9, rows: 0, ended: true, looked: 1, plans: String::new(), planned: 0, body: String::new() })
            .unwrap();
        let rows = bases(&conn, |day, _| Ok(day == 106)).unwrap()[&106].rows;
        let anew = Closed { tasks: tasks(2.0), basis: Basis { rows, ..closed(4).basis }, ..closed(4) };
        retell(&mut conn, "e", 106, &anew).unwrap();
        assert_eq!(looked(&conn, 107).unwrap().tasks, tasks(2.0));
        assert_eq!(control(&conn).unwrap().state.unwrap().told.unwrap().looked, -1, "to be told again");
    }

    #[test]
    fn a_noted_file_is_looked_at_once_after_a_day_and_its_task_goes_with_the_last() {
        let mut conn = closed_up_to(100);
        let at = 100 * DAY_MS + 5;
        let file = |turn: &str, last: i64| Written { turn: turn.to_owned(), last, ..Written::default() };
        let now = 100 * DAY_MS + DAY_MS / 2;
        note_code(&mut conn, "e", now, now, &[(100, file("a", at)), (100, file("a", at + 9)), (100, file("nobody", at)), (101, file("a", at + DAY_MS))])
            .unwrap();
        put_spent(&conn, 100, &Tasks::from([("a".to_owned(), Spent::default())])).unwrap();
        let state = control(&conn).unwrap().state.unwrap();
        (99..=100).for_each(|day| note_back(&mut conn, "e", day, &[], Tasks::new()).unwrap());
        assert_eq!(due(&conn, &state, at + DAY_MS - 1).unwrap(), []);
        let first = due(&conn, &state, at + DAY_MS).unwrap();
        assert_eq!(first.iter().map(|due| (due.file.turn.as_str(), due.wanted)).collect::<Vec<_>>(), [("a", true), ("nobody", false)]);
        let stood = |due: Due| (due.clone(), due.wanted.then(|| Standing { turn: due.file.turn, path: String::new(), written: 2, kept: 1, of: 4, measure: 0 }));
        for _core in 0..2 {
            note_looked(&mut conn, "e", 100, first.iter().cloned().map(stood).collect()).unwrap();
        }
        assert_eq!((looked(&conn, 101).unwrap().standing.len(), spent(&conn, 100).unwrap().len()), (1, 1));
        let last = due(&conn, &state, at + 9 + 2 * DAY_MS).unwrap();
        assert_eq!(last.len(), 1, "the day it was written has to be summed");
        note_looked(&mut conn, "e", 100, last.into_iter().map(stood).collect()).unwrap();
        assert_eq!((looked(&conn, 101).unwrap().standing.len(), spent(&conn, 100).unwrap().len()), (2, 0));
        assert_eq!(wrote(&conn, 100).unwrap(), BTreeSet::from(["a".to_owned()]));
    }

    #[test]
    fn rows_of_a_closed_day_do_not_become_those_of_an_open_one_when_the_clock_is_set() {
        let mut conn = closed_up_to(102);
        // The PC's clock was set back by six hours: the end of the last closed day comes again.
        let now = 103 * DAY_MS;
        follow_clock(&mut conn, "e", now + DAY_MS / 4, now).unwrap();
        assert_eq!((days(&conn), rows(&conn)), (vec![100, 101], 4));
    }

    #[test]
    fn output_is_unmeasured_only_by_the_flag_of_the_rates_however_they_are_written() {
        let timed = |rates: serde_json::Value, wrote_ms: Option<f64>| {
            let row: UsageRecord = serde_json::from_value(json!({
                "id": "a", "ts": 1, "day": "2026-01-01", "provider": "openai", "model": "m", "kind": "api", "sessionId": "s", "sourceType": "lead",
                "input": 10.0, "output": 5.0, "cacheRead": 0.0, "cacheWrite": 0.0, "costUsd": null, "costSource": "catalog", "rates": rates,
                "origin": "live", "durationMs": 100.0,
            }))
            .unwrap();
            let counted = Counted::of(&row, &ShareTag { wrote_ms, ..ShareTag::default() }, Vec::new());
            (counted.tokens, counted.speed)
        };
        let counted = |rates| timed(rates, None);
        let measured = (Some(15.0), Some((5.0, 100.0)));
        for unmeasured in [r#"{"outputTokensKnown":false}"#, r#"{ "input": 1, "outputTokensKnown" : false }"#] {
            assert_eq!(counted(json!(unmeasured)), (None, None), "{unmeasured}");
        }
        for rates in [json!(null), json!(r#"{"outputTokensKnown":true}"#), json!(r#"{"asked":{"outputTokensKnown":false}}"#), json!("not JSON")] {
            assert_eq!(counted(rates.clone()), measured, "{rates}");
        }
        // Of a request that waited for tools the time it was written in alone counts, where that is known.
        assert_eq!(timed(json!(null), Some(40.0)), (Some(15.0), Some((5.0, 40.0))));
        assert_eq!(timed(json!(null), Some(0.0)), (Some(15.0), None));
    }
}
