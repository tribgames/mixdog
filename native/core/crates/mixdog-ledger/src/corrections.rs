//! What earlier releases stored wrong, corrected once per ledger: [`plan`] reads the records concerned beside the writer,
//! [`apply`] writes a few of them in one transaction, and [`DONE`] is noted once all of them are written.
//!
//! Each correction is decided by what the ledger holds about its record, never by today's price table, and a corrected
//! record is not found again: a correction that was interrupted, or that runs twice, goes on from what is left. Imported
//! records, and days an import or a legacy total has a part in, are left as they are.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Weak;

use serde_json::Map;
use serde_json::Value;

use crate::append::decode_usage_id;
use crate::append::intern;
use crate::db::Connection;
use crate::db::OptionalExtension;
use crate::db::Transaction;
use crate::db::TransactionBehavior;
use crate::db::params;
use crate::error::LedgerError;
use crate::error::Result;
use crate::measure::NO_USAGE_COST_SOURCE;
use crate::measure::is_conversation_source;
use crate::measure::js_number;
use crate::reader::UsageReader;
use crate::repair::Kept;
use crate::repair::Moved;
use crate::repair::kept;
use crate::repair::move_daily;
use crate::repair::note_moved;
use crate::sums::sums_complete;
use crate::writer::UsageWriter;

/// The `metadata` row that says the corrections are done, and what they moved.
pub const DONE: &str = "usageCorrections";

/// Records one transaction corrects, at most: every other write waits for it.
pub const STEP: usize = 64;

/// The price of a request to `grok-4.7-build-fast` per million of input, output and cached input, and with a prompt over
/// [`GROK_LONG_PROMPT`].
const GROK_FAST: [f64; 3] = [4.0, 12.0, 1.0];
const GROK_FAST_LONG: [f64; 3] = [6.0, 18.0, 1.5];
/// What requests with a long prompt were priced at.
const GROK_FAST_LONG_WRONG: [f64; 3] = [8.0, 24.0, 2.0];
const GROK_LONG_PROMPT: f64 = 200_000.0;

/// OpenAI's price of a `priority` request as a multiple of the model's standard one, the same for each kind of token, as
/// published before 2026-12-04. A model that is not here keeps the price it has.
const PRIORITY_TIMES: [(&str, f64); 17] = [
    ("gpt-5.1", 2.0),
    ("gpt-5.2", 2.0),
    ("gpt-5.3-codex", 2.0),
    ("gpt-5.4", 2.0),
    ("gpt-5.4-mini", 2.0),
    ("gpt-5.5", 2.5),
    ("gpt-5.6", 2.0),
    ("gpt-5.6-luna", 2.0),
    ("gpt-5.6-sol", 2.0),
    ("gpt-5.6-terra", 2.0),
    ("gpt-6-astra", 2.0),
    ("gpt-6-luna", 2.0),
    ("gpt-6-sol", 2.0),
    ("gpt-6.1-sol", 2.0),
    ("gpt-6.1-terra", 2.0),
    ("gpt-6.2-astra", 2.0),
    ("gpt-6.2-sol", 2.0),
];

const RATES: [&str; 5] = ["inputCostPerM", "outputCostPerM", "cacheReadCostPerM", "cacheWriteCostPerM", "cacheWrite1hCostPerM"];

/// One record to correct, as it was read.
#[derive(Clone, Debug)]
pub struct Correction {
    id: Vec<u8>,
    route: i64,
    cost: Option<f64>,
    signature: Arc<str>,
    to: To,
}

#[derive(Clone, Debug)]
enum To {
    /// Gone: the record named holds the same search.
    Twin {
        id: Vec<u8>,
        route: i64,
        cost: Option<f64>,
    },
    Priced {
        signature: Arc<str>,
        cost: f64,
        fault: Fault,
    },
    /// Listed as a send that used nothing by itself.
    NoRequest {
        signature: Arc<str>,
    },
}

#[derive(Clone, Copy, Debug)]
enum Fault {
    /// Sent as `priority`, priced as standard: the published multiple of the price it has.
    Priority(f64),
    GrokLongPrompt,
    /// Priced by the model that was asked for, which another provider's replaced.
    GrokOtherModel,
}

impl Correction {
    pub fn name(&self) -> &'static str {
        match &self.to {
            To::Twin { .. } => "twinSearches",
            To::Priced { fault: Fault::Priority(_), .. } => "priority",
            To::Priced { fault: Fault::GrokLongPrompt, .. } => "grokLongPrompt",
            To::Priced { fault: Fault::GrokOtherModel, .. } => "grokOtherModel",
            To::NoRequest { .. } => "parkedPauses",
        }
    }

    /// What the correction moves the stored cost by.
    pub fn moves_usd(&self) -> f64 {
        let cost = if let To::Priced { cost, .. } = &self.to { *cost } else { 0.0 };
        cost - self.cost.unwrap_or(0.0)
    }
}

struct Route {
    id: i64,
    signature: Arc<str>,
    parts: Vec<Value>,
    rates: Map<String, Value>,
}

impl Route {
    fn text(&self, index: usize) -> &str {
        self.parts.get(index).and_then(Value::as_str).unwrap_or("")
    }

    fn rate_text(&self, key: &str) -> &str {
        self.rates.get(key).and_then(Value::as_str).unwrap_or("")
    }

    fn prices(&self) -> [Option<f64>; 5] {
        RATES.map(|key| self.rates.get(key).and_then(Value::as_f64))
    }

    fn with(&self, source: &str, rates: Map<String, Value>) -> Arc<str> {
        let mut parts = self.parts.clone();
        parts[4] = Value::from(source);
        parts[5] = Value::from(mixdog_js::json_stringify(&Value::Object(rates)));
        mixdog_js::json_stringify(&Value::Array(parts)).into()
    }
}

struct Record {
    id: Vec<u8>,
    ts: i64,
    session: i64,
    /// Input, output, cache read and cache write.
    tokens: [f64; 4],
    cache_write_1h: f64,
    cost: Option<f64>,
    duration_ms: f64,
}

impl Record {
    fn prompt(&self) -> f64 {
        self.tokens[0] + self.tokens[2] + self.tokens[3]
    }

    /// The cost at `rates` per million; none when a kind of token the record has is without one.
    fn cost_at(&self, rates: [Option<f64>; 5]) -> Option<f64> {
        let [input, output, cache_read, cache_write] = self.tokens;
        let one_hour = self.cache_write_1h.min(cache_write);
        let amounts = [input, output, cache_read, cache_write - one_hour, one_hour];
        let sum = amounts.iter().zip(rates).filter(|(amount, _)| **amount > 0.0).try_fold(0.0, |sum, (amount, rate)| Some(sum + amount * rate?))?;
        mixdog_js::math::to_fixed(sum / 1_000_000.0, 6).parse().ok()
    }

    fn to(&self, route: &Route, to: To) -> Correction {
        Correction { id: self.id.clone(), route: route.id, cost: self.cost, signature: route.signature.clone(), to }
    }
}

/// Every record to correct, in the order it is to be done: a search stored twice loses its twin before either is priced
/// again, as the same cost is part of what tells them.
pub fn plan(conn: &Connection) -> Result<Vec<Correction>> {
    let source = Source::read(conn)?;
    let mut out = twin_searches(&source)?;
    let twins: HashSet<Vec<u8>> = out.iter().map(|twin| twin.id.clone()).collect();
    wrong_prices(&source, &twins, &mut out)?;
    parked_pauses(&source, &mut out)?;
    Ok(out)
}

struct Source<'a> {
    conn: &'a Connection,
    /// The routes of live records.
    routes: Vec<Route>,
    /// Days an import or a legacy total has a part in.
    imported: HashSet<i64>,
}

impl<'a> Source<'a> {
    fn read(conn: &'a Connection) -> Result<Self> {
        let mut routes = Vec::new();
        let mut stmt = conn.prepare("SELECT id,signature FROM usage_routes WHERE json_extract(signature,'$[6]')='live' ORDER BY id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let signature: String = row.get(1)?;
            let parts: Vec<Value> = serde_json::from_str(&signature)?;
            let rates = parts.get(5).and_then(Value::as_str).map(serde_json::from_str).transpose()?.unwrap_or_default();
            routes.push(Route { id: row.get(0)?, signature: signature.into(), parts, rates });
        }
        let imported = conn
            .prepare("SELECT CAST(REPLACE(day,'-','') AS INTEGER) FROM (SELECT day FROM legacy_days UNION SELECT day FROM daily WHERE imported=1)")?
            .query_map([], |row| row.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(Self { conn, routes, imported })
    }

    /// The records of `route` that `having` lets through.
    fn records(&self, route: &Route, having: &str) -> Result<Vec<Record>> {
        let sql = format!(
            "SELECT e.day,e.id,e.ts,e.session,e.input,e.output,e.cache_read,e.cache_write,COALESCE(c.tokens,0),e.cost_usd,e.duration_ms
             FROM usage_events e LEFT JOIN usage_event_cache_1h c ON c.id=e.id WHERE e.route=?1 {having}"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query([route.id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            if self.imported.contains(&row.get(0)?) {
                continue;
            }
            out.push(Record {
                id: row.get(1)?,
                ts: row.get(2)?,
                session: row.get(3)?,
                tokens: [row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?],
                cache_write_1h: row.get(8)?,
                cost: row.get(9)?,
                duration_ms: row.get(10)?,
            });
        }
        Ok(out)
    }
}

/// Grok's web searches were recorded by the provider's own accounting (without a kind) and by the search's
/// (`native-web-search`), both under the session made for the searches one moment sent. In such a session each record
/// without a kind therefore has one of its own with the kind, written after it with the same tokens and cost; a second
/// search has two of each. Where one of them is left without its own, nothing says which, and all of them stay.
fn twin_searches(source: &Source<'_>) -> Result<Vec<Correction>> {
    type Same<'a> = (i64, &'a str, &'a str, &'a str, [u64; 4], Option<u64>);
    let mut searches: BTreeMap<Same<'_>, [Vec<(&Route, Record)>; 2]> = BTreeMap::new();
    let grok = |route: &&Route| matches!(route.text(0), "grok-oauth" | "xai") && matches!(route.text(3), "" | "native-web-search");
    for route in source.routes.iter().filter(grok) {
        let named = usize::from(!route.text(3).is_empty());
        for record in source.records(route, "AND EXISTS(SELECT 1 FROM usage_sessions s WHERE s.id=e.session AND instr(s.value,':native-web-search:')>0)")? {
            let same = (record.session, route.text(0), route.text(1), route.text(8), record.tokens.map(f64::to_bits), record.cost.map(f64::to_bits));
            searches.entry(same).or_default()[named].push((route, record));
        }
    }
    let mut out = Vec::new();
    for [mut twins, mut named] in searches.into_values() {
        twins.sort_by_key(|(_, record)| record.ts);
        named.sort_by_key(|(_, record)| record.ts);
        let mut named = named.into_iter();
        let pairs: Option<Vec<Correction>> = twins
            .iter()
            .map(|(route, twin)| {
                let (of, own) = named.find(|(_, own)| own.ts >= twin.ts)?;
                Some(twin.to(route, To::Twin { id: own.id, route: of.id, cost: own.cost }))
            })
            .collect();
        out.extend(pairs.into_iter().flatten());
    }
    Ok(out)
}

fn fault_of(route: &Route) -> Option<Fault> {
    let (provider, model, source) = (route.text(0), route.text(1), route.text(4));
    if matches!(provider, "openai" | "openai-oauth") && matches!(source, "subscription" | "catalog") {
        // The API bills a request it served at the standard tier as one, whatever was asked for.
        let served = route.rate_text("serviceTier");
        let standard = served == "flex" || (route.text(2) == "api" && matches!(served, "default" | "provisioned_throughput"));
        if route.rate_text("sentSpeedTier") != "priority" || route.rates.contains_key("requestServiceTier") || standard {
            return None;
        }
        return PRIORITY_TIMES.iter().find(|(id, _)| *id == route.rate_text("pricingModel")).map(|(_, times)| Fault::Priority(*times));
    }
    if provider != "grok-oauth" || model != "grok-4.7-build-fast" {
        return None;
    }
    let [input, output, cache_read, ..] = route.prices();
    if source == "subscription" && [input, output, cache_read] == GROK_FAST_LONG_WRONG.map(Some) {
        return Some(Fault::GrokLongPrompt);
    }
    let other_model = source == "unpriced" && route.text(3) == "memory-cycle" && route.rate_text("pricingModel") == "claude-haiku-5-5";
    (other_model && route.rate_text("unpricedReason") == "model-not-found").then_some(Fault::GrokOtherModel)
}

/// The route's rates as `fault` corrects them for a prompt that is `long` or not; none where they were right.
fn right_rates(route: &Route, fault: Fault, long: bool) -> Option<Map<String, Value>> {
    let mut rates = route.rates.clone();
    let grok = if long { GROK_FAST_LONG } else { GROK_FAST };
    match fault {
        Fault::Priority(times) => {
            rates.insert("requestServiceTier".into(), "priority".into());
            for (key, rate) in RATES.iter().zip(route.prices()).filter_map(|(key, rate)| Some((key, rate?))) {
                rates.insert((*key).into(), js_number(rate * times));
            }
            return Some(rates);
        }
        Fault::GrokLongPrompt if !long => return None,
        Fault::GrokLongPrompt => {}
        Fault::GrokOtherModel => {
            rates.shift_remove("unpricedReason");
            rates.insert("pricingModel".into(), route.text(1).into());
        }
    }
    for (key, rate) in RATES.iter().zip(grok) {
        rates.insert((*key).into(), js_number(rate));
    }
    rates.insert("cacheWriteCostPerM".into(), Value::Null);
    Some(rates)
}

fn wrong_prices(source: &Source<'_>, twins: &HashSet<Vec<u8>>, out: &mut Vec<Correction>) -> Result<()> {
    for (route, fault) in source.routes.iter().filter_map(|route| Some((route, fault_of(route)?))) {
        let source_of_cost = if route.text(4) == "unpriced" { "subscription" } else { route.text(4) };
        let right = [false, true].map(|long| {
            let rates = right_rates(route, fault, long)?;
            let prices = RATES.map(|key| rates.get(key).and_then(Value::as_f64));
            Some((route.with(source_of_cost, rates), prices))
        });
        for record in source.records(route, "")?.into_iter().filter(|record| !twins.contains(&record.id)) {
            // A cost that is not the one of the rates beside it was not made of them.
            let told = match record.cost {
                Some(cost) => record.cost_at(route.prices()).is_some_and(|at| (at - cost).abs() < 1e-6),
                None => matches!(fault, Fault::GrokOtherModel),
            };
            let Some((signature, prices)) = right[usize::from(record.prompt() > GROK_LONG_PROMPT)].as_ref().filter(|_| told) else { continue };
            if let Some(cost) = record.cost_at(*prices) {
                out.push(record.to(route, To::Priced { signature: signature.clone(), cost, fault }));
            }
        }
    }
    Ok(())
}

/// A message given to an Antigravity prompt parked on a tool starts the next prompt and then ends the parked one. Where
/// that one had itself come so, and ended without any usage, its end is no request: the prompts around it have the usage.
/// Such an end is told by its time alone: the prompt before it was still running when it began, and the next had begun
/// when it ended. Any other record without a measurement may be a request, and stays unknown.
fn parked_pauses(source: &Source<'_>, out: &mut Vec<Correction>) -> Result<()> {
    type Turns<'a> = BTreeMap<(i64, &'a str, &'a str), Vec<(&'a Route, Record)>>;
    let mut prompts = Turns::new();
    for route in source.routes.iter().filter(|route| route.text(0) == "acp-antigravity") {
        // A step that only parked has no duration of its own.
        for record in source.records(route, "AND e.duration_ms>0")? {
            prompts.entry((record.session, route.text(3), route.text(8))).or_default().push((route, record));
        }
    }
    let mut none: HashMap<i64, Arc<str>> = HashMap::new();
    for turn in prompts.values_mut() {
        turn.sort_by_key(|(_, record)| record.ts);
        for prompt in turn.windows(3) {
            let [(_, before), (route, record), (_, next)] = prompt else { continue };
            let unmeasured = route.text(4) == "unpriced" && route.rate_text("unpricedReason") == "unmeasured-input";
            let began = |record: &Record| record.ts as f64 - record.duration_ms;
            let within = began(record) < before.ts as f64 && began(next) < record.ts as f64;
            if !unmeasured || !within || record.cost.is_some() || record.tokens != [0.0; 4] {
                continue;
            }
            let signature = none.entry(route.id).or_insert_with(|| {
                let mut rates = route.rates.clone();
                rates.retain(|key, _| !matches!(key.as_str(), "inputTokensKnown" | "outputTokensKnown" | "unpricedReason"));
                route.with(NO_USAGE_COST_SOURCE, rates)
            });
            out.push(record.to(route, To::NoRequest { signature: signature.clone() }));
        }
    }
    Ok(())
}

/// Corrects `step` in one transaction, with the daily totals and the sessions of the days. A record that is no longer as
/// it was planned is left alone; how many were.
pub fn apply(conn: &mut Connection, step: &[Correction]) -> Result<usize> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut left = 0;
    let mut moved = Moved::new();
    let mut touched = BTreeSet::new();
    let mut uncounted: BTreeMap<(String, i64), f64> = BTreeMap::new();
    for correction in step {
        let Correction { id, route, cost, signature, to } = correction;
        let twin_stands = match to {
            To::Twin { id, route, cost } => stored(&tx, id)? == Some((*route, *cost)),
            _ => true,
        };
        if !twin_stands || stored(&tx, id)? != Some((*route, *cost)) {
            left += 1;
            continue;
        }
        let record = kept(&tx, id)?;
        note_moved(&mut moved, signature, *cost, -1, &record);
        match to {
            To::Twin { .. } => {
                for table in ["usage_events", "usage_requests", "usage_request_first_output", "usage_request_requested_provider"] {
                    tx.prepare_cached(&format!("DELETE FROM {table} WHERE id=?1"))?.execute([id])?;
                }
            }
            To::Priced { signature, cost, .. } => rewrite(&tx, id, &record, signature, Some(*cost), &mut moved)?,
            To::NoRequest { signature } => rewrite(&tx, id, &record, signature, None, &mut moved)?,
        }
        let priced = if let To::Priced { cost, .. } = to { Some(*cost) } else { None };
        crate::share::recount(&tx, record.ts, &decode_usage_id(id), |counted| {
            if priced.is_none() {
                (counted.request, counted.tokens, counted.speed, counted.ttft_ms) = (false, Some(0.0), None, None);
            }
            counted.usd = Some(priced.unwrap_or(0.0));
        })?;
        if priced.is_none() && counts_a_session(signature)? {
            *uncounted.entry((record.day.clone(), record.session)).or_default() += record.input + record.output + record.cache_read + record.cache_write;
        }
        touched.insert((record.session, record.day));
    }
    move_daily(&tx, &moved)?;
    for (session, day) in touched {
        tx.prepare_cached("DELETE FROM usage_session_days WHERE session=?1 AND day=CAST(REPLACE(?2,'-','') AS INTEGER) AND turns<=0")?
            .execute(params![session, day])?;
    }
    uncount_sessions(&tx, &uncounted)?;
    tx.commit()?;
    Ok(left)
}

fn stored(tx: &Transaction, id: &[u8]) -> Result<Option<(i64, Option<f64>)>> {
    Ok(tx.prepare_cached("SELECT route,cost_usd FROM usage_events WHERE id=?1")?.query_row([id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
}

fn rewrite<'a>(tx: &Transaction, id: &[u8], record: &Kept, signature: &'a str, cost: Option<f64>, moved: &mut Moved<'a>) -> Result<()> {
    let route = intern(tx, "usage_routes", "signature", signature)?;
    tx.prepare_cached("UPDATE usage_events SET route=?1,cost_usd=?2 WHERE id=?3")?.execute(params![route, cost, id])?;
    if kept(tx, id)? != *record {
        return Err(LedgerError::RepairIntegrity);
    }
    note_moved(moved, signature, cost, 1, record);
    Ok(())
}

/// Whether a live record of the route has a part in its session's row of `day_sessions`.
fn counts_a_session(signature: &str) -> Result<bool> {
    let parts: Vec<Value> = serde_json::from_str(signature)?;
    let text = |index: usize| parts.get(index).and_then(Value::as_str);
    Ok(text(4) != Some(NO_USAGE_COST_SOURCE) && is_conversation_source(text(3)))
}

/// Takes the tokens given out of the sessions of their days, and a session out of a day that counts nothing of it any more.
fn uncount_sessions(tx: &Transaction, uncounted: &BTreeMap<(String, i64), f64>) -> Result<()> {
    // The sums name each route of a session's day once; the records do before the sums are built.
    let table = if sums_complete(tx)? { "usage_session_days" } else { "usage_events" };
    let left =
        format!("SELECT r.signature FROM {table} e JOIN usage_routes r ON r.id=e.route WHERE e.session=?1 AND e.day=CAST(REPLACE(?2,'-','') AS INTEGER)");
    for ((day, session), tokens) in uncounted {
        let mut counted = false;
        {
            let mut stmt = tx.prepare_cached(&left)?;
            let mut rows = stmt.query(params![session, day])?;
            while let Some(row) = rows.next()? {
                let signature: String = row.get(0)?;
                if counts_a_session(&signature)? {
                    counted = true;
                    break;
                }
            }
        }
        let of = "day=?1 AND rank=0 AND session_id=(SELECT value FROM usage_sessions WHERE id=?2)";
        if !counted {
            tx.prepare_cached(&format!("DELETE FROM day_sessions WHERE {of}"))?.execute(params![day, session])?;
        } else if *tokens > 0.0 {
            tx.prepare_cached(&format!("UPDATE day_sessions SET tokens=tokens-?3 WHERE {of}"))?.execute(params![day, session, tokens])?;
        }
    }
    Ok(())
}

/// Corrects the ledger unless that is done; a ledger that is closed meanwhile is gone on with when it is opened again.
pub(crate) async fn correct_once(writer: Weak<UsageWriter>, reader: Arc<UsageReader>, now_ms: i64) -> Result<()> {
    let Some(asked) = writer.upgrade().map(|writer| (writer.note(DONE), writer.sums_built())) else { return Ok(()) };
    let (done, sums) = asked;
    if done.await?.is_some() {
        return Ok(());
    }
    sums.await?;
    let mut plan = reader.corrections().await?;
    let mut report: BTreeMap<&str, (u64, f64)> = BTreeMap::new();
    for correction in &plan {
        let (records, usd) = report.entry(correction.name()).or_default();
        (*records, *usd) = (*records + 1, *usd + correction.moves_usd());
    }
    let mut left = 0;
    while !plan.is_empty() {
        let rest = plan.split_off(plan.len().min(STEP));
        let Some(applied) = writer.upgrade().map(|writer| writer.correct(plan, rest.is_empty())) else { return Ok(()) };
        left += applied.await?;
        plan = rest;
    }
    if left > 0 {
        return Ok(());
    }
    let moved: Map<String, Value> =
        report.into_iter().map(|(name, (records, usd))| (name.to_owned(), serde_json::json!({ "records": records, "usd": usd }))).collect();
    let Some(noted) = writer.upgrade().map(|writer| writer.put_note(DONE, serde_json::json!({ "at": now_ms, "moved": moved }).to_string())) else {
        return Ok(());
    };
    noted.await
}

#[cfg(test)]
mod tests;
