//! What the shared statistics keep in the ledger: the consent, the requests counted for the next reports and the reports waiting
//! to be sent, the ticket for taking part again, and the last published files. After a leaving, what was counted stays as long as
//! its day can still be told ([`age`]), for joining again.
//!
//! All of it is rows of `metadata` under `share:`, so an earlier release opens the ledger as before and leaves them alone.
//! A request is counted by one insert inside the transaction that records it, which adds nothing while there is no consent.
//! Every change here is one immediate transaction: several cores may share the ledger, and each decides from what is stored.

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
pub const LATE_DAYS: i64 = 7;
/// A lease nobody renewed for this long is free: its holder ended without giving it back.
const LEASE_MS: i64 = 120_000;

const STATE: &str = "share:ctl:state";
const RETRY: &str = "share:ctl:retry";
const LEASE: &str = "share:ctl:lease";
/// The number of the last report. It only grows, over a leaving too, so of two reports of a day the later one is known.
const REVISION: &str = "share:ctl:revision";
/// [`Kept`]
const KEPT: &str = "share:ctl:kept";
const REPORT: &str = "share:out:";
const PUBLISHED: &str = "share:pub:";
/// [`Asked`]
const ASKED: &str = "share:asked:";
const ROW: &str = "share:row:";
/// [`Written`], by day.
const CODE: &str = "share:code:";
/// The tasks of a closed day that wrote code: turn -> [`Spent`].
const SPENT: &str = "share:spent:";
/// [`Measured`]
const MEASURED: &str = "share:ctl:measured";
/// What an agent wrote is looked at again this many days later.
pub const KEPT_DAYS: i64 = 7;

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
    /// The task the request belongs to.
    pub turn: String,
    /// The change record of the task's turn is kept under it.
    pub checkpoint: String,
    /// The row is the request's outcome, not an attempt it gave up or one the user cancelled.
    pub request: bool,
    /// How long the task has taken so far.
    pub task_ms: Option<f64>,
}

/// A request as it is counted; a figure that was not measured is absent. With `ended` it is none, but the end a task came to
/// by itself, after `task_ms`.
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
    /// Output and run time of a request that measured both (the pair tokens per second are made of).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<(f64, f64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_ms: Option<f64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
    /// The extensions and connectors used since the request counted before it.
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
            checkpoint: tag.checkpoint.clone(),
            request: tag.request,
            failed: row.status == "failed",
            usd: row.cost_usd,
            ttft_ms: row.ttft_ms.filter(|ms| *ms > 0.0),
            task_ms: tag.task_ms,
            used: used.into_iter().map(str::to_owned).collect(),
            ..Self::measured(row.provider.clone(), row.model.clone(), output_known, row.input + row.cache_write, row.output, row.duration_ms)
        }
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

/// The tasks that ended since: their run ends after its last request is counted, so they ride on the next write.
fn count_ends(tx: &Transaction, ended: Vec<mixdog_rt::uses::Ended>) -> Result<()> {
    ended.into_iter().try_for_each(|end| {
        let id = format!("end:{}", end.turn);
        insert(tx, end.at, &id, &Counted { turn: end.turn, ended: true, task_ms: Some(end.ms as f64), ..Counted::default() })
    })
}

/// Notes them when the core stops and no write comes after.
pub fn note_ends(conn: &mut Connection) -> Result<()> {
    let ended = mixdog_rt::uses::take_ended();
    if ended.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get::<State>(&tx, STATE)?.is_some() {
        count_ends(&tx, ended)?;
    }
    Ok(tx.commit()?)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub id: String,
    pub secret: String,
}

/// What a consent leaves behind: joining again goes on with the ticket, so that the server replaces what it has of a day, and with
/// the rest, so that it says no less of it.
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
    /// [`State::noted`]; none in what an earlier build left.
    #[serde(default)]
    noted: Option<i64>,
    /// [`State::measured`]
    #[serde(default)]
    measured: i64,
    /// [`State::told`]
    #[serde(default)]
    told: Option<Told>,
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
    /// The last day (UTC, by the server's clock) that is closed: nothing of it is counted or reported again.
    pub sealed: i64,
    /// The last report the server took of a day that was not over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<Told>,
    /// [`State::told`] of the consent before this one, until the days before are told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Told>,
    /// The last day whose report has its [`Measured`].
    #[serde(default)]
    pub measured: i64,
    /// What was used before the consent, or told under a ticket that was lost, is still to be told ([`earlier`]). No day is closed
    /// until then.
    #[serde(default)]
    pub earlier: bool,
    /// The last days whose closed report was handed to the network under the ticket, or needed none. None in a consent an earlier
    /// build began ([`closed_days`]).
    #[serde(default)]
    pub closed: Option<BTreeSet<i64>>,
}

impl State {
    pub fn day_of(&self, ts: i64) -> i64 {
        (ts + self.skew).div_euclid(DAY_MS)
    }

    /// When `day` ends, by this PC's clock.
    pub fn end_of(&self, day: i64) -> i64 {
        (day + 1) * DAY_MS - self.skew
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
    /// It has the code of the week before.
    #[serde(default)]
    pub code: bool,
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
    /// Given by [`seal`]; 0 in one an earlier build closed.
    #[serde(default)]
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retry {
    /// Nothing is asked of the server before.
    pub at: i64,
    pub tries: u32,
}

/// The lines an agent wrote into a file in one task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub turn: String,
    /// The task was at work since.
    pub at: i64,
    /// The repository's common Git folder, and the branch and commit that were checked out.
    pub repo: String,
    pub branch: String,
    pub base: String,
    /// Below the top of the work tree.
    pub path: String,
    /// A short hash of each line, no text of it.
    pub lines: String,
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
}

/// What stood of the code of the week before when it was looked at for the report of `day`: every report of the day has this.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Measured {
    pub day: i64,
    pub standing: Vec<Standing>,
    pub tasks: Tasks,
}

/// What a day leaves behind when it closes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Closed {
    pub report: Option<Sealed>,
    /// Those that wrote code.
    pub tasks: Tasks,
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
fn counted_between(conn: &Connection, from: i64, to: i64, mut each: impl FnMut(i64, Counted)) -> Result<()> {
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
    let mut count = conn.prepare_cached("SELECT COUNT(*) FROM metadata WHERE key>=?1 AND key<?2")?;
    Ok(count.query_row([row_key(state.end_of(day - 1)), row_key(state.end_of(day))], |r| r.get(0))?)
}

/// Whether anything was counted since `from`.
pub fn any_since(conn: &Connection, from: i64) -> Result<bool> {
    Ok(conn.prepare_cached("SELECT 1 FROM metadata WHERE key>=?1 AND key<?2 LIMIT 1")?.exists([row_key(from), after(ROW)])?)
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
/// is counted already is left out.
pub fn earlier(conn: &Connection, from: i64, to: i64) -> Result<(Vec<Earlier>, Option<i64>)> {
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
        // A step that only waits has no usage and is none; its request is recorded when it is answered.
        if part(6) != "live" || (part(4) == NO_USAGE_COST_SOURCE && status == "completed") {
            continue;
        }
        let id = decode_usage_id(row.get_ref(1)?.as_blob().unwrap_or_default());
        if conn.prepare_cached("SELECT 1 FROM metadata WHERE key=?1")?.exists([format!("{}:{id}", row_key(last))])? {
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

/// Counts requests made before the consent on the day it was given: time, id and row. One that is counted already is not again.
pub fn count_earlier(conn: &mut Connection, epoch: &str, rows: &[(i64, String, Counted)]) -> Result<()> {
    within(conn, epoch, |tx, state| if state.earlier { rows.iter().try_for_each(|(at, id, row)| insert(tx, *at, id, row)) } else { Ok(()) })
}

/// Keeps the reports of the `days` up to `last`, those before the open one, for sending at once, and what a later look at their
/// code needs. That happens once.
pub fn tell_earlier(conn: &mut Connection, epoch: &str, last: i64, days: &[(i64, Closed)]) -> Result<()> {
    within(conn, epoch, |tx, state| {
        if !std::mem::take(&mut state.earlier) {
            return Ok(());
        }
        state.before = None;
        for (day, Closed { report, tasks }) in days {
            // One that waits since the day was counted says more.
            if let Some(report) = report
                && !waits(tx, *day)?
            {
                put(tx, &format!("{REPORT}{day:07}"), &Sealed { revision: next_revision(tx)?, ..report.clone() })?;
            }
            if !tasks.is_empty() && spent(tx, *day)?.is_empty() {
                put(tx, &format!("{SPENT}{day:07}"), tasks)?;
            }
        }
        state.sealed = state.sealed.max(last);
        close(tx, state, last - LATE_DAYS + 1..=last)?;
        delete_range(tx, ROW, &row_key(state.end_of(last)))
    })
}

/// The last [`note_measured`] of this consent.
pub fn measured(conn: &Connection) -> Result<Option<Measured>> {
    get(conn, MEASURED)
}

/// Keeps what was measured for the reports of an open day, unless another core has or the day was closed.
pub fn note_measured(conn: &mut Connection, epoch: &str, measured: &Measured) -> Result<()> {
    within(conn, epoch, |tx, state| {
        if measured.day <= state.measured.max(state.sealed) {
            return Ok(());
        }
        state.measured = measured.day;
        put(tx, MEASURED, measured)
    })
}

/// Notes the code written between `from` and `to`, unless another core has, and the tasks of this one that ended.
pub fn note_code(conn: &mut Connection, epoch: &str, from: i64, to: i64, files: &[(i64, Written)]) -> Result<()> {
    within(conn, epoch, |tx, state| {
        count_ends(tx, mixdog_rt::uses::take_ended())?;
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

/// The published file of `period` as it was received, and the last answer for it.
pub fn kept(conn: &Connection, period: u32) -> Result<(Option<String>, Option<Asked>)> {
    Ok((get(conn, &format!("{PUBLISHED}{period}"))?, get(conn, &format!("{ASKED}{period}"))?))
}

/// The server answered for the file of `period`, with `file` where it is another than the one kept.
pub fn keep(conn: &mut Connection, period: u32, file: Option<&str>, asked: &Asked) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(file) = file {
        put(&tx, &format!("{PUBLISHED}{period}"), &file)?;
    }
    put(&tx, &format!("{ASKED}{period}"), asked)?;
    Ok(tx.commit()?)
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
            Some(mut kept) => {
                outdate(&tx, &mut kept, now)?;
                kept
            }
            None => {
                delete(&tx, MEASURED)?;
                [ROW, CODE, SPENT].iter().try_for_each(|prefix| delete_all(&tx, prefix))?;
                Kept::default()
            }
        };
        delete(&tx, KEPT)?;
        // The days before are told at once.
        for (day, report) in control(&tx)?.reports {
            put(&tx, &format!("{REPORT}{day:07}"), &Sealed { due: report.due.min(now), revision: next_revision(&tx)?, ..report })?;
        }
        let Kept { ticket, skew, closed, noted, measured, told } = kept;
        let state = State {
            epoch: epoch.to_owned(),
            since: now,
            ticket,
            skew,
            noted: noted.unwrap_or(now),
            sealed: (now + skew).div_euclid(DAY_MS) - 2,
            told: None,
            before: told,
            measured,
            earlier: true,
            closed: Some(closed),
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
        let closed = closed_days(&tx, &state)?;
        // One that is under way counts as told.
        for day in &closed {
            delete(&tx, &format!("{REPORT}{day:07}"))?;
        }
        let State { ticket, skew, noted, measured, told, before, .. } = state;
        put(&tx, KEPT, &Kept { ticket, skew, closed, noted: Some(noted), measured, told: told.or(before) })?;
    }
    delete(&tx, STATE)?;
    delete(&tx, RETRY)?;
    Ok(tx.commit()?)
}

/// Deletes what is left of the days that can be told no more, while nobody takes part.
pub fn age(conn: &mut Connection, now: i64) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get::<State>(&tx, STATE)?.is_none()
        && let Some(mut kept) = get::<Kept>(&tx, KEPT)?
    {
        let told = kept.told.is_some();
        outdate(&tx, &mut kept, now)?;
        if told != kept.told.is_some() {
            put(&tx, KEPT, &kept)?;
        }
    }
    Ok(tx.commit()?)
}

fn outdate(conn: &Connection, kept: &mut Kept, now: i64) -> Result<()> {
    let first = (now + kept.skew).div_euclid(DAY_MS) - LATE_DAYS;
    delete_range(conn, ROW, &row_key(first * DAY_MS - kept.skew))?;
    for prefix in [REPORT, CODE, SPENT] {
        delete_range(conn, prefix, &format!("{prefix}{first:07}"))?;
    }
    if kept.measured < first {
        delete(conn, MEASURED)?;
    }
    kept.told.take_if(|told| told.day < first);
    Ok(())
}

fn waits(conn: &Connection, day: i64) -> Result<bool> {
    Ok(get::<Sealed>(conn, &format!("{REPORT}{day:07}"))?.is_some())
}

fn closed_days(conn: &Connection, state: &State) -> Result<BTreeSet<i64>> {
    if let Some(closed) = &state.closed {
        return Ok(closed.clone());
    }
    without_waiting(conn, state.day_of(state.since).max(state.sealed - LATE_DAYS)..=state.sealed)
}

fn without_waiting(conn: &Connection, days: std::ops::RangeInclusive<i64>) -> Result<BTreeSet<i64>> {
    let mut without = BTreeSet::new();
    for day in days {
        if !waits(conn, day)? {
            without.insert(day);
        }
    }
    Ok(without)
}

/// Notes that `days` are closed; those with a report are when it is sent ([`hand_over`]).
fn close(conn: &Connection, state: &mut State, days: std::ops::RangeInclusive<i64>) -> Result<()> {
    let mut closed = closed_days(conn, state)?;
    closed.extend(without_waiting(conn, days)?);
    closed.retain(|day| *day >= state.sealed - LATE_DAYS);
    state.closed = Some(closed);
    Ok(())
}

/// The report of the closed `day` is about to be sent, and counts as told from here on, whatever becomes of the consent before the
/// answer; `false` where it was withdrawn.
pub fn hand_over(conn: &mut Connection, epoch: &str, day: i64) -> Result<bool> {
    let mut stands = false;
    within(conn, epoch, |tx, state| {
        let mut closed = closed_days(tx, state)?;
        closed.insert(day);
        state.closed = Some(closed);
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
            (state.told, state.earlier, state.closed) = (None, true, Some(BTreeSet::new()));
        }
        Ok(())
    })
}

/// Closes the days up to `last`: their reports wait to be sent, and what was counted of them goes, as does the code that was
/// due to be looked at again. Where another core has closed some of them, nothing is done.
pub fn seal(conn: &mut Connection, epoch: &str, from: i64, last: i64, days: &[(i64, Closed)]) -> Result<()> {
    within(conn, epoch, |tx, state| {
        if state.sealed != from || last <= from {
            return Ok(());
        }
        for (day, Closed { report, tasks }) in days {
            if let Some(report) = report {
                put(tx, &format!("{REPORT}{day:07}"), &Sealed { revision: next_revision(tx)?, ..report.clone() })?;
            }
            if !tasks.is_empty() {
                put(tx, &format!("{SPENT}{day:07}"), tasks)?;
            }
        }
        state.sealed = last;
        close(tx, state, from + 1..=last)?;
        for prefix in [CODE, SPENT] {
            delete_range(tx, prefix, &format!("{prefix}{:07}", last - KEPT_DAYS + 1))?;
        }
        delete_range(tx, ROW, &row_key(state.end_of(last)))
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
            state.told = Some(told);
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
        if let Some(closed) = &mut state.closed {
            closed.retain(|day| *day <= today);
        }
        delete_range(tx, &format!("{REPORT}{:07}", today + 1), &after(REPORT))?;
        let early = format!("{REPORT}{today:07}");
        if let Some(report) = get::<Sealed>(tx, &early)? {
            put(tx, &early, &Sealed { due: report.due.max(state.end_of(today)), ..report })?;
        }
    }
    delete_range(tx, &row_key(state.end_of(today)), &after(ROW))
}

/// Nothing is asked before `retry`; the closed day whose report was not taken, if it was one, waits on.
pub fn retry(conn: &mut Connection, epoch: &str, untaken: Option<i64>, retry: Retry) -> Result<()> {
    within(conn, epoch, |tx, state| {
        if let (Some(day), Some(closed)) = (untaken, &mut state.closed) {
            closed.remove(&day);
        }
        if retry == Retry::default() { delete(tx, RETRY) } else { put(tx, RETRY, &retry) }
    })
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
        let (first, next) = earlier(&conn, 0, i64::MAX).unwrap();
        let (second, end) = earlier(&conn, next.unwrap(), i64::MAX).unwrap();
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
        let (found, _) = earlier(&conn, 0, i64::MAX).unwrap();
        let told = |request: &Earlier| (request.abandoned, request.row.request, request.row.tokens);
        assert_eq!(found.iter().map(told).collect::<Vec<_>>(), [(true, false, Some(11.0)), (false, true, Some(11.0))]);
        assert_eq!(made(&conn, 0, i64::MAX).unwrap(), (vec![Made { at: 2, session: 1, route: 1 }], None));
    }

    #[test]
    fn output_is_unmeasured_only_by_the_flag_of_the_rates_however_they_are_written() {
        let counted = |rates: serde_json::Value| {
            let row: UsageRecord = serde_json::from_value(json!({
                "id": "a", "ts": 1, "day": "2026-01-01", "provider": "openai", "model": "m", "kind": "api", "sessionId": "s", "sourceType": "lead",
                "input": 10.0, "output": 5.0, "cacheRead": 0.0, "cacheWrite": 0.0, "costUsd": null, "costSource": "catalog", "rates": rates,
                "origin": "live", "durationMs": 100.0,
            }))
            .unwrap();
            let counted = Counted::of(&row, &ShareTag::default(), Vec::new());
            (counted.tokens, counted.speed)
        };
        let measured = (Some(15.0), Some((5.0, 100.0)));
        for unmeasured in [r#"{"outputTokensKnown":false}"#, r#"{ "input": 1, "outputTokensKnown" : false }"#] {
            assert_eq!(counted(json!(unmeasured)), (None, None), "{unmeasured}");
        }
        for rates in [json!(null), json!(r#"{"outputTokensKnown":true}"#), json!(r#"{"asked":{"outputTokensKnown":false}}"#), json!("not JSON")] {
            assert_eq!(counted(rates.clone()), measured, "{rates}");
        }
    }
}
