//! The completed days' rollups, kept as they are finished (SPEC R32). A day is rolled up on a reader's snapshot, never in
//! the writer: the writer only finds which days are due ([`stale_days`]) and stores what was read ([`store_days`]).

use std::collections::BTreeMap;

use serde_json::Map;
use serde_json::Value;

use crate::db::Connection;
use crate::db::TransactionBehavior;
use crate::db::params;
use crate::error::Result;
use crate::rollup::FIRST_DAY;
use crate::rollup::Hourly;
use crate::rollup::LAST_DAY;
use crate::rollup::RollupQuery;
use crate::rollup::rollup_usage;
use crate::time::day_key;

/// Days one step rolls up, at most (a row bound, not a measured time).
pub const RECOMPUTE_STEP_DAYS: usize = 8;

/// The first member of a stored rollup that counts its requests of unknown input. A release before it stores days without
/// it under the same fingerprint, and reads past it.
const COUNTS_UNKNOWN_INPUT: &str = "countsUnknownInput";

/// Whether a row of `rollup_days` counts them: one that does not is due again, whatever its fingerprint.
fn counts_unknown_input_sql() -> String {
    format!("(value='null' OR value LIKE '{{\"{COUNTS_UNKNOWN_INPUT}\":%')")
}

/// Every day with any stored rollup input, with its revision fingerprint.
pub fn day_fingerprints(conn: &Connection, from_day: &str, to_day: &str) -> Result<BTreeMap<String, String>> {
    let global: i64 = conn.query_row("SELECT COALESCE((SELECT rev FROM day_revisions WHERE day=''),0)", [], |r| r.get(0))?;
    let revisions: BTreeMap<String, i64> = conn
        .prepare("SELECT day,rev FROM day_revisions WHERE day<>'' AND day BETWEEN ?1 AND ?2")?
        .query_map(params![from_day, to_day], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let days: Vec<String> = conn
        .prepare(
            "SELECT day FROM daily WHERE day BETWEEN ?1 AND ?2 UNION SELECT day FROM day_sessions WHERE day BETWEEN ?1 AND ?2
             UNION SELECT day FROM legacy_days WHERE day BETWEEN ?1 AND ?2",
        )?
        .query_map(params![from_day, to_day], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    Ok(days
        .into_iter()
        .map(|day| {
            let rev = revisions.get(&day).copied().unwrap_or(0);
            (day, format!("{global}:{rev}"))
        })
        .collect())
}

fn has_legacy_day(conn: &Connection, day: &str) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM legacy_days WHERE day=?1)", [day], |r| r.get(0))?)
}

fn day_value(conn: &Connection, day: &str) -> Result<Value> {
    let part = rollup_usage(conn, &RollupQuery::days(day, day))?;
    Ok(part.days.get(day).cloned().unwrap_or(Value::Null))
}

fn stored_text(day: Value) -> String {
    let Value::Object(day) = day else { return day.to_string() };
    let mut stored = Map::new();
    stored.insert(COUNTS_UNKNOWN_INPUT.into(), Value::Bool(true));
    stored.extend(day);
    Value::Object(stored).to_string()
}

fn stored_day(text: &str) -> Result<Value> {
    let mut day: Value = serde_json::from_str(text)?;
    if let Some(day) = day.as_object_mut() {
        day.shift_remove(COUNTS_UNKNOWN_INPUT);
    }
    Ok(day)
}

/// The days due, at most [`RECOMPUTE_STEP_DAYS`]: days stored that have no input left, and completed days whose stored
/// rollup no longer matches their fingerprint or does not count its unknown input, the oldest first. It reads no record.
pub fn stale_days(conn: &Connection, now_ms: i64) -> Result<Vec<String>> {
    let today = day_key(now_ms);
    let fingerprints = day_fingerprints(conn, FIRST_DAY, LAST_DAY)?;
    let cached: BTreeMap<String, Option<String>> = conn
        .prepare(&format!("SELECT day,CASE WHEN {} THEN fingerprint END FROM rollup_days", counts_unknown_input_sql()))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let emptied = cached.keys().filter(|day| !fingerprints.contains_key(*day));
    let moved =
        fingerprints.iter().filter(|(day, fingerprint)| **day < today && cached.get(*day).and_then(Option::as_ref) != Some(*fingerprint)).map(|(day, _)| day);
    Ok(emptied.chain(moved).take(RECOMPUTE_STEP_DAYS).cloned().collect())
}

/// A day's rollup with the fingerprint of the records it was read from; none when the day has no input.
pub struct RolledDay {
    day: String,
    rollup: Option<(String, String)>,
}

/// Rolls up `days` on one snapshot of `conn`, so a rollup and its fingerprint are of the same records.
pub fn roll_days(conn: &Connection, days: &[String]) -> Result<Vec<RolledDay>> {
    let snapshot = conn.unchecked_transaction()?;
    days.iter()
        .map(|day| {
            let rollup = match day_fingerprints(&snapshot, day, day)?.remove(day) {
                Some(fingerprint) => Some((fingerprint, stored_text(day_value(&snapshot, day)?))),
                None => None,
            };
            Ok(RolledDay { day: day.clone(), rollup })
        })
        .collect()
}

/// Stores rollups read earlier. A day written to since has another fingerprint by now and is left as it is: it is due
/// again, unless another process on this ledger has stored its newer rollup meanwhile.
pub fn store_days(conn: &mut Connection, days: &[RolledDay]) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for RolledDay { day, rollup } in days {
        let current = day_fingerprints(&tx, day, day)?.remove(day);
        if current.as_ref() != rollup.as_ref().map(|(fingerprint, _)| fingerprint) {
            continue;
        }
        match rollup {
            Some((fingerprint, value)) => tx.execute(
                "INSERT INTO rollup_days VALUES (?1,?2,?3) ON CONFLICT(day) DO UPDATE SET fingerprint=excluded.fingerprint,value=excluded.value",
                params![day, fingerprint, value],
            )?,
            None => tx.execute("DELETE FROM rollup_days WHERE day=?1", [day])?,
        };
    }
    tx.commit()?;
    Ok(())
}

/// The all-time rollup answered from the day cache: completed days come from `rollup_days`
/// when their fingerprint holds, today and anything stale from the ledger. Equals
/// [`rollup_usage`] for the same range: its `{days}` document and its hourly records.
pub(crate) fn cached_rollup(conn: &Connection, query: &RollupQuery, now_ms: i64) -> Result<(Value, Option<Hourly>)> {
    let today = day_key(now_ms);
    let fingerprints = day_fingerprints(conn, &query.from_day, &query.to_day)?;
    let mut cached: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut stmt = conn.prepare(&format!("SELECT day,fingerprint,value FROM rollup_days WHERE day BETWEEN ?1 AND ?2 AND {}", counts_unknown_input_sql()))?;
    for row in stmt.query_map(params![query.from_day, query.to_day], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
        let (day, fp, value): (String, String, String) = row?;
        cached.insert(day, (fp, value));
    }
    let hourly = query.hourly_day.as_deref();
    // The hourly rows are that one day's: its best routes and its legacy unallocated rows are per day. Rolled up over the
    // whole range for them, every statistics read scanned every record of the ledger (1.08M records, about 220 MB read at
    // each start and on each refresh), only to keep one day of the answer.
    let hourly_rollup = match hourly {
        Some(day) => Some(rollup_usage(conn, &RollupQuery { from_day: day.to_owned(), to_day: day.to_owned(), ..query.clone() })?),
        None => None,
    };
    // That rollup's day is the day's value too when no legacy total stands for the day (a legacy day is folded apart for
    // its hourly view): today, which every read folds, is then folded once instead of twice.
    let hourly_day_value = match (hourly, &hourly_rollup) {
        (Some(day), Some(rollup)) if !has_legacy_day(conn, day)? => rollup.days.get(day).cloned(),
        _ => None,
    };
    let mut days = Map::new();
    for (day, fp) in &fingerprints {
        let value = match cached.get(day) {
            Some((held, value)) if held == fp && day.as_str() < today.as_str() && Some(day.as_str()) != hourly => stored_day(value)?,
            _ => match &hourly_day_value {
                Some(value) if Some(day.as_str()) == hourly => value.clone(),
                _ => day_value(conn, day)?,
            },
        };
        if !value.is_null() {
            days.insert(day.clone(), value);
        }
    }
    let mut out = Map::new();
    out.insert("days".into(), Value::Object(days));
    Ok((Value::Object(out), hourly_rollup.and_then(|rollup| rollup.hourly)))
}
