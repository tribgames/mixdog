//! A repair may change only a record's route and cost; a difference in anything else of a record it wrote, read before and
//! after the write, aborts the transaction. It costs what its records cost, not what the ledger holds: their share of the
//! `daily` totals moves from the old route's row to the new one's, and no other record is read (`day_sessions` keeps no
//! route, so a repair leaves it alone).
//!
//! A repair keeps no copy of what it replaces. The automatic repair (`only_unpriced`) touches only records that have no
//! cost, under a route marked unpriced: the state it replaces is "not priced yet", which the record's own tokens, model
//! and route let the next pass reproduce, so there is nothing to restore. (Only a provider correction by operator
//! evidence, `provider_overrides`, replaces something the record cannot give back, the route's provider; its note
//! names every `from → to / model` it moved, and nothing in the product calls it.)

use std::collections::BTreeMap;
use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

use crate::append::DailyAmount;
use crate::append::DailyRow;
use crate::append::UNPRICED_FRESH;
use crate::append::add_to_daily;
use crate::append::intern;
use crate::append::unpriced_key;
use crate::db::Connection;
use crate::db::OptionalExtension;
use crate::db::Transaction;
use crate::db::TransactionBehavior;
use crate::db::params;
use crate::error::LedgerError;
use crate::error::Result;
use crate::measure::NO_USAGE_COST_SOURCE;
use crate::measure::day_text_sql;
use crate::measure::is_conversation_source;
use crate::measure::is_unmeasuring_provider;

#[derive(Clone, Debug, Default)]
pub struct RepairOptions {
    pub through_ts: i64,
    pub since_ts: Option<i64>,
    /// With `only_unpriced`: the records appended after this many unpriced ones too, however old their times.
    pub appended_after: Option<i64>,
    /// `from provider -> to provider`, on operator evidence only.
    pub provider_overrides: BTreeMap<String, String>,
    pub only_unpriced: bool,
}

impl RepairOptions {
    fn validate(&self) -> Result<()> {
        if self.through_ts <= 0 {
            return Err(LedgerError::Invalid("an explicit timestamp bound"));
        }
        if self.provider_overrides.iter().any(|(from, to)| from.is_empty() || to.is_empty()) {
            return Err(LedgerError::Invalid("a provider correction"));
        }
        if self.only_unpriced && !self.provider_overrides.is_empty() {
            return Err(LedgerError::Invalid("automatic repricing that does not change providers"));
        }
        Ok(())
    }
}

/// One price lookup: the record's tokens and the route it is priced under.
#[derive(Clone, Debug)]
pub struct PriceRequest {
    pub provider: String,
    pub model: String,
    pub pricing_model: Option<String>,
    pub requested_model: Option<String>,
    /// `Some(false)` when the provider reported no input usage.
    pub input_tokens_known: Option<bool>,
    pub uncached_input_tokens: f64,
    pub output_tokens: f64,
    pub cache_read_tokens: f64,
    pub cache_write_tokens: f64,
    pub cache_write_1h_tokens: Option<f64>,
    pub request_service_tier: Option<String>,
    pub service_tier: Option<String>,
    pub kind: String,
    pub ts: i64,
    /// Imports are priced at their day, live records at their exact request time.
    pub historical: bool,
    /// The rates the record is stored with: they hold the counts it has no column for (searches, audio and picture tokens).
    pub stored_rates: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct Priced {
    pub cost_usd: Option<f64>,
    /// The price snapshot, serialized once (its field order is part of the route signature).
    pub rates: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: Vec<u8>,
    pub ts: i64,
    pub route: i64,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cost_usd: Option<f64>,
    pub signature: String,
    /// The record's 1-hour cache-write count (`usage_event_cache_1h`).
    pub cache_write_1h: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Change {
    pub row: Candidate,
    pub encoded: String,
    pub cost: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairReport {
    pub reattributed: u64,
    pub repriced: u64,
    pub still_unpriced: u64,
    pub changes: BTreeMap<String, u64>,
    /// The records written, each found with everything but its route and cost as it was; none when nothing was written.
    pub integrity: Option<u64>,
    /// A planned row changed before the step it belongs to was applied: neither that step nor a later one was written.
    pub conflict: bool,
}

/// `mixdog-local` is free, `*-oauth` and an ACP agent's route (`acp-*`, run on the account its CLI signed in with) are
/// subscriptions, anything else bills by API.
pub fn route_kind(provider: &str) -> &'static str {
    if provider == "mixdog-local" {
        "local"
    } else if provider.ends_with("-oauth") || is_agent_route(provider) {
        "oauth"
    } else {
        "api"
    }
}

/// A route of an ACP agent: its kind comes from the provider, whatever kind the record was written with.
fn is_agent_route(provider: &str) -> bool {
    provider.starts_with("acp-")
}

pub fn cost_source(kind: &str, cost: Option<f64>, subscription: bool) -> &'static str {
    if kind == "local" {
        "local"
    } else if cost.is_none() {
        "unpriced"
    } else if subscription {
        "subscription"
    } else {
        "catalog"
    }
}

/// The rows a repair examines, with their route signatures.
pub fn select_candidates(conn: &Connection, options: &RepairOptions) -> Result<Vec<Candidate>> {
    const COLUMNS: &str = "e.id,e.ts,e.route,e.input,e.output,e.cache_read,e.cache_write,e.cost_usd,r.signature,c.tokens";
    const UNPRICED: &str = "json_extract(r.signature,'$[4]')='unpriced' AND e.cost_usd IS NULL AND e.ts<=?1";
    let since = if options.since_ts.is_some() { "AND e.ts>?2" } else { "" };
    let fresh = options.appended_after.filter(|_| options.only_unpriced).map(unpriced_key);
    let sql = if fresh.is_some() {
        format!(
            "{UNPRICED_FRESH}
             SELECT {COLUMNS}
             FROM fresh f CROSS JOIN usage_events e ON e.id=f.id CROSS JOIN usage_routes r ON r.id=e.route
             LEFT JOIN usage_event_cache_1h c ON c.id=e.id
             WHERE {UNPRICED} ORDER BY e.ts,e.route,e.id"
        )
    } else if options.only_unpriced {
        format!(
            "SELECT {COLUMNS}
             FROM usage_routes r CROSS JOIN usage_events e ON e.route=r.id LEFT JOIN usage_event_cache_1h c ON c.id=e.id
             WHERE {UNPRICED} {since}
             ORDER BY e.ts,e.route,e.id"
        )
    } else {
        format!(
            "SELECT {COLUMNS}
             FROM usage_events e JOIN usage_routes r ON r.id=e.route LEFT JOIN usage_event_cache_1h c ON c.id=e.id
             WHERE +e.ts<=?1 {}",
            since.replace("e.ts", "+e.ts")
        )
    };
    let mut stmt = conn.prepare(&sql)?;
    let map = |row: &rusqlite::Row<'_>| {
        Ok(Candidate {
            id: row.get(0)?,
            ts: row.get(1)?,
            route: row.get(2)?,
            input: row.get(3)?,
            output: row.get(4)?,
            cache_read: row.get(5)?,
            cache_write: row.get(6)?,
            cost_usd: row.get(7)?,
            signature: row.get(8)?,
            cache_write_1h: row.get(9)?,
        })
    };
    let rows = match (options.since_ts, fresh) {
        (since, Some(key)) => stmt.query_map(params![options.through_ts, since.unwrap_or(i64::MIN), key], map)?.collect::<std::result::Result<_, _>>()?,
        (Some(since), None) => stmt.query_map(params![options.through_ts, since], map)?.collect::<std::result::Result<_, _>>()?,
        (None, None) => stmt.query_map(params![options.through_ts], map)?.collect::<std::result::Result<_, _>>()?,
    };
    Ok(rows)
}

fn optional_text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn text_at(signature: &[Value], index: usize) -> String {
    signature.get(index).and_then(Value::as_str).unwrap_or("").to_string()
}

/// Prices a moved or unpriced route again and rewrites its cost source and rates in signature; the new cost.
fn reprice_signature(
    row: &Candidate,
    signature: &mut [Value],
    provider: &str,
    kind: &str,
    model: &str,
    old_rates: Option<&Value>,
    price: &mut dyn FnMut(&PriceRequest) -> Result<Priced>,
) -> Result<Option<f64>> {
    let rate = |key: &str| old_rates.and_then(|r| r.get(key));
    let unmeasured = rate("inputTokensKnown") == Some(&Value::Bool(false)) || is_unmeasuring_provider(provider);
    let priced = if kind == "local" {
        Priced { cost_usd: Some(0.0), rates: None }
    } else {
        let fast_tier = rate("fast").is_some_and(|f| !matches!(f, Value::Null | Value::Bool(false)));
        price(&PriceRequest {
            provider: provider.to_owned(),
            model: model.to_owned(),
            pricing_model: old_rates.and_then(|r| optional_text(r, "pricingModel")),
            requested_model: old_rates.and_then(|r| optional_text(r, "requestedModel")),
            input_tokens_known: unmeasured.then_some(false),
            uncached_input_tokens: row.input,
            output_tokens: row.output,
            cache_read_tokens: row.cache_read,
            cache_write_tokens: row.cache_write,
            // A route written before v4 still names it in its rates.
            cache_write_1h_tokens: row.cache_write_1h.or_else(|| rate("cacheWrite1hTokens").and_then(Value::as_f64)),
            request_service_tier: old_rates.and_then(|r| optional_text(r, "requestServiceTier")).or_else(|| fast_tier.then(|| "fast".to_string())),
            service_tier: old_rates.and_then(|r| optional_text(r, "serviceTier")),
            kind: kind.to_owned(),
            ts: row.ts,
            historical: text_at(signature, 6) != "live",
            stored_rates: old_rates.cloned(),
        })?
    };
    let cost = priced.cost_usd;
    if cost.is_some_and(|c| !c.is_finite() || c < 0.0) {
        return Err(LedgerError::RepairPrice);
    }
    let subscription = kind == "oauth" || kind == "quota-api";
    signature[4] = Value::from(cost_source(kind, cost, subscription));
    // The count stays the record's own (`usage_event_cache_1h`), never part of the route.
    // The dispatched speed tier and missing output evidence cannot be rederived by the pricer.
    let sent_speed = old_rates.and_then(|r| optional_text(r, "sentSpeedTier"));
    let output_unknown = rate("outputTokensKnown") == Some(&Value::Bool(false));
    let mut rates = priced.rates;
    if sent_speed.is_some() || output_unknown {
        let parsed = rates.as_deref().and_then(|text| serde_json::from_str::<serde_json::Map<String, Value>>(text).ok());
        if let Some(mut object) = parsed.or_else(|| output_unknown.then(serde_json::Map::new)) {
            if let Some(tier) = sent_speed {
                object.insert("sentSpeedTier".to_string(), Value::from(tier));
            }
            if output_unknown {
                object.insert("outputTokensKnown".to_string(), Value::Bool(false));
            }
            rates = Some(mixdog_js::json_stringify(&Value::Object(object)));
        }
    }
    signature[5] = rates.map_or(Value::Null, |rates| Value::from(crate::append::split_cache_1h(&rates).0.as_ref()));
    Ok(cost)
}
/// Decides every change without writing. `price` is called only for a record that moves to
/// another provider or is unpriced.
pub fn plan_repair(
    rows: Vec<Candidate>,
    options: &RepairOptions,
    price: &mut dyn FnMut(&PriceRequest) -> Result<Priced>,
) -> Result<(RepairReport, Vec<Change>)> {
    let mut report = RepairReport::default();
    let mut changes = Vec::new();
    for row in rows {
        let mut signature: Vec<Value> = serde_json::from_str(&row.signature)?;
        let original_provider = text_at(&signature, 0);
        let provider = options.provider_overrides.get(&original_provider).cloned().unwrap_or_else(|| original_provider.clone());
        let moved = provider != original_provider;
        let stored_kind = text_at(&signature, 2);
        let kind = if moved || is_agent_route(&provider) { route_kind(&provider).to_string() } else { stored_kind.clone() };
        let rekinded = kind != stored_kind;
        let model = text_at(&signature, 1);
        let mut cost = row.cost_usd;
        let old_rates: Option<Value> = match signature.get(5).and_then(Value::as_str) {
            Some(rates) => Some(serde_json::from_str(rates)?),
            None => None,
        };
        let no_usage = text_at(&signature, 4) == crate::measure::NO_USAGE_COST_SOURCE;
        if !no_usage && (moved || rekinded || text_at(&signature, 4) == "unpriced") {
            cost = reprice_signature(&row, &mut signature, &provider, &kind, &model, old_rates.as_ref(), price)?;
            if row.cost_usd.is_none() && cost.is_some() {
                report.repriced += 1;
            }
        }
        signature[0] = Value::from(provider.as_str());
        signature[2] = Value::from(kind.as_str());
        if moved {
            report.reattributed += 1;
        }
        if cost.is_none() && !no_usage {
            report.still_unpriced += 1;
        }
        let encoded = mixdog_js::json_stringify(&Value::Array(signature));
        if encoded == row.signature && cost == row.cost_usd {
            continue;
        }
        *report.changes.entry(format!("{original_provider} \u{2192} {provider} / {model}")).or_insert(0) += 1;
        changes.push(Change { row, encoded, cost });
    }
    Ok((report, changes))
}

/// What a repair must leave untouched of a record; `day` as `daily` names it.
#[derive(PartialEq)]
pub(crate) struct Kept {
    pub ts: i64,
    pub day: String,
    pub session: i64,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub duration_ms: f64,
}

pub(crate) fn kept(tx: &Transaction, id: &[u8]) -> Result<Kept> {
    let sql =
        format!("SELECT ts,{day},session,input,output,cache_read,cache_write,duration_ms FROM usage_events WHERE id=?1", day = day_text_sql("usage_events"));
    Ok(tx.prepare_cached(&sql)?.query_row([id], |r| {
        Ok(Kept {
            ts: r.get(0)?,
            day: r.get(1)?,
            session: r.get(2)?,
            input: r.get(3)?,
            output: r.get(4)?,
            cache_read: r.get(5)?,
            cache_write: r.get(6)?,
            duration_ms: r.get(7)?,
        })
    })?)
}

/// What records leave or join, by route signature and day.
pub(crate) type Moved<'a> = BTreeMap<&'a str, BTreeMap<String, DailyAmount>>;

/// `record` leaves (`sign` -1) or joins (1) the totals of the route `signature`.
pub(crate) fn note_moved<'a>(moved: &mut Moved<'a>, signature: &'a str, cost: Option<f64>, sign: i32, record: &Kept) {
    let amount = moved.entry(signature).or_default().entry(record.day.clone()).or_default();
    let signed = f64::from(sign);
    amount.turns += i64::from(sign);
    amount.input += signed * record.input;
    amount.output += signed * record.output;
    amount.cache_read += signed * record.cache_read;
    amount.cache_write += signed * record.cache_write;
    amount.cost_usd += signed * cost.unwrap_or(0.0);
    amount.duration_ms += signed * record.duration_ms;
}

/// Moves the records' share of the `daily` totals. A row's `imported` stays when its imported records leave: it is read as
/// a fact of the day, and they stay in their day.
pub(crate) fn move_daily(tx: &Transaction, moved: &Moved<'_>) -> Result<()> {
    for (signature, days) in moved {
        let signature: Vec<Value> = serde_json::from_str(signature)?;
        let [provider, model, kind, source_type, cost_source, origin] = [0, 1, 2, 3, 4, 6].map(|index| text_at(&signature, index));
        if cost_source == NO_USAGE_COST_SOURCE {
            continue;
        }
        let rank = signature.get(7).and_then(Value::as_i64).unwrap_or(0);
        let conversation = is_conversation_source(Some(&source_type));
        for (day, amount) in days {
            let row = DailyRow { day, rank, provider: &provider, model: &model, kind: &kind, cost_source: &cost_source, conversation };
            add_to_daily(tx, &row, &DailyAmount { imported: amount.turns > 0 && origin != "live", ..*amount })?;
        }
    }
    tx.execute("DELETE FROM daily WHERE turns<=0", [])?;
    Ok(())
}

/// Inside the caller's write transaction: every change, its share of the daily totals, the immutability check, the repair
/// note.
fn apply_planned(tx: &Transaction, mut report: RepairReport, changes: &[Change], options: &RepairOptions, now_ms: i64) -> Result<RepairReport> {
    if changes.is_empty() {
        return Ok(report);
    }
    let mut routes: HashMap<&str, i64> = HashMap::new();
    let mut moved = Moved::new();
    for change in changes {
        let encoded = change.encoded.as_str();
        let route = match routes.get(encoded) {
            Some(route) => *route,
            None => {
                let route = intern(tx, "usage_routes", "signature", encoded)?;
                routes.insert(encoded, route);
                route
            }
        };
        let before = kept(tx, &change.row.id)?;
        tx.prepare_cached("UPDATE usage_events SET route=?1,cost_usd=?2 WHERE id=?3")?.execute(params![route, change.cost, change.row.id])?;
        if kept(tx, &change.row.id)? != before {
            return Err(LedgerError::RepairIntegrity);
        }
        note_moved(&mut moved, &change.row.signature, change.row.cost_usd, -1, &before);
        note_moved(&mut moved, encoded, change.cost, 1, &before);
    }
    move_daily(tx, &moved)?;
    let written = report.integrity.unwrap_or(0) + changes.len() as u64;
    let note = serde_json::json!({
        "at": now_ms,
        "throughTs": options.through_ts,
        "providerOverrides": options.provider_overrides,
        "reattributed": report.reattributed,
        "repriced": report.repriced,
        "stillUnpriced": report.still_unpriced,
        "changes": report.changes,
        "integrity": written,
    });
    tx.prepare_cached("INSERT INTO metadata VALUES ('lastUsageRepair', ?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value")?
        .execute([note.to_string()])?;
    report.integrity = Some(written);
    Ok(report)
}

/// Bounded correction in one write transaction. Without changes nothing is written.
pub fn repair_usage_ledger(
    conn: &mut Connection,
    options: &RepairOptions,
    now_ms: i64,
    price: &mut dyn FnMut(&PriceRequest) -> Result<Priced>,
) -> Result<RepairReport> {
    options.validate()?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows = select_candidates(&tx, options)?;
    let (report, changes) = plan_repair(rows, options, price)?;
    let report = apply_planned(&tx, report, &changes, options, now_ms)?;
    tx.commit()?;
    Ok(report)
}

/// Applies a step of a plan priced outside the write transaction, if every row of the step still has the
/// route and cost it was priced from; otherwise writes nothing and reports `conflict`.
pub fn apply_repair_if_unchanged(
    conn: &mut Connection,
    report: RepairReport,
    changes: &[Change],
    options: &RepairOptions,
    now_ms: i64,
) -> Result<RepairReport> {
    options.validate()?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for change in changes {
        let now: Option<(i64, Option<f64>)> =
            tx.prepare_cached("SELECT route,cost_usd FROM usage_events WHERE id=?1")?.query_row([&change.row.id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if now != Some((change.row.route, change.row.cost_usd)) {
            return Ok(RepairReport { conflict: true, ..report });
        }
    }
    let report = apply_planned(&tx, report, changes, options, now_ms)?;
    tx.commit()?;
    Ok(report)
}
