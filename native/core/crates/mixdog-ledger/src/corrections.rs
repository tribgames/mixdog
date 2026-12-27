//! What earlier releases stored wrong, corrected once per ledger: [`plan`] reads the records concerned beside the writer,
//! [`apply`] writes a few of them in one transaction, and [`DONE`] is noted once all of them are written.
//!
//! Each correction is decided by what the ledger holds about its record, never by today's price table, and a corrected
//! record is not found again: a correction that was interrupted, or that runs twice, goes on from what is left. What an
//! earlier release writes once they are done stays. Imported records, and days an import or a legacy total has a part in,
//! are left as they are.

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

/// The `metadata` row that says which corrections are done ([`ALL`]), and what each moved.
pub const DONE: &str = "usageCorrections";

/// Every [`Correction::name`]. One added later runs on a ledger that is done with the others.
const ALL: [&str; 7] = ["twinSearches", "priority", "grokLongPrompt", "flashHalfPrice", "peakTwice", "grokOtherModel", "parkedSteps"];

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

/// Google's half price of Gemini 3.6, 3.7 and 3.8 Flash, 2026-08-13 to 2026-12-31, which the catalogues named only for a part
/// of it: the list input price it halves, and the time from midnight to midnight, US Pacific, in milliseconds.
const FLASH_LIST_INPUT: f64 = 1.5;
const FLASH_HALF_PRICE: [i64; 2] = [1_786_604_400_000, 1_798_790_400_000];

/// Models priced at their off-peak rate in peak hours too, which cost twice that, with that input rate and the day since which
/// they have been sold so.
const PEAK_TWICE: [(&str, f64, i64); 2] = [("deepseek-v4-flash-vision-exp", 0.15, 1_797_206_400_000), ("deepseek-v4.1-flash-fast", 0.3, 1_797_292_800_000)];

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
    /// No request: a step that waited for its tools ([`parked_steps`]).
    Parked {
        signature: Arc<str>,
    },
}

impl Fault {
    /// Whether a record of the time `ts` has the fault its route shows.
    fn at(self, ts: i64) -> bool {
        match self {
            Fault::FlashHalfPrice => (FLASH_HALF_PRICE[0]..FLASH_HALF_PRICE[1]).contains(&ts),
            Fault::PeakTwice(since) => {
                use chrono::Datelike;
                use chrono::Timelike;
                ts >= since
                    && chrono::DateTime::from_timestamp_millis(ts)
                        .is_some_and(|at| at.weekday().num_days_from_monday() < 5 && matches!(at.hour(), 1..=3 | 6..=9))
            }
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Fault {
    /// Sent as `priority`, priced as standard: the published multiple of the price it has.
    Priority(f64),
    GrokLongPrompt,
    /// Priced at the list price in the days of [`FLASH_HALF_PRICE`].
    FlashHalfPrice,
    /// One of [`PEAK_TWICE`], sold since the time given.
    PeakTwice(i64),
    /// Priced by the model that was asked for, which another provider's replaced.
    GrokOtherModel,
}

impl Correction {
    pub fn name(&self) -> &'static str {
        match &self.to {
            To::Twin { .. } => "twinSearches",
            To::Priced { fault: Fault::Priority(_), .. } => "priority",
            To::Priced { fault: Fault::GrokLongPrompt, .. } => "grokLongPrompt",
            To::Priced { fault: Fault::FlashHalfPrice, .. } => "flashHalfPrice",
            To::Priced { fault: Fault::PeakTwice(_), .. } => "peakTwice",
            To::Priced { fault: Fault::GrokOtherModel, .. } => "grokOtherModel",
            To::Parked { .. } => "parkedSteps",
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
    parked_steps(&source, &mut out)?;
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
        let mut stmt = conn.prepare("SELECT id,signature FROM usage_routes ORDER BY id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let signature: String = row.get(1)?;
            // A route that cannot be read has its records left alone.
            let Ok(parts) = serde_json::from_str::<Vec<Value>>(&signature) else { continue };
            let rates = parts.get(5).and_then(Value::as_str).map_or_else(|| Ok(Map::new()), serde_json::from_str);
            let (Ok(rates), Some("live")) = (rates, parts.get(6).and_then(Value::as_str)) else { continue };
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
            "SELECT e.day,e.id,e.ts,e.session,e.input,e.output,e.cache_read,e.cache_write,COALESCE(c.tokens,0),e.cost_usd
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
    if provider == "openai-oauth" {
        // The API's answers could name a premium tier, and be priced at it: only the subscription's are sure to be standard.
        let standard = source == "subscription" && route.rate_text("serviceTier") == "default" && !route.rates.contains_key("requestServiceTier");
        if !standard || route.rate_text("sentSpeedTier") != "priority" {
            return None;
        }
        return PRIORITY_TIMES.iter().find(|(id, _)| *id == route.rate_text("pricingModel")).map(|(_, times)| Fault::Priority(*times));
    }
    let [input, output, cache_read, ..] = route.prices();
    let priced_as = route.rate_text("pricingModel");
    if let (Some(input), "gemini" | "vertex-ai" | "antigravity-oauth" | "acp-antigravity" | "acp-antigravity-cli") = (input, provider) {
        let (id, region) = priced_as.strip_suffix("@regional").map_or((priced_as, 1.0), |id| (id, 1.1));
        let tier = if route.rate_text("serviceTier").is_empty() { route.rate_text("requestServiceTier") } else { route.rate_text("serviceTier") };
        let list = FLASH_LIST_INPUT
            * region
            * if tier == "flex" {
                0.5
            } else if tier == "priority" {
                1.8
            } else {
                1.0
            };
        let listed = matches!(id, "gemini-3.6-flash" | "gemini-3.7-flash" | "gemini-3.8-flash") && (input - list).abs() < 1e-9;
        return listed.then_some(Fault::FlashHalfPrice);
    }
    if matches!(provider, "deepseek" | "opencode-go" | "opencode-go-oauth") {
        return PEAK_TWICE.iter().find(|(id, off_peak, _)| *id == priced_as && input == Some(*off_peak)).map(|(_, _, since)| Fault::PeakTwice(*since));
    }
    if provider != "grok-oauth" || model != "grok-4.7-build-fast" {
        return None;
    }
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
        Fault::Priority(_) | Fault::FlashHalfPrice | Fault::PeakTwice(_) => {
            let times = match fault {
                Fault::Priority(times) => times,
                Fault::FlashHalfPrice => 0.5,
                _ => 2.0,
            };
            if matches!(fault, Fault::Priority(_)) {
                rates.insert("requestServiceTier".into(), "priority".into());
            }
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
        for record in source.records(route, "")?.into_iter().filter(|record| fault.at(record.ts) && !twins.contains(&record.id)) {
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

/// Steps of an Antigravity agent that only parked a tool call, or ended such a pause, were recorded as requests that did not
/// tell their usage. The request that settles the prompt has all of it, so one with tokens later in the session tells that
/// nothing is missing; a step without one may be a turn that ended so, and stays. So does what was billed by anything but
/// chat tokens: an image made in the session has no tokens either.
fn parked_steps(source: &Source<'_>, out: &mut Vec<Correction>) -> Result<()> {
    // Requests without a session all share the empty one.
    const IN_A_SESSION: &str = "NOT EXISTS(SELECT 1 FROM usage_sessions s WHERE s.id=e.session AND s.value='')";
    let routes = |cost_source: &'static str| {
        let of = move |route: &&Route| matches!(route.text(0), "acp-antigravity" | "acp-antigravity-cli") && route.text(4) == cost_source;
        source.routes.iter().filter(of)
    };
    let mut settled: HashMap<(&str, i64), i64> = HashMap::new();
    for route in routes("subscription") {
        for record in source.records(route, &format!("AND e.input+e.output+e.cache_read+e.cache_write>0 AND {IN_A_SESSION}"))? {
            let last = settled.entry((route.text(0), record.session)).or_insert(record.ts);
            *last = record.ts.max(*last);
        }
    }
    let untold = format!(
        "AND e.cost_usd IS NULL AND e.input=0 AND e.output=0 AND e.cache_read=0 AND e.cache_write=0 AND {IN_A_SESSION}
         AND NOT EXISTS(SELECT 1 FROM usage_requests r WHERE r.id=e.id AND r.status IN ('failed','cancelled'))"
    );
    // What the rates of such a step hold beside that its usage is not told.
    const NAMES: [&str; 7] = ["requestedModel", "pricingModel", "pricingProvider", "pricingSource", "requestServiceTier", "serviceTier", "sentSpeedTier"];
    for route in routes("unpriced") {
        let mut rates = route.rates.clone();
        let not_told = ["inputTokensKnown", "outputTokensKnown"].map(|key| rates.shift_remove(key)) == [const { Some(Value::Bool(false)) }; 2];
        let unmeasured = rates.shift_remove("unpricedReason").is_some_and(|reason| reason == "unmeasured-input");
        if !not_told || !unmeasured || !rates.keys().all(|key| NAMES.contains(&key.as_str())) {
            continue;
        }
        let signature = route.with(NO_USAGE_COST_SOURCE, rates);
        let steps = source.records(route, &untold)?;
        let steps = steps.iter().filter(|step| settled.get(&(route.text(0), step.session)).is_some_and(|last| *last > step.ts));
        out.extend(steps.map(|step| step.to(route, To::Parked { signature: signature.clone() })));
    }
    Ok(())
}

/// Corrects `step` in one transaction, with the daily totals and the sessions of the days. A record that is no longer as
/// it was planned is left alone.
pub fn apply(conn: &mut Connection, step: &[Correction]) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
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
            continue;
        }
        let mut record = kept(&tx, id)?;
        note_moved(&mut moved, signature, *cost, -1, &record);
        match to {
            To::Twin { .. } => {
                for table in ["usage_events", "usage_requests", "usage_request_first_output", "usage_request_requested_provider"] {
                    tx.prepare_cached(&format!("DELETE FROM {table} WHERE id=?1"))?.execute([id])?;
                }
            }
            To::Priced { signature, cost, .. } => rewrite(&tx, id, &record, signature, Some(*cost), &mut moved)?,
            To::Parked { signature } => {
                tx.prepare_cached("DELETE FROM usage_request_first_output WHERE id=?1")?.execute([id])?;
                // How long it took is told by the request log alone.
                if record.duration_ms != 0.0 {
                    tx.prepare_cached(
                        "INSERT INTO usage_requests(id,ts,status,attempts,elapsed_ms) VALUES (?1,?2,'completed',1,?3)
                         ON CONFLICT(id) DO UPDATE SET elapsed_ms=excluded.elapsed_ms",
                    )?
                    .execute(params![id, record.ts, record.duration_ms])?;
                    record.duration_ms = 0.0;
                }
                rewrite(&tx, id, &record, signature, None, &mut moved)?;
            }
        }
        let (priced, paid_speed) =
            if let To::Priced { cost, signature, .. } = to { (Some(*cost), crate::share::paid_speed(&tx, signature)?) } else { (None, false) };
        crate::share::recount(&tx, record.ts, &decode_usage_id(id), |counted| {
            if priced.is_none() {
                (counted.request, counted.tokens, counted.speed, counted.ttft_ms) = (false, Some(0.0), None, None);
            }
            (counted.usd, counted.paid_speed) = (Some(priced.unwrap_or(0.0)), paid_speed);
        })?;
        if priced.is_none() && counts_a_session(signature) {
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
    Ok(())
}

fn stored(tx: &Transaction, id: &[u8]) -> Result<Option<(i64, Option<f64>)>> {
    Ok(tx.prepare_cached("SELECT route,cost_usd FROM usage_events WHERE id=?1")?.query_row([id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
}

/// Gives the record another route and cost, and `record`'s duration.
fn rewrite<'a>(tx: &Transaction, id: &[u8], record: &Kept, signature: &'a str, cost: Option<f64>, moved: &mut Moved<'a>) -> Result<()> {
    let route = intern(tx, "usage_routes", "signature", signature)?;
    tx.prepare_cached("UPDATE usage_events SET route=?1,cost_usd=?2,duration_ms=?3 WHERE id=?4")?.execute(params![route, cost, record.duration_ms, id])?;
    if kept(tx, id)? != *record {
        return Err(LedgerError::RepairIntegrity);
    }
    note_moved(moved, signature, cost, 1, record);
    Ok(())
}

/// Whether a live record of the route has a part in its session's row of `day_sessions`; one that cannot be read may have.
fn counts_a_session(signature: &str) -> bool {
    let parts: Vec<Value> = serde_json::from_str(signature).unwrap_or_default();
    let text = |index: usize| parts.get(index).and_then(Value::as_str);
    text(4) != Some(NO_USAGE_COST_SOURCE) && is_conversation_source(text(3))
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
                if counts_a_session(&signature) {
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

/// Corrects the ledger unless that is done; a ledger that is closed meanwhile is gone on with when it is opened again. One
/// whose earlier history is not imported whole waits for a later start: which days that has a part in is not known yet.
pub(crate) async fn correct_once(writer: Weak<UsageWriter>, reader: Arc<UsageReader>, now_ms: i64) -> Result<()> {
    let Some(asked) = writer.upgrade().map(|writer| (writer.note(DONE), writer.history_state(), writer.sums_built())) else { return Ok(()) };
    let (done, history, sums) = asked;
    let noted: Value = done.await?.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    let mut moved = noted["moved"].as_object().cloned().unwrap_or_default();
    let mut report: BTreeMap<&str, (u64, f64)> = ALL.into_iter().filter(|name| !moved.contains_key(*name)).map(|name| (name, (0, 0.0))).collect();
    if report.is_empty() || !history.await?.complete() {
        return Ok(());
    }
    sums.await?;
    let mut plan = reader.corrections().await?;
    plan.retain(|correction| !moved.contains_key(correction.name()));
    for correction in &plan {
        let (records, usd) = report.entry(correction.name()).or_default();
        (*records, *usd) = (*records + 1, *usd + correction.moves_usd());
    }
    while !plan.is_empty() {
        let rest = plan.split_off(plan.len().min(STEP));
        let Some(applied) = writer.upgrade().map(|writer| writer.correct(plan, rest.is_empty())) else { return Ok(()) };
        applied.await?;
        plan = rest;
    }
    moved.extend(report.into_iter().map(|(name, (records, usd))| (name.to_owned(), serde_json::json!({ "records": records, "usd": usd }))));
    let Some(noted) = writer.upgrade().map(|writer| writer.put_note(DONE, serde_json::json!({ "at": now_ms, "moved": moved }).to_string())) else {
        return Ok(());
    };
    noted.await
}

#[cfg(test)]
mod tests;
