//! `quota_samples` keeps one row per distinct reading of one limit window (provider · account ·
//! label). A repeat of the reading only extends `seen_until`, so a row is a value plus the span
//! over which it was confirmed, and the time between rows is time nobody measured. Each rise
//! of the meter is split over the same provider account's token records in its interval by
//! list-price value; a rise with no Mixdog record behind it came from outside Mixdog. The split
//! is an estimate: providers do not publish what a request costs the meter.

#![allow(clippy::neg_cmp_op_on_partial_ord, reason = "NaN must take the guard's branch")]

use std::collections::BTreeMap;
use std::collections::HashMap;

use rusqlite::params;
use serde_json::Map;
use serde_json::Value;

use crate::db::Connection;
use crate::db::OptionalExtension;
use crate::db::TransactionBehavior;
use crate::error::Result;
use crate::measure::NO_USAGE_COST_SOURCE;
use crate::measure::Ordered;
use crate::measure::SpeedTier;
use crate::measure::is_unmeasuring_provider;
use crate::measure::js_number;
use crate::measure::round_to;
use crate::measure::sort_model_tiers;
use crate::measure::speed_tier_sql;
use crate::period::PeriodRequest;
use crate::period::resolve_usage_stats_period;
use crate::quota_estimate::Estimate;
use crate::quota_estimate::Interval;
use crate::quota_estimate::MIN_VALUE_SAMPLES;
use crate::quota_estimate::Weight;
use crate::quota_estimate::is_value_evidence;
use crate::quota_estimate::quota_value;
use crate::time::day_key;
use crate::time::local_fields;
use crate::time::local_ms;
use mixdog_js::math::max;
use mixdog_js::math::min;
use mixdog_js::math::round;

mod by_day;

pub use by_day::FABLE_LABEL;
pub use by_day::Shared;
pub use by_day::Worth;
pub use by_day::quota_values_by_day;

const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;
// Codex reports its reset as a countdown, so one window's reset drifts by the request latency
// between readings. A later reset, or a meter that fell, opens a new window.
const RESET_TOLERANCE_MS: f64 = 2.0 * MINUTE;
const RESET_DROP_POINTS: f64 = 5.0;
// Readings further apart than this leave the path between them unmeasured.
const MEASURED_GAP_MS: f64 = 20.0 * MINUTE;
// Hover slots: the finest of these sizes that cuts the chart into at most 48.
const SLOT_MINUTES: [f64; 11] = [30.0, 60.0, 120.0, 180.0, 360.0, 720.0, 1440.0, 2880.0, 10080.0, 20160.0, 43200.0];
const MAX_SLOTS: f64 = 48.0;
const MAX_POINTS: usize = 4000;
// The window history is read a page at a time.
const HISTORY_PAGE_SIZE: usize = 10;
const SERIES_LIMIT: usize = 6;
// How far back a window's value may look for the evidence it lacks: the windows just before it, until they
// hold this many quota points (at most this many windows).
const PRIOR_POINTS: f64 = 100.0;
const PRIOR_WINDOWS: usize = 24;
const MOVE: u8 = 0;
const MEASURED: u8 = 1;
const UNMEASURED: u8 = 2;
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `^<prefix>\b` over the upper-cased text (case-blind prefix).
fn starts_word(text: &str, prefix: &str) -> bool {
    let upper = text.to_uppercase();
    upper.strip_prefix(prefix).is_some_and(|rest| !rest.chars().next().is_some_and(is_word))
}

/// Nominal length of a limit window from its label; none when unknown.
pub fn quota_window_span_ms(label: &str) -> Option<f64> {
    if starts_word(label, "5H") {
        Some(5.0 * HOUR)
    } else if starts_word(label, "24H") {
        Some(24.0 * HOUR)
    } else if starts_word(label, "7D") || starts_word(label, "W") {
        Some(7.0 * 24.0 * HOUR)
    } else {
        None
    }
}

/// When a window opened, from its reset: one fixed span back, or one calendar month for a
/// monthly window; none when the label does not say.
fn quota_window_opened(label: &str, reset_at: Option<f64>) -> Option<f64> {
    let reset_at = reset_at?;
    if let Some(span) = quota_window_span_ms(label) {
        return Some(reset_at - span);
    }
    if !starts_word(label, "M") {
        return None;
    }
    // `setMonth(getMonth() - 1)` keeps the day number: a short month overflows into the next.
    let fields = local_fields(reset_at as i64);
    let (year, month) = if chrono::Datelike::month(&fields) == 1 {
        (chrono::Datelike::year(&fields) - 1, 12)
    } else {
        (chrono::Datelike::year(&fields), chrono::Datelike::month(&fields) - 1)
    };
    let first = chrono::NaiveDate::from_ymd_opt(year, month, 1)?;
    let date = first + chrono::TimeDelta::days(i64::from(chrono::Datelike::day(&fields)) - 1);
    Some(local_ms(date.and_time(fields.time())) as f64)
}

fn window_order(a: &str, b: &str) -> std::cmp::Ordering {
    let span = |label: &str| quota_window_span_ms(label).unwrap_or(MAX_SAFE);
    (span(a) - span(b))
        .partial_cmp(&0.0)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| mixdog_js::utf16_len(a).cmp(&mixdog_js::utf16_len(b)))
        .then_with(|| mixdog_js::locale_compare(a, b))
}

/// One reading of a limit window.
#[derive(Clone, Copy, Debug)]
pub struct QuotaSample {
    pub ts: i64,
    pub used_pct: f64,
    pub reset_at: Option<i64>,
}

/// A reading to record for one limit window.
#[derive(Clone, Debug)]
pub struct QuotaReading {
    pub provider: String,
    pub account: String,
    pub label: String,
    /// The provider declares the window rolling: its use ages out continuously instead of resetting.
    pub rolling: bool,
    pub sample: QuotaSample,
}

struct Latest {
    ts: i64,
    seen_until: i64,
    used_pct: f64,
    reset_at: Option<i64>,
}

fn same_window(previous: &Latest, reading: &QuotaReading) -> bool {
    let sample = &reading.sample;
    // A rolling window is one window: its use ages out and its reset slides with it.
    // An idle meter reads zero against a reset that may keep moving: no window ran.
    if reading.rolling || (previous.used_pct == 0.0 && sample.used_pct == 0.0) {
        return true;
    }
    if sample.used_pct < previous.used_pct - RESET_DROP_POINTS {
        return false;
    }
    match (previous.reset_at, sample.reset_at) {
        (Some(a), Some(b)) => ((a - b).abs() as f64) <= RESET_TOLERANCE_MS,
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// Stores readings in one transaction. A repeat of the latest reading of its window extends
/// that row; a new reading of the same window keeps the window's first reset, so a drifting
/// countdown never splits one window, except a rolling window's, whose reset slides as its use
/// ages out. Returns the readings taken.
pub fn record_quota_samples(conn: &mut Connection, samples: &[QuotaReading]) -> Result<usize> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut written = 0;
    for reading in samples {
        let key = (&reading.provider, &reading.account, &reading.label);
        let previous: Option<Latest> = tx
            .prepare_cached(
                "SELECT ts,seen_until,used_pct,reset_at FROM quota_samples
                 WHERE provider=?1 AND account=?2 AND label=?3 ORDER BY ts DESC LIMIT 1",
            )?
            .query_row(params![key.0, key.1, key.2], |r| Ok(Latest { ts: r.get(0)?, seen_until: r.get(1)?, used_pct: r.get(2)?, reset_at: r.get(3)? }))
            .optional()?;
        let sample = &reading.sample;
        // A reading older than the span already confirmed arrived late.
        if previous.as_ref().is_some_and(|p| sample.ts <= p.seen_until) {
            continue;
        }
        let same = previous.as_ref().is_some_and(|p| same_window(p, reading));
        match &previous {
            Some(p) if same && (p.used_pct - sample.used_pct).abs() < 0.005 => {
                tx.prepare_cached("UPDATE quota_samples SET seen_until=?1 WHERE provider=?2 AND account=?3 AND label=?4 AND ts=?5")?
                    .execute(params![sample.ts, key.0, key.1, key.2, p.ts])?;
            }
            _ => {
                let reset = if same && !reading.rolling { previous.as_ref().and_then(|p| p.reset_at) } else { sample.reset_at };
                tx.prepare_cached(
                    "INSERT OR IGNORE INTO quota_samples(provider,account,label,ts,seen_until,used_pct,reset_at,rolling)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                )?
                .execute(params![key.0, key.1, key.2, sample.ts, sample.ts, sample.used_pct, reset, reading.rolling])?;
            }
        }
        written += 1;
    }
    tx.commit()?;
    Ok(written)
}

/// The next recorded (provider, account, label) after a key: windows are visited by index
/// probes, never by a scan of the samples.
pub const NEXT_SERIES_SQL: &str = "SELECT provider,account,label FROM quota_samples WHERE (provider,account,label) > (?1,?2,?3)
         ORDER BY provider,account,label LIMIT 1";
/// When a limit was read last, over its two latest rows: when each was first and last confirmed.
pub const LAST_READINGS_SQL: &str = "SELECT ts,seen_until FROM quota_samples WHERE provider=?1 AND account=?2 AND label=?3 ORDER BY ts DESC LIMIT 2";
/// Every reading of one window, oldest first.
pub const WINDOW_ROWS_SQL: &str = "SELECT ts,seen_until,used_pct,reset_at,rolling FROM quota_samples WHERE provider=?1 AND account=?2 AND label=?3 ORDER BY ts";

/// The last reading of a limit by `at`: when it was last confirmed by then, and the percent used, none where its window had been
/// reset by then.
pub fn quota_reading_at(conn: &Connection, provider: &str, account: &str, label: &str, at: i64) -> Result<Option<(i64, Option<f64>)>> {
    let last = "SELECT seen_until,CASE WHEN reset_at<=?4 AND seen_until<reset_at THEN NULL ELSE used_pct END FROM quota_samples
         WHERE provider=?1 AND account=?2 AND label=?3 AND ts<=?4 ORDER BY ts DESC LIMIT 1";
    let reading = conn.prepare_cached(last)?.query_row(params![provider, account, label, at], |r| Ok((r.get::<_, i64>(0)?.min(at), r.get(1)?)));
    Ok(reading.optional()?)
}

/// Since when the last reading of a limit stands: one that says the same again does not count.
pub fn quota_moved_at(conn: &Connection, provider: &str, account: &str, label: &str) -> Result<Option<i64>> {
    Ok(last_readings(conn, provider, account, label)?.first().map(|(first, _)| *first))
}

#[derive(Clone, Debug)]
struct Series {
    provider: String,
    account: String,
    windows: Vec<String>,
}

/// When a limit was read last: its two latest rows, newest first, as (first, last) confirmed.
fn last_readings(conn: &Connection, provider: &str, account: &str, label: &str) -> Result<Vec<(i64, i64)>> {
    let rows = conn
        .prepare_cached(LAST_READINGS_SQL)?
        .query_map(params![provider, account, label], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Whether these readings of another limit of the account show that `label`, last read at `last`, is no longer reported.
/// Two of them after `last` do: one answer without it may be a partial one. A meter that stays flat only holds its row
/// longer, so a row held from `last` past the label's nominal length does too: the window read then has ended.
fn read_on_without(readings: &[(i64, i64)], label: &str, last: i64) -> bool {
    let mut after: Vec<i64> = readings.iter().flat_map(|&(first, until)| [until, first]).filter(|&at| at > last).collect();
    after.dedup();
    after.len() > 1 || quota_window_span_ms(label).is_some_and(|span| readings.iter().any(|&(first, until)| first <= last && until as f64 > last as f64 + span))
}

/// Every recorded subscription account with the limit windows its provider still reports. The one
/// whose meter moved last comes first — the subscription in use. Distinct windows are visited by
/// index probes, never by a scan of the samples.
fn list_quota_series(conn: &Connection) -> Result<Vec<Series>> {
    type Limits = Vec<(String, Vec<(i64, i64)>)>;
    let mut found: Ordered<(Series, Limits)> = Ordered::default();
    let mut next = conn.prepare_cached(NEXT_SERIES_SQL)?;
    // The empty key sorts before every stored one (a provider is never empty).
    let mut cursor: (String, String, String) = (String::new(), String::new(), String::new());
    loop {
        let row: Option<(String, String, String)> =
            next.query_row(params![cursor.0, cursor.1, cursor.2], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let Some(row) = row else { break };
        let readings = last_readings(conn, &row.0, &row.1, &row.2)?;
        let key = format!("{}\u{0}{}", row.0, row.1);
        let entry = found.entry(&key, || (Series { provider: row.0.clone(), account: row.1.clone(), windows: Vec::new() }, Vec::new()));
        entry.1.push((row.2.clone(), readings));
        cursor = row;
    }
    let mut series: Vec<(Series, i64)> = found
        .into_iter()
        .map(|(_, (mut s, limits))| {
            let moved = limits.iter().map(|(_, readings)| readings[0].0).max().unwrap_or(0);
            s.windows = limits
                .iter()
                .filter(|(label, own)| !limits.iter().any(|(_, other)| read_on_without(other, label, own[0].1)))
                .map(|(label, _)| label.clone())
                .collect();
            s.windows.sort_by(|a, b| window_order(a, b));
            (s, moved)
        })
        .collect();
    series.sort_by_key(|(_, moved)| std::cmp::Reverse(*moved));
    Ok(series.into_iter().map(|(s, _)| s).collect())
}

/// The account and window a question names (or the defaults).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub provider: String,
    pub account: String,
    pub label: String,
}

impl Selection {
    pub fn is_weekly(&self) -> bool {
        is_weekly(&self.label)
    }

    fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("provider".into(), self.provider.clone().into());
        out.insert("account".into(), self.account.clone().into());
        out.insert("label".into(), self.label.clone().into());
        Value::Object(out)
    }
}

fn is_weekly(label: &str) -> bool {
    label.eq_ignore_ascii_case("7D") || label.eq_ignore_ascii_case("W")
}

/// No account asked for: the one its account pool has in use (`in_use`, per provider), else the
/// one whose meter moved last. A subscription opens on its weekly window unless a window was
/// asked for; one without a weekly window opens on its shortest.
fn pick_selection(series: &[Series], provider: &str, account: &str, label: &str, in_use: &BTreeMap<String, String>) -> Option<Selection> {
    let chosen = if provider.is_empty() { series.first()?.provider.clone() } else { provider.to_string() };
    let account_id = if account.is_empty() { in_use.get(&chosen).cloned().unwrap_or_default() } else { account.to_string() };
    let entry = series
        .iter()
        .find(|row| row.provider == chosen && row.account == account_id)
        .or_else(|| series.iter().find(|row| row.provider == chosen))
        .or_else(|| series.first())?;
    let wanted = label.to_lowercase();
    let picked =
        entry.windows.iter().find(|w| w.to_lowercase() == wanted).or_else(|| entry.windows.iter().find(|w| is_weekly(w))).or_else(|| entry.windows.first())?;
    Some(Selection { provider: entry.provider.clone(), account: entry.account.clone(), label: picked.clone() })
}

#[derive(Clone, Copy, Debug)]
struct Row {
    ts: f64,
    until: f64,
    used_pct: f64,
    reset_at: Option<f64>,
    rolling: bool,
}

fn read_quota_rows(conn: &Connection, selection: &Selection, label: &str) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare_cached(WINDOW_ROWS_SQL)?;
    let rows = stmt
        .query_map(params![selection.provider, selection.account, label], |r| {
            Ok(Row {
                ts: r.get::<_, i64>(0)? as f64,
                until: r.get::<_, i64>(1)? as f64,
                used_pct: r.get(2)?,
                reset_at: r.get::<_, Option<i64>>(3)?.map(|v| v as f64),
                rolling: r.get(4)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// The readings of a limit under all the sign-ins of its account, the `others` as well, as those of its one meter: each stands until
/// the next, and a reset that drifted from that of the reading before is the same one.
fn read_shared_rows(conn: &Connection, selection: &Selection, others: &[(&Selection, Vec<String>)], label: &str) -> Result<Vec<Row>> {
    let mut rows = read_quota_rows(conn, selection, label)?;
    if others.is_empty() {
        return Ok(rows);
    }
    for (other, _) in others {
        rows.extend(read_quota_rows(conn, other, label)?);
    }
    rows.sort_by(|a, b| a.ts.total_cmp(&b.ts));
    for index in 1..rows.len() {
        let (before, row) = (rows[index - 1], &mut rows[index]);
        if !row.rolling && before.reset_at.zip(row.reset_at).is_some_and(|(a, b)| (a - b).abs() <= RESET_TOLERANCE_MS) {
            row.reset_at = before.reset_at;
        }
        rows[index - 1].until = min(before.until, rows[index].ts);
    }
    Ok(rows)
}

/// A limit window: its readings, span and the estimate its meter rises were split with.
#[derive(Clone, Debug, Default)]
struct Instance {
    key: String,
    rows: Vec<Row>,
    reset_at: Option<f64>,
    peak: f64,
    peak_at: f64,
    exhausted_at: Option<f64>,
    last_pct: f64,
    last_at: f64,
    idle: bool,
    current: bool,
    paced: bool,
    /// Its readings declare it rolling: use ages out continuously, so a fall is real use leaving it.
    rolling: bool,
    /// How far the meter moves on its own ([`series_jitter`]); none on a rolling window.
    jitter: f64,
    start_ms: f64,
    end_ms: f64,
    outside: f64,
    outside_cost_usd: f64,
    outside_unpriced: f64,
    unattributed: f64,
    intervals: Vec<Interval>,
    estimate: Option<Estimate>,
    value: Option<Estimate>,
    /// As `value`, from the rises alone that ran at standard speed: what compares one plan with another.
    standard: Option<Estimate>,
}

/// Readings grouped into limit windows. A run that never left zero is idle — no window was
/// open — and only fills the measured time between the windows around it. `now` is none for a
/// limit its provider no longer reports.
fn quota_instances(rows: &[Row], label: &str, now: Option<f64>) -> Vec<Instance> {
    let mut instances = group_instances(rows);
    mark_open_window(&mut instances, now);
    place_windows(&mut instances, label, now);
    let jitter = series_jitter(&instances);
    for instance in &mut instances {
        instance.jitter = if instance.rolling { 0.0 } else { jitter };
    }
    instances
}

/// The series' jitter band: the deepest fall below the highest reading so far inside any window that does not roll.
/// Use there only accumulates, so such a fall is the meter's own movement, and a move no larger than it cannot be told
/// from that movement.
fn series_jitter(instances: &[Instance]) -> f64 {
    let mut band = 0.0;
    for instance in instances.iter().filter(|i| !i.rolling) {
        let mut highest = 0.0;
        for row in &instance.rows {
            highest = max(highest, row.used_pct);
            band = max(band, highest - row.used_pct);
        }
    }
    band
}

/// Readings grouped by window: a moved reset or a fall opens the next one, except on a window that declares itself
/// rolling, where use ages out and the reset slides with it.
fn group_instances(rows: &[Row]) -> Vec<Instance> {
    let mut groups: Vec<Vec<Row>> = Vec::new();
    for row in rows {
        let new_group = match groups.last().and_then(|g| g.last()) {
            None => true,
            Some(previous) => !(row.rolling && previous.rolling) && (row.reset_at != previous.reset_at || row.used_pct < previous.used_pct - RESET_DROP_POINTS),
        };
        if new_group {
            groups.push(Vec::new());
        }
        if let Some(group) = groups.last_mut() {
            group.push(*row);
        }
    }
    groups
        .into_iter()
        .map(|group| {
            let first = group[0];
            let last = group[group.len() - 1];
            let mut peak = first;
            for row in &group {
                if row.used_pct > peak.used_pct {
                    peak = *row;
                }
            }
            let rolling = group.iter().any(|r| r.rolling);
            Instance {
                key: js_number(first.ts).to_string(),
                // A rolling window's reset slides: it opened by its first and next frees up at its latest.
                reset_at: if rolling { last.reset_at } else { first.reset_at },
                peak: peak.used_pct,
                peak_at: peak.ts,
                exhausted_at: group.iter().find(|r| r.used_pct >= 100.0).map(|r| r.ts),
                last_pct: last.used_pct,
                last_at: last.until,
                idle: peak.used_pct == 0.0,
                rolling,
                rows: group,
                ..Instance::default()
            }
        })
        .collect()
}

/// After a reset, early or on time, the meter reads zero until the next request: that last run is the window open
/// now, not a gap between windows. A limit no longer reported (no `now`) has none open.
fn mark_open_window(instances: &mut [Instance], now: Option<f64>) {
    let any_active = instances.iter().any(|i| !i.idle);
    if let Some(now) = now
        && let Some(latest) = instances.last_mut()
        && latest.idle
        && any_active
        && latest.reset_at.is_none_or(|r| r > now)
    {
        latest.idle = false;
    }
}

/// Each window's span: its clock started at its opening, and an idle run fills the time between the windows around it.
/// The last window of a limit no longer reported (no `now`) ended with its last reading.
fn place_windows(instances: &mut [Instance], label: &str, now: Option<f64>) {
    let mut previous_end = f64::NEG_INFINITY;
    for index in 0..instances.len() {
        if instances[index].idle {
            continue;
        }
        let next_ts = instances.get(index + 1).map(|n| n.rows[0].ts);
        let has_next = next_ts.is_some();
        let instance = &mut instances[index];
        let first_ts = instance.rows[0].ts;
        // A window's clock started at its opening: never after its first reading, never inside
        // the window before it.
        let opened = quota_window_opened(label, instance.rows[0].reset_at);
        instance.paced = opened.is_some();
        instance.start_ms = max(min(opened.unwrap_or(first_ts), first_ts), previous_end);
        let latest_end = next_ts.unwrap_or(if now.is_some() { f64::INFINITY } else { instance.last_at });
        instance.end_ms = max(min(instance.reset_at.unwrap_or(instance.last_at), latest_end), instance.last_at);
        instance.current = now.is_some_and(|now| !has_next && instance.reset_at.is_none_or(|r| r > now));
        previous_end = instance.end_ms;
    }
    let mut before = f64::NEG_INFINITY;
    for instance in instances.iter_mut() {
        if instance.idle {
            instance.start_ms = max(instance.rows[0].ts, before);
        } else {
            before = instance.end_ms;
        }
    }
    let mut after = f64::INFINITY;
    for instance in instances.iter_mut().rev() {
        if instance.idle {
            instance.end_ms = max(instance.start_ms, min(instance.last_at, after));
        } else {
            after = instance.start_ms;
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Point {
    at: f64,
    percent: f64,
    kind: u8,
}

/// The meter's path through a run of windows.
fn quota_points(instances: &[&Instance]) -> Vec<Point> {
    let mut points: Vec<Point> = Vec::new();
    fn add(points: &mut Vec<Point>, time: f64, value: f64, kind: u8) {
        let at = round(time);
        let percent = round_to(value, 2);
        if let Some(last) = points.last()
            && last.at == at
            && last.percent == percent
        {
            return;
        }
        let kind = if points.is_empty() { MOVE } else { kind };
        points.push(Point { at, percent, kind });
    }
    let stretch = |from: f64, to: f64| {
        if to - from > MEASURED_GAP_MS { UNMEASURED } else { MEASURED }
    };
    for instance in instances {
        if instance.idle {
            if instance.end_ms > instance.start_ms {
                let prior = points.last().map_or(instance.start_ms, |p| p.at);
                add(&mut points, instance.start_ms, 0.0, stretch(prior, instance.start_ms));
                add(&mut points, instance.end_ms, 0.0, MEASURED);
            }
            continue;
        }
        // Between windows the meter sits at zero, and every window opens there.
        if instance.start_ms < instance.rows[0].ts {
            let prior = points.last().map_or(instance.start_ms, |p| p.at);
            add(&mut points, instance.start_ms, 0.0, stretch(prior, instance.start_ms));
        }
        for row in &instance.rows {
            let prior = points.last().map_or(row.ts, |p| p.at);
            add(&mut points, row.ts, row.used_pct, stretch(prior, row.ts));
            if row.until > row.ts {
                add(&mut points, row.until, row.used_pct, MEASURED);
            }
        }
        if instance.current {
            continue;
        }
        add(&mut points, instance.end_ms, instance.last_pct, stretch(instance.last_at, instance.end_ms));
        add(&mut points, instance.end_ms, 0.0, MEASURED);
    }
    points
}

/// The meter at `time` on a path: linear between vertices, flat after the last.
fn value_at(points: &[Point], time: f64) -> f64 {
    if points.is_empty() || time < points[0].at {
        return 0.0;
    }
    let (mut low, mut high) = (0usize, points.len() - 1);
    while low < high {
        let mid = (low + high + 1) >> 1;
        if points[mid].at <= time {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let Point { at, percent: value, .. } = points[low];
    match points.get(low + 1) {
        Some(next) if next.kind != MOVE && next.at != at => value + ((next.percent - value) * (time - at)) / (next.at - at),
        _ => value,
    }
}

/// The path within `[from_ms, to_ms]`: a drawn stretch that crosses an edge is cut there, at its value on the edge.
fn clip_points(points: &[Point], from_ms: f64, to_ms: f64) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::new();
    let push = |out: &mut Vec<Point>, at: f64, percent: f64, kind: u8| {
        let kind = if out.is_empty() { MOVE } else { kind };
        out.push(Point { at, percent, kind });
    };
    for (index, &point) in points.iter().enumerate() {
        let drawn_from = index.checked_sub(1).map(|i| points[i]).filter(|_| point.kind != MOVE);
        let edge = |prev: Point, at: f64| round_to(prev.percent + ((point.percent - prev.percent) * (at - prev.at)) / (point.at - prev.at), 2);
        if let Some(prev) = drawn_from
            && prev.at < from_ms
            && point.at > from_ms
        {
            push(&mut out, from_ms, edge(prev, from_ms), MOVE);
        }
        if point.at >= from_ms && point.at <= to_ms {
            push(&mut out, point.at, point.percent, point.kind);
        }
        if let Some(prev) = drawn_from
            && prev.at < to_ms
            && point.at > to_ms
        {
            push(&mut out, to_ms, edge(prev, to_ms), point.kind);
        }
    }
    out
}

/// Thin a long path to the first, last, highest and lowest vertex per step.
fn decimate(points: Vec<Point>, from_ms: f64, to_ms: f64) -> Vec<Point> {
    if points.len() <= MAX_POINTS {
        return points;
    }
    let step = (to_ms - from_ms) / (MAX_POINTS as f64 / 4.0);
    let mut kept = Vec::new();
    let mut bucket: Option<f64> = None;
    let mut group: Vec<Point> = Vec::new();
    fn flush(group: &mut Vec<Point>, kept: &mut Vec<Point>) {
        if group.is_empty() {
            return;
        }
        let (mut high, mut low) = (0usize, 0usize);
        for (i, p) in group.iter().enumerate() {
            if p.percent > group[high].percent {
                high = i;
            }
            if p.percent < group[low].percent {
                low = i;
            }
        }
        let last = group.len() - 1;
        for (i, p) in group.iter().enumerate() {
            if i == 0 || i == high || i == low || i == last {
                kept.push(*p);
            }
        }
        group.clear();
    }
    for point in points {
        let index = ((point.at - from_ms) / step).floor();
        if bucket != Some(index) || point.kind == MOVE {
            flush(&mut group, &mut kept);
            bucket = Some(index);
        }
        group.push(point);
    }
    flush(&mut group, &mut kept);
    kept
}

/// One record row, summed per minute and model.
#[derive(Clone, Debug)]
struct Event {
    ts: f64,
    model: String,
    turns: f64,
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    cost_usd: f64,
    cost_known_turns: f64,
    unmeasured_turns: f64,
    speed_output: f64,
    speed_ms: f64,
    tokens: f64,
    span_ms: f64,
}

impl Event {
    /// The stretch of the record's run, which ended at `ts`, inside (from_ms, to_ms].
    fn run_in(&self, from_ms: f64, to_ms: f64) -> (f64, f64) {
        if self.span_ms <= 0.0 {
            return (self.ts, self.ts);
        }
        (max(self.ts - self.span_ms, from_ms), min(self.ts, to_ms))
    }

    fn fraction_in(&self, from_ms: f64, to_ms: f64) -> f64 {
        if self.span_ms <= 0.0 {
            return if self.ts > from_ms && self.ts <= to_ms { 1.0 } else { 0.0 };
        }
        max(0.0, min(self.ts, to_ms) - max(self.ts - self.span_ms, from_ms)) / self.span_ms
    }

    /// The stretches of the record's run that `covered`, stretches of that run, leave out, each with the part of the
    /// record it is.
    fn uncovered(&self, covered: &mut [(f64, f64)]) -> Vec<(f64, f64, f64)> {
        if self.span_ms <= 0.0 {
            return if covered.is_empty() { vec![(self.ts, self.ts, 1.0)] } else { Vec::new() };
        }
        covered.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut gaps = Vec::new();
        let mut at = self.ts - self.span_ms;
        for &(from_ms, to_ms) in covered.iter() {
            if from_ms > at {
                gaps.push((at, from_ms, (from_ms - at) / self.span_ms));
            }
            at = max(at, to_ms);
        }
        if self.ts > at {
            gaps.push((at, self.ts, (self.ts - at) / self.span_ms));
        }
        gaps
    }

    fn weight(&self, weight: Weight) -> f64 {
        match weight {
            Weight::Turns => self.turns,
            Weight::CostUsd => self.cost_usd,
            Weight::Tokens => self.tokens,
        }
    }
}

/// Index of the first record later than `time`; records are sorted by ts.
fn first_after(events: &[Event], time: f64) -> usize {
    let (mut low, mut high) = (0usize, events.len());
    while low < high {
        let mid = (low + high) >> 1;
        if events[mid].ts <= time {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low
}

/// Records written before accounts were recorded carry none. They were made through the
/// account the meter was used through when recording began: the one on the earliest record
/// of any provider sharing the meter that names an account.
fn legacy_account_owner(conn: &Connection, providers: &[String]) -> Result<Option<String>> {
    let mut routes = conn.prepare_cached(
        "SELECT id,json_extract(signature,'$[8]') FROM usage_routes
         WHERE json_extract(signature,'$[0]')=?1 AND COALESCE(json_extract(signature,'$[8]'),'')<>''",
    )?;
    let mut earliest = conn.prepare_cached("SELECT MIN(ts) FROM usage_events WHERE route=?1")?;
    let mut best: Option<(i64, String)> = None;
    for provider in providers {
        let named: Vec<(i64, String)> = routes.query_map([provider.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
        for (route, account) in named {
            let ts: Option<i64> = earliest.query_row([route], |r| r.get(0))?;
            if let Some(ts) = ts
                && best.as_ref().is_none_or(|(held, _)| ts < *held)
            {
                best = Some((ts, account));
            }
        }
    }
    Ok(best.map(|(_, account)| account))
}

enum ModelScope {
    All,
    Prefix(String),
    /// Antigravity's `5H`/`7D` Gemini windows: Gemini models (minus Argon in windows where a
    /// separate `7D Argon` bucket was reported), plus `"default"` turns whose preset (`acp-antigravity`)
    /// runs Gemini by default.
    AntigravityGemini {
        argon_excluded: Vec<(f64, f64)>,
    },
    Tokens(&'static [&'static str]),
}

fn model_separator(c: char) -> bool {
    matches!(c, '-' | '_' | '/' | '.' | '@')
}

fn names_model(model: &str, tokens: &[&str]) -> bool {
    tokens.iter().any(|token| {
        model.char_indices().any(|(at, _)| {
            model[at..].starts_with(token) && {
                let before = model[..at].chars().next_back();
                let after = model[at + token.len()..].chars().next();
                before.is_none_or(model_separator) && after.is_none_or(model_separator)
            }
        })
    })
}

impl ModelScope {
    fn matches(&self, model: &str, ts: f64) -> bool {
        let model = model.to_lowercase();
        match self {
            Self::All => true,
            Self::Prefix(prefix) => model == *prefix || model.starts_with(&format!("{prefix}-")),
            Self::AntigravityGemini { argon_excluded } => {
                if model == "default" {
                    return true;
                }
                if !names_model(&model, &["gemini"]) {
                    return false;
                }
                if !names_model(&model, &["argon"]) {
                    return true;
                }
                !argon_excluded.iter().any(|&(start, end)| (start < end && ts > start && ts <= end) || (start == end && ts == start))
            }
            Self::Tokens(include) => names_model(&model, include),
        }
    }
}

fn is_antigravity_provider(provider: &str) -> bool {
    matches!(provider, "antigravity-oauth" | "acp-antigravity" | "acp-antigravity-cli")
}

/// Windows among `windows` during which a separate `7D Argon` bucket was reported for the same
/// `(provider, account)`: Argon turns in those windows belong to `7D Argon` rather than `5H`/`7D`.
fn argon_excluded_windows(conn: &Connection, selection: &Selection, windows: &[&Instance]) -> Result<Vec<(f64, f64)>> {
    if !is_antigravity_provider(&selection.provider) {
        return Ok(Vec::new());
    }
    let label = mixdog_js::js_trim(&selection.label);
    if !label.eq_ignore_ascii_case("5H") && !label.eq_ignore_ascii_case("7D") {
        return Ok(Vec::new());
    }
    if windows.is_empty() {
        return Ok(Vec::new());
    }
    // `quota_samples` is clustered by `(provider, account, label, ts)` with `seen_until INTEGER NOT NULL`;
    // `ORDER BY ts DESC` seeks directly to `ts <= ?5` from the newest side instead of scanning older rows.
    let mut stmt = conn.prepare_cached(
        "SELECT 1 FROM quota_samples
         WHERE provider=?1 AND account=?2 AND label=?3 AND ts<=?5 AND seen_until>=?4
         ORDER BY ts DESC LIMIT 1",
    )?;
    let mut excluded = Vec::new();
    for w in windows {
        let Some(first) = w.rows.first() else {
            continue;
        };
        if !first.ts.is_finite() || !w.last_at.is_finite() {
            continue;
        }
        let min_until = first.ts.ceil() as i64;
        let max_ts = w.last_at.floor() as i64;
        let overlaps = stmt.query_row(params![selection.provider, selection.account, "7D Argon", min_until, max_ts], |_| Ok(())).optional()?.is_some();
        if overlaps {
            excluded.push((w.start_ms, w.end_ms));
        }
    }
    Ok(excluded)
}

/// Model-family limits meter one family rather than the whole subscription: Anthropic's
/// `7D <family>` labels and Antigravity's per-family Gemini, Argon and Claude/GPT windows.
fn model_family_scope(selection: &Selection, argon_excluded: Vec<(f64, f64)>) -> ModelScope {
    if selection.provider == "anthropic-oauth" && selection.label.starts_with("7D ") {
        let tail = mixdog_js::js_trim(&selection.label[3..]).to_lowercase();
        let separators = mixdog_js::JsRegex::new_static(r"[\s_]+", "g");
        return ModelScope::Prefix(format!("claude-{}", separators.replace_all_with(&tail, |_| "-".to_string())));
    }
    if is_antigravity_provider(&selection.provider) {
        let label = mixdog_js::js_trim(&selection.label);
        if label.eq_ignore_ascii_case("5H") || label.eq_ignore_ascii_case("7D") {
            return ModelScope::AntigravityGemini { argon_excluded };
        }
        if label.eq_ignore_ascii_case("7D Argon") {
            return ModelScope::Tokens(&["argon"]);
        }
        if label.eq_ignore_ascii_case("5H Claude/GPT") || label.eq_ignore_ascii_case("7D Claude/GPT") {
            return ModelScope::Tokens(&["claude", "gpt"]);
        }
    }
    ModelScope::All
}

fn providers_for_meter(selection: &Selection, meter_providers: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut providers = vec![selection.provider.clone()];
    if let Some(peers) = meter_providers.get(&selection.provider) {
        for peer in peers {
            if !peer.is_empty() && !providers.contains(peer) {
                providers.push(peer.clone());
            }
        }
    }
    providers
}

/// `YYYY-MM-DD` of a record's `day` (`YYYYMMDD`).
fn day_text(day: i64) -> String {
    let day = day.to_string();
    format!("{}-{}-{}", &day[..4], &day[4..6], &day[6..])
}

/// The best (lowest) origin rank of each day in [first_day, last_day] and model of the provider, keyed `day\0model`.
fn best_origin_ranks(conn: &Connection, provider: &str, first_day: &str, last_day: &str) -> Result<HashMap<String, Option<f64>>> {
    let mut best: HashMap<String, Option<f64>> = HashMap::new();
    let mut ranks = conn.prepare_cached("SELECT day,model,MIN(rank) AS rank FROM daily WHERE provider=?1 AND day BETWEEN ?2 AND ?3 GROUP BY day,model")?;
    let rows =
        ranks.query_map(params![provider, first_day, last_day], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<f64>>(2)?)))?;
    for row in rows {
        let (day, model, rank) = row?;
        best.insert(format!("{day}\u{0}{model}"), rank);
    }
    Ok(best)
}

/// The records of provider `?1`'s account (`?2`, or unlabeled when `?3` is empty) whose runs reach into [`?4`, `?5`],
/// summed per end, run and model. A record still running at `?5` ends no later than the longest run of its routes past
/// it, which bounds the read on the time index.
fn quota_events_sql() -> String {
    format!(
        "WITH routes AS (
            SELECT id,json_extract(signature,'$[1]') AS model,json_extract(signature,'$[7]') AS rank,
                {} AS speed_tier
            FROM usage_routes
            WHERE json_extract(signature,'$[0]')=?1 AND COALESCE(json_extract(signature,'$[8]'),'') IN (?2,?3)
                AND json_extract(signature,'$[4]')<>'{NO_USAGE_COST_SOURCE}'
        ),
        reach AS (
            SELECT ?5+COALESCE(MAX((SELECT MAX(d.duration_ms) FROM usage_events d WHERE d.route=routes.id)),0) AS ms FROM routes
        )
        SELECT e.ts,e.day,r.model,r.rank,COUNT(*) AS turns,
            SUM(e.input) AS input,SUM(e.output) AS output,SUM(e.cache_read) AS cacheRead,
            SUM(e.cache_write) AS cacheWrite,SUM(e.cost_usd) AS costUsd,COUNT(e.cost_usd) AS priced,
            SUM(CASE WHEN e.duration_ms>0 AND e.output>0 THEN e.output ELSE 0 END) AS speedOutput,
            SUM(CASE WHEN e.duration_ms>0 AND e.output>0 THEN e.duration_ms ELSE 0 END) AS speedMs,
            r.speed_tier,COALESCE(e.duration_ms,0) AS spanMs
        FROM usage_events e JOIN routes r ON r.id=e.route
        WHERE e.ts>=?4 AND e.ts<=(SELECT ms FROM reach) AND e.ts-COALESCE(e.duration_ms,0)<=?5
        GROUP BY e.ts,e.day,r.model,r.rank,r.speed_tier,COALESCE(e.duration_ms,0)
        ORDER BY e.ts",
        speed_tier_sql("signature")
    )
}

/// The token records of every provider sharing `selection`'s meter whose runs reach into
/// [from_ms, to_ms], summed per end, run and model, keeping the best-ranked origin per provider,
/// day and model like the usage rollups. Records without an account belong to the legacy owner
/// only, or to every account while no record names one.
fn read_quota_events(
    conn: &Connection,
    selection: &Selection,
    providers: &[String],
    argon_excluded: Vec<(f64, f64)>,
    from_ms: f64,
    to_ms: f64,
) -> Result<Vec<Event>> {
    let owner = legacy_account_owner(conn, providers)?;
    let unlabeled = match &owner {
        Some(o) if *o != selection.account => selection.account.as_str(),
        _ => "",
    };
    let scope = model_family_scope(selection, argon_excluded);
    let sql = quota_events_sql();
    struct Raw {
        ts: i64,
        day: i64,
        model: String,
        rank: Option<f64>,
        turns: f64,
        input: Option<f64>,
        output: Option<f64>,
        cache_read: Option<f64>,
        cache_write: Option<f64>,
        cost_usd: Option<f64>,
        priced: f64,
        speed_output: Option<f64>,
        speed_ms: Option<f64>,
        tier: SpeedTier,
        span_ms: f64,
    }
    let mut events = Vec::new();
    for provider in providers {
        let raws: Vec<Raw> = {
            let mut stmt = conn.prepare_cached(&sql)?;
            stmt.query_map(params![provider.as_str(), selection.account, unlabeled, from_ms, to_ms], |r| {
                Ok(Raw {
                    ts: r.get(0)?,
                    day: r.get(1)?,
                    model: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    rank: r.get(3)?,
                    turns: r.get::<_, i64>(4)? as f64,
                    input: r.get(5)?,
                    output: r.get(6)?,
                    cache_read: r.get(7)?,
                    cache_write: r.get(8)?,
                    cost_usd: r.get(9)?,
                    priced: r.get::<_, i64>(10)? as f64,
                    speed_output: r.get(11)?,
                    speed_ms: r.get(12)?,
                    tier: r.get(13)?,
                    span_ms: r.get::<_, f64>(14)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?
        };
        // A record's day is the one it ended on: for a record still running at `to_ms`, a day past it.
        let (Some(first_day), Some(last_day)) = (raws.iter().map(|r| r.day).min(), raws.iter().map(|r| r.day).max()) else {
            continue;
        };
        let best = best_origin_ranks(conn, provider, &day_text(first_day), &day_text(last_day))?;
        let unmeasuring = is_unmeasuring_provider(provider);
        events.reserve(raws.len());
        for row in raws {
            if !scope.matches(&row.model, row.ts as f64) {
                continue;
            }
            let key = format!("{}\u{0}{}", day_text(row.day), row.model);
            if best.get(&key) != Some(&row.rank) {
                continue;
            }
            // `usage.x || 0`: the measurement normalization, then NaN and absent read as zero.
            let (input, cache_read, cache_write, cost_usd, known, unmeasured) = if unmeasuring {
                (0.0, 0.0, 0.0, 0.0, 0.0, row.turns)
            } else {
                (row.input.unwrap_or(0.0), row.cache_read.unwrap_or(0.0), row.cache_write.unwrap_or(0.0), row.cost_usd.unwrap_or(0.0), row.priced, 0.0)
            };
            let output = row.output.unwrap_or(0.0);
            events.push(Event {
                ts: row.ts as f64,
                model: row.tier.key(&row.model),
                turns: row.turns,
                input,
                output,
                cache_read,
                cache_write,
                cost_usd,
                cost_known_turns: known,
                unmeasured_turns: unmeasured,
                speed_output: row.speed_output.unwrap_or(0.0),
                speed_ms: row.speed_ms.unwrap_or(0.0),
                tokens: input + output + cache_read + cache_write,
                span_ms: row.span_ms,
            });
        }
    }
    if providers.len() > 1 {
        events.sort_by(|a, b| a.ts.total_cmp(&b.ts));
    }
    Ok(events)
}

/// The windows just before `instance`, oldest first: where its value looks for the evidence it lacks.
/// `listed` is every non-idle window (indices), oldest first.
fn earlier_windows(all: &[Instance], listed: &[usize], instance: usize) -> Vec<usize> {
    let mut earlier: Vec<usize> = Vec::new();
    let mut points = 0.0;
    for &index in listed.iter().rev() {
        if points >= PRIOR_POINTS || earlier.len() >= PRIOR_WINDOWS {
            break;
        }
        if all[index].start_ms >= all[instance].start_ms {
            continue;
        }
        earlier.insert(0, index);
        points += all[index].peak;
    }
    earlier
}

/// Every window `shown` reads records for: itself and its calibration.
fn calibrated_windows(all: &[Instance], listed: &[usize], shown: &[usize]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let mut push = |index: usize| {
        if !out.contains(&index) {
            out.push(index);
        }
    };
    for &instance in shown {
        for index in earlier_windows(all, listed, instance) {
            push(index);
        }
    }
    for &instance in shown {
        push(instance);
    }
    out
}

/// A rise of `points` over (from_ms, to_ms], with the records that ran in it.
fn covered_interval(from_ms: f64, to_ms: f64, points: f64, events: &[Event], longest_run: f64) -> Interval {
    let start = first_after(events, from_ms);
    let end = first_after(events, to_ms + longest_run);
    let (mut cost, mut tokens, mut turns, mut priced, mut standard) = (0.0, 0.0, 0.0, 0.0, true);
    for event in &events[start..end] {
        let f = event.fraction_in(from_ms, to_ms);
        standard &= f <= 0.0 || SpeedTier::split_key(&event.model).1 == SpeedTier::Standard;
        cost += f * event.cost_usd;
        tokens += f * event.tokens;
        turns += f * event.turns;
        priced += f * event.cost_known_turns;
    }
    let (mut weight, mut total) = (Weight::Turns, turns);
    if cost > 0.0 {
        weight = Weight::CostUsd;
        total = cost;
    } else if tokens > 0.0 {
        weight = Weight::Tokens;
        total = tokens;
    }
    let priced = turns > 0.0 && priced == turns;
    Interval { from_ms, to_ms, points, cost_usd: cost, start, end, weight, total, external: 0.0, unattributed: 0.0, priced, standard }
}

/// A rise no record ran in: `external` points of outside use, the rest unattributed.
fn uncovered_interval(from_ms: f64, to_ms: f64, points: f64, external: f64) -> Interval {
    let unattributed = points - external;
    let (priced, standard) = (false, false);
    Interval { from_ms, to_ms, points, cost_usd: 0.0, start: 0, end: 0, weight: Weight::Turns, total: 0.0, external, unattributed, priced, standard }
}

/// One window's readings told apart into Mixdog's rises, each with the records behind it, outside use and what the
/// readings cannot assign.
///
/// - A reading a record ran up to, since the last rise, rises above that rise by Mixdog's use; one at or below it
///   books nothing, so the records running through a dip count in the next rise. A rolling meter steps from every
///   reading instead.
/// - The meter settles a request a reading late: a rise right after a Mixdog rise read only once, with a record that
///   ended since the reading before, is that rise's own lagged debit and joins it, so its records count once. Across
///   an unmeasured gap it cannot be told from other use and is unattributed.
/// - A stretch of readings no record ran in is judged by its net move: within the series' jitter band it is the
///   meter's own movement and books nothing, keeping the last rise as the base; past it, the excess is outside use and
///   the band unattributed, booked where its readings rose ([`stretch_rises`]).
fn window_intervals(instance: &Instance, events: &[Event], finer: &[Interval]) -> Vec<Interval> {
    let longest_run = events.iter().fold(0.0, |m, e| max(m, e.span_ms));
    let ran_in = |from_ms: f64, to_ms: f64| {
        events[first_after(events, from_ms)..first_after(events, to_ms + longest_run)].iter().any(|e| e.fraction_in(from_ms, to_ms) > 0.0)
    };
    let rows = &instance.rows;
    let mut intervals: Vec<Interval> = Vec::new();
    let (mut base_ms, mut base_pct) = (instance.start_ms, 0.0);
    // The reading that last rose by Mixdog's use, and when the reading before it was last confirmed.
    let mut last_rise: Option<(usize, f64)> = None;
    let mut index = 0;
    while index < rows.len() {
        let row = rows[index];
        let delta = row.used_pct - base_pct;
        if ran_in(base_ms, row.ts) {
            if delta > 0.0 {
                intervals.push(covered_interval(base_ms, row.ts, delta, events, longest_run));
                last_rise = Some((index, if index > 0 { rows[index - 1].until } else { instance.start_ms }));
                (base_ms, base_pct) = (row.ts, row.used_pct);
            } else if instance.rolling {
                (base_ms, base_pct) = (row.ts, row.used_pct);
                last_rise = None;
            }
            index += 1;
            continue;
        }
        let lagged = last_rise.is_some_and(|(rise, confirmed)| {
            let read = rows[rise];
            rise + 1 == index && read.until == read.ts && first_after(events, confirmed) < first_after(events, read.ts)
        });
        if delta > 0.0 && lagged {
            if row.ts - rows[index - 1].ts <= MEASURED_GAP_MS {
                let rise = intervals.last_mut().expect("the rise the lagged debit settles");
                rise.points += delta;
                rise.to_ms = row.ts;
            } else {
                intervals.push(uncovered_interval(base_ms, row.ts, delta, 0.0));
            }
            last_rise = None;
            (base_ms, base_pct) = (row.ts, row.used_pct);
            index += 1;
            continue;
        }
        let mut end = index + 1;
        if !instance.rolling {
            while end < rows.len() && !ran_in(rows[end - 1].ts, rows[end].ts) {
                end += 1;
            }
        }
        let last = rows[end - 1];
        let net = last.used_pct - base_pct;
        if instance.rolling {
            if net > 0.0 {
                intervals.push(uncovered_interval(base_ms, last.ts, net, net));
            }
            (base_ms, base_pct) = (last.ts, last.used_pct);
        } else if net <= instance.jitter {
            base_ms = last.ts;
        } else {
            let rises = stretch_rises(&rows[index..end], base_ms, base_pct);
            let risen = rises.iter().fold(0.0, |sum, rise| sum + rise.2);
            for (from_ms, to_ms, rise) in rises {
                let share = rise / risen;
                intervals.push(uncovered_interval(from_ms, to_ms, net * share, (net - instance.jitter) * share));
            }
            (base_ms, base_pct) = (last.ts, last.used_pct);
        }
        last_rise = None;
        index = end;
    }
    for interval in intervals.iter_mut().filter(|i| i.total > 0.0) {
        (interval.external, interval.unattributed) = finer_split(interval, finer);
    }
    intervals
}

/// Each reading of a stretch that rose above the highest one before it, from (`from_ms`, `from_pct`): the time since
/// that highest reading and the points it rose by. What the stretch books is shared out by these rises, so it lands
/// where the meter moved, and a meter that only climbs books each step as it read.
fn stretch_rises(rows: &[Row], from_ms: f64, from_pct: f64) -> Vec<(f64, f64, f64)> {
    let (mut high_ms, mut high) = (from_ms, from_pct);
    let mut rises = Vec::new();
    for row in rows {
        if row.used_pct > high {
            rises.push((high_ms, row.ts, row.used_pct - high));
            (high_ms, high) = (row.ts, row.used_pct);
        }
    }
    rises
}

/// The points of a covered rise that a finer meter puts outside Mixdog and leaves unattributed over the same time, in
/// proportion to the finer points that overlap it.
fn finer_split(interval: &Interval, finer: &[Interval]) -> (f64, f64) {
    let (mut total, mut outside, mut unattributed) = (0.0, 0.0, 0.0);
    for rise in finer {
        let part = rise.points * interval_share(rise, interval.from_ms, interval.to_ms);
        if !(part > 0.0) {
            continue;
        }
        total += part;
        outside += part * rise.external / rise.points;
        unattributed += part * rise.unattributed / rise.points;
    }
    if total > 0.0 { (interval.points * outside / total, interval.points * unattributed / total) } else { (0.0, 0.0) }
}

/// The points of an interval that are not Mixdog's: outside use, with its value, and unattributed points, which have
/// none.
#[derive(Clone, Copy, Debug)]
struct Outside {
    from_ms: f64,
    to_ms: f64,
    points: f64,
    unattributed: f64,
    cost_usd: Option<f64>,
}

/// What one meter rise credits one record: the part of the record that ran in the rise, the stretch
/// it ran over, and the points of the rise that are its share.
#[derive(Clone, Copy, Debug)]
struct Piece {
    event: usize,
    from_ms: f64,
    to_ms: f64,
    fraction: f64,
    share: f64,
}

/// The records behind a rise.
fn covering_records(rise: &Interval, events: &[Event]) -> Vec<usize> {
    (rise.start..rise.end).filter(|&index| events[index].fraction_in(rise.from_ms, rise.to_ms) > 0.0).collect()
}

/// Each shown window's rises split among the records that ran in them, and the points that are not Mixdog's. A record
/// that spans rises appears once per rise, with the part of it in that rise, and once per stretch of its run no rise
/// covers. The dollar value is the covered priced cost over the points it moved, the earlier windows standing in for
/// what its own evidence lacks ([`quota_value`]); unattributed points have none.
fn allocate_quota(all: &mut [Instance], instances: &[usize], events: &[Event], finer: &[Interval], listed: &[usize]) -> (Vec<Piece>, Vec<Outside>) {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut covered: Vec<Vec<(f64, f64)>> = vec![Vec::new(); events.len()];
    let mut outside: Vec<Outside> = Vec::new();
    let mut calibration: HashMap<usize, Vec<Interval>> = HashMap::new();
    for &index in instances {
        let earlier = earlier_windows(all, listed, index);
        let mut prior: Vec<Interval> = Vec::new();
        for window in earlier {
            let held = calibration.entry(window).or_insert_with(|| window_intervals(&all[window], events, finer));
            prior.extend(held.iter().cloned());
        }
        let intervals = window_intervals(&all[index], events, finer);
        let own: Vec<&Interval> = intervals.iter().filter(|i| is_value_evidence(i)).collect();
        let newest_first: Vec<&Interval> = prior.iter().rev().filter(|i| is_value_evidence(i)).collect();
        let estimate = quota_value(&own, &newest_first, |rise| covering_records(rise, events));
        let value = estimate.clone().filter(|e| e.samples >= MIN_VALUE_SAMPLES);
        let [own, newest_first] = [own, newest_first].map(|rises| rises.into_iter().filter(|rise| rise.standard).collect::<Vec<_>>());
        let standard = quota_value(&own, &newest_first, |rise| covering_records(rise, events)).filter(|e| e.samples >= MIN_VALUE_SAMPLES);
        let instance = &mut all[index];
        instance.outside = 0.0;
        instance.outside_cost_usd = 0.0;
        instance.outside_unpriced = 0.0;
        instance.unattributed = 0.0;
        for interval in &intervals {
            let (external, unattributed) = (interval.external, interval.unattributed);
            if interval.total > 0.0 {
                for event_index in interval.start..interval.end {
                    let event = &events[event_index];
                    let fraction = event.fraction_in(interval.from_ms, interval.to_ms);
                    if fraction <= 0.0 {
                        continue;
                    }
                    let (from_ms, to_ms) = event.run_in(interval.from_ms, interval.to_ms);
                    covered[event_index].push((from_ms, to_ms));
                    let share = ((interval.points - external - unattributed) * fraction * event.weight(interval.weight)) / interval.total;
                    pieces.push(Piece { event: event_index, from_ms, to_ms, fraction, share });
                }
            }
            if external > 0.0 || unattributed > 0.0 {
                let cost_usd = value.as_ref().map(|v| external * v.cost_per_percent);
                outside.push(Outside { from_ms: interval.from_ms, to_ms: interval.to_ms, points: external, unattributed, cost_usd });
                instance.outside += external;
                instance.unattributed += unattributed;
                match cost_usd {
                    None => instance.outside_unpriced += external,
                    Some(c) => instance.outside_cost_usd += c,
                }
            }
        }
        instance.intervals = intervals;
        instance.estimate = estimate;
        instance.value = value;
        instance.standard = standard;
    }
    // The stretches of a record that ran where no shown rise did are still its usage, with no share.
    for (index, ranges) in covered.iter_mut().enumerate() {
        for (from_ms, to_ms, fraction) in events[index].uncovered(ranges) {
            pieces.push(Piece { event: index, from_ms, to_ms, fraction, share: 0.0 });
        }
    }
    (pieces, outside)
}

/// The meters finer than a coarse series, in the order they are tried: a weekly series' five-hour
/// companion; a monthly series' five-hour, else weekly. A model-scope suffix is kept.
fn finer_labels(label: &str) -> Vec<String> {
    let (head, suffix) = label.split_once(' ').map_or((label, String::new()), |(head, rest)| (head, format!(" {rest}")));
    match head {
        "7D" => vec![format!("5H{suffix}")],
        "M" => vec![format!("5H{suffix}"), format!("7D{suffix}")],
        _ => Vec::new(),
    }
}

/// The windows of the finer meter of a coarse series that were open in (from_ms, to_ms].
fn finer_windows(
    conn: &Connection,
    selection: &Selection,
    others: &[(&Selection, Vec<String>)],
    (from_ms, to_ms): (f64, f64),
    now: f64,
) -> Result<Vec<Instance>> {
    for label in finer_labels(&selection.label) {
        let rows = read_shared_rows(conn, selection, others, &label)?;
        let Some(last) = rows.last() else {
            continue;
        };
        let reported = !read_on_without(&last_readings(conn, &selection.provider, &selection.account, &selection.label)?, &label, last.until as i64);
        return Ok(quota_instances(&rows, &label, reported.then_some(now))
            .into_iter()
            .filter(|i| !i.idle && i.end_ms > from_ms && i.start_ms < to_ms)
            .collect());
    }
    Ok(Vec::new())
}

/// The records of the series' windows in (from_ms, to_ms], and the rises of its finer meter there, each with the
/// records behind it; a finer rise no record covers is use that did not come through Mixdog. The records are read over
/// the finer windows whole, so a finer rise that began before the range or ended after it is judged by every record
/// that ran in it. The records are those of the series' account at its providers, and of the `others` it is signed in as, without
/// those the limits do not count.
fn read_records_and_finer_rises(
    conn: &Connection,
    (selection, providers): (&Selection, &[String]),
    others: &[(&Selection, Vec<String>)],
    series_windows: &[&Instance],
    (from_ms, to_ms): (f64, f64),
    now: f64,
    counts: impl Fn(&Event) -> bool,
) -> Result<(Vec<Event>, Vec<Interval>)> {
    let windows = finer_windows(conn, selection, others, (from_ms, to_ms), now)?;
    let from = windows.iter().fold(from_ms, |m, w| min(m, w.start_ms));
    let to = windows.iter().fold(to_ms, |m, w| max(m, w.end_ms));
    let all_windows: Vec<&Instance> = series_windows.iter().copied().chain(windows.iter()).collect();
    let mut argon_excluded = argon_excluded_windows(conn, selection, &all_windows)?;
    for (other, _) in others {
        argon_excluded.extend(argon_excluded_windows(conn, other, &all_windows)?);
    }
    let mut events = read_quota_events(conn, selection, providers, argon_excluded.clone(), from, to)?;
    for (other, providers) in others {
        events.extend(read_quota_events(conn, other, providers, argon_excluded.clone(), from, to)?);
    }
    if !others.is_empty() {
        events.sort_by(|a, b| a.ts.total_cmp(&b.ts));
    }
    events.retain(counts);
    let finer = windows.iter().flat_map(|w| window_intervals(w, &events, &[])).collect();
    Ok((events, finer))
}

fn interval_share(interval: &Interval, from_ms: f64, to_ms: f64) -> f64 {
    if interval.to_ms <= interval.from_ms {
        return if interval.to_ms >= from_ms && interval.to_ms <= to_ms { 1.0 } else { 0.0 };
    }
    max(0.0, min(interval.to_ms, to_ms) - max(interval.from_ms, from_ms)) / (interval.to_ms - interval.from_ms)
}

/// A period spanning different capacities averages by observed quota, not dollars. A missing
/// calibration must not silently stand in as zero.
fn period_quota_rate(instances: &[&Instance], from_ms: f64, to_ms: f64) -> Option<f64> {
    let (mut value, mut points) = (0.0, 0.0);
    for instance in instances {
        for interval in &instance.intervals {
            let part = interval.points * interval_share(interval, from_ms, to_ms);
            if !(part > 0.0) {
                continue;
            }
            let Some(v) = &instance.value else {
                return None;
            };
            value += part * v.cost_per_percent;
            points += part;
        }
    }
    (points > 0.0).then(|| round_to(value / points, 6))
}

fn rounded_cost(value: f64) -> Value {
    js_number(round_to(value, 6))
}

fn put_cost_fields(out: &mut Map<String, Value>, cost_usd: f64, outside_cost_usd: Option<f64>, unpriced: bool) {
    let extra = outside_cost_usd.map(|c| round_to(c, 6));
    let recorded = round_to(cost_usd, 6);
    out.insert("costUsd".into(), js_number(recorded));
    out.insert("outsideCostUsd".into(), extra.map_or(Value::Null, js_number));
    out.insert(
        "estimatedTotalCostUsd".into(),
        match extra {
            Some(e) if !unpriced => js_number(round_to(recorded + e, 6)),
            _ => Value::Null,
        },
    );
}

#[derive(Clone, Default)]
struct Usage {
    consumed: f64,
    turns: f64,
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    cost_usd: f64,
    cost_known_turns: f64,
    unmeasured_turns: f64,
    speed_output: f64,
    speed_ms: f64,
}

impl Usage {
    /// part of the record's usage and share points of the meter.
    fn add(&mut self, event: &Event, share: f64, part: f64) {
        self.consumed += share;
        self.turns += event.turns * part;
        self.input += event.input * part;
        self.output += event.output * part;
        self.cache_read += event.cache_read * part;
        self.cache_write += event.cache_write * part;
        self.cost_usd += event.cost_usd * part;
        self.cost_known_turns += event.cost_known_turns * part;
        self.unmeasured_turns += event.unmeasured_turns * part;
        self.speed_output += event.speed_output * part;
        self.speed_ms += event.speed_ms * part;
    }

    fn tokens(&self) -> f64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
}

/// Route-shaped totals, so the token table's cells render them unchanged.
fn export_usage(usage: &Usage) -> Map<String, Value> {
    let prompt = usage.input + usage.cache_read + usage.cache_write;
    let unknown = usage.unmeasured_turns > 0.0 && usage.unmeasured_turns == usage.turns;
    let nullable = |v: f64| if unknown { Value::Null } else { js_number(v) };
    let mut out = Map::new();
    out.insert("consumed".into(), js_number(round_to(usage.consumed, 2)));
    out.insert("turns".into(), js_number(usage.turns));
    out.insert("input".into(), nullable(usage.input));
    out.insert("output".into(), js_number(usage.output));
    out.insert("cacheRead".into(), nullable(usage.cache_read));
    out.insert("cacheWrite".into(), nullable(usage.cache_write));
    out.insert("tokens".into(), js_number(usage.tokens()));
    out.insert("unmeasuredTurns".into(), js_number(usage.unmeasured_turns));
    out.insert("costUsd".into(), rounded_cost(usage.cost_usd));
    out.insert("costUnpricedTurns".into(), js_number(max(0.0, usage.turns - usage.cost_known_turns)));
    out.insert("cacheHitRate".into(), if unknown || prompt <= 0.0 { Value::Null } else { js_number(crate::stats::hit_share(usage.cache_read, prompt)) });
    out.insert(
        "outputTokensPerSecond".into(),
        if usage.speed_ms > 0.0 { js_number(round_to((usage.speed_output * 1000.0) / usage.speed_ms, 1)) } else { Value::Null },
    );
    out
}

/// `modelId` is the model itself when the grouping key includes a tier suffix.
fn put_identity(out: &mut Map<String, Value>, key: &str) {
    let (model, tier) = SpeedTier::split_key(key);
    tier.put_fields(out);
    if tier != SpeedTier::Standard {
        out.insert("modelId".into(), model.to_string().into());
    }
}

fn model_of_row(row: &Value) -> String {
    row.get("modelId").or_else(|| row.get("model")).and_then(Value::as_str).unwrap_or("").to_string()
}

fn export_model(key: &str, usage: &Usage) -> Value {
    let mut out = Map::new();
    out.insert("model".into(), key.to_string().into());
    put_identity(&mut out, key);
    out.extend(export_usage(usage));
    Value::Object(out)
}

fn window_period(all: &[Instance], listed: &[usize], anchor: Option<&str>) -> Option<Value> {
    if listed.is_empty() {
        return None;
    }
    let index = anchor.and_then(|a| listed.iter().position(|&i| all[i].key == a)).unwrap_or(listed.len() - 1);
    let instance = &all[listed[index]];
    let mut out = Map::new();
    out.insert("view".into(), "window".into());
    out.insert("anchor".into(), instance.key.clone().into());
    out.insert("fromMs".into(), js_number(instance.start_ms));
    out.insert("toMs".into(), js_number(instance.end_ms));
    out.insert("startDay".into(), day_key(instance.start_ms as i64).into());
    out.insert("endDay".into(), day_key(instance.end_ms as i64).into());
    out.insert("previousAnchor".into(), index.checked_sub(1).map_or(Value::Null, |p| all[listed[p]].key.clone().into()));
    out.insert("nextAnchor".into(), listed.get(index + 1).map_or(Value::Null, |&n| all[n].key.clone().into()));
    out.insert("isCurrent".into(), instance.current.into());
    Some(Value::Object(out))
}

/// How fast the open window is being used, and where that pace ends it. The pace is read over
/// the last fifth of the window (half an hour to a day).
fn forecast_for(instance: Option<&Instance>, points: &[Point]) -> Value {
    let Some(instance) = instance else {
        return Value::Null;
    };
    let Some(reset_at) = instance.reset_at else {
        return Value::Null;
    };
    if !instance.current || instance.last_pct >= 100.0 {
        return Value::Null;
    }
    let span = if instance.paced { Some(reset_at - instance.start_ms) } else { None };
    let lookback = min(
        24.0 * HOUR,
        max(
            30.0 * MINUTE,
            match span {
                Some(s) if s != 0.0 => s / 5.0,
                _ => HOUR,
            },
        ),
    );
    let from = max(instance.start_ms, instance.last_at - lookback);
    let hours = (instance.last_at - from) / HOUR;
    if hours < 5.0 / 60.0 {
        return Value::Null;
    }
    let rate = max(0.0, (instance.last_pct - value_at(points, from)) / hours);
    let runs_out = if rate > 0.0 { instance.last_at + ((100.0 - instance.last_pct) / rate) * HOUR } else { f64::INFINITY };
    let before_reset = runs_out < reset_at;
    let mut out = Map::new();
    out.insert("ratePerHour".into(), js_number(round_to(rate, 2)));
    out.insert("fromMs".into(), js_number(instance.last_at));
    out.insert("fromPct".into(), js_number(instance.last_pct));
    out.insert("exhaustAt".into(), if before_reset { js_number(round(runs_out)) } else { Value::Null });
    out.insert(
        "atResetPct".into(),
        if before_reset { Value::Null } else { js_number(round_to(instance.last_pct + (rate * (reset_at - instance.last_at)) / HOUR, 1)) },
    );
    Value::Object(out)
}

struct Slot {
    from_ms: f64,
    to_ms: f64,
    future: bool,
    usage: Usage,
    models: Ordered<Usage>,
    outside: f64,
    outside_cost_usd: f64,
    outside_unpriced: f64,
    unattributed: f64,
}

/// A layer of the by-model chart: a model's share, outside use, or the points the readings cannot assign.
enum Layer {
    Model(String),
    Outside,
    Unattributed,
}

impl Layer {
    fn part(&self, slot: &Slot) -> f64 {
        match self {
            Layer::Model(key) => slot.models.get(key).map_or(0.0, |u| u.consumed),
            Layer::Outside => slot.outside,
            Layer::Unattributed => slot.unattributed,
        }
    }
}

/// Each layer's running share of its window, sampled at slot ends; the slot running now is
/// sampled at now, as far as it has run. A layer that is not a model has an empty key and names its `part`.
fn model_series(slots: &[Slot], instances: &[&Instance], layers: &[Layer], now: f64) -> Vec<Value> {
    let mut series: Vec<Vec<Value>> = vec![Vec::new(); layers.len()];
    let mut running = vec![0.0; layers.len()];
    let mut owner: Option<Option<usize>> = None;
    for slot in slots {
        if slot.future {
            break;
        }
        let instance = instances.iter().position(|entry| slot.from_ms >= entry.start_ms && slot.from_ms < entry.end_ms);
        if owner != Some(instance) {
            owner = Some(instance);
            for (points, total) in series.iter_mut().zip(&mut running) {
                *total = 0.0;
                points.push(Value::Array(vec![js_number(slot.from_ms), 0.into()]));
            }
        }
        for ((layer, points), total) in layers.iter().zip(&mut series).zip(&mut running) {
            *total += layer.part(slot);
            points.push(Value::Array(vec![js_number(min(slot.to_ms, now)), js_number(round_to(*total, 2))]));
        }
    }
    layers
        .iter()
        .zip(series)
        .map(|(layer, points)| {
            let mut out = Map::new();
            match layer {
                Layer::Model(key) => {
                    out.insert("key".into(), key.clone().into());
                    put_identity(&mut out, key);
                }
                Layer::Outside => {
                    out.insert("key".into(), "".into());
                    out.insert("part".into(), "outside".into());
                }
                Layer::Unattributed => {
                    out.insert("key".into(), "".into());
                    out.insert("part".into(), "unattributed".into());
                }
            }
            out.insert("points".into(), Value::Array(points));
            Value::Object(out)
        })
        .collect()
}

/// Outside and unattributed usage is spread over the time its interval covers; returns their totals within the domain.
fn spread_outside_usage(outside: &[Outside], slots: &mut [Slot], domain_from: f64, domain_to: f64, slot_ms: f64) -> (f64, f64) {
    let slot_at = |time: f64, len: usize| min((len - 1) as f64, max(0.0, ((time - domain_from) / slot_ms).floor())) as usize;
    let mut total = (0.0, 0.0);
    let add = |slot: &mut Slot, interval: &Outside, share: f64, total: &mut (f64, f64)| {
        let part = interval.points * share;
        slot.outside += part;
        slot.unattributed += interval.unattributed * share;
        match interval.cost_usd {
            None => slot.outside_unpriced += part,
            Some(c) => slot.outside_cost_usd += c * share,
        }
        total.0 += part;
        total.1 += interval.unattributed * share;
    };
    let len = slots.len();
    for interval in outside {
        let from = max(interval.from_ms, domain_from);
        let to = min(interval.to_ms, domain_to);
        if interval.to_ms <= interval.from_ms {
            if interval.to_ms < domain_from || interval.to_ms > domain_to {
                continue;
            }
            add(&mut slots[slot_at(interval.to_ms, len)], interval, 1.0, &mut total);
            continue;
        }
        let mut index = slot_at(from, len);
        while index < len && slots[index].from_ms < to {
            let overlap = min(to, slots[index].to_ms) - max(from, slots[index].from_ms);
            if overlap > 0.0 {
                add(&mut slots[index], interval, overlap / (interval.to_ms - interval.from_ms), &mut total);
            }
            index += 1;
        }
    }
    total
}

fn history_row(instance: &Instance, events: &[Event]) -> Value {
    let longest_run = events.iter().fold(0.0, |m, e| max(m, e.span_ms));
    let start = first_after(events, instance.start_ms);
    let end = first_after(events, instance.end_ms + longest_run);
    let (mut tokens, mut turns, mut cost_usd, mut unpriced) = (0.0, 0.0, 0.0, 0.0);
    for event in &events[start..end] {
        let part = event.fraction_in(instance.start_ms, instance.end_ms);
        tokens += part * event.tokens;
        turns += part * event.turns;
        cost_usd += part * event.cost_usd;
        unpriced += part * (event.turns - event.cost_known_turns);
    }
    let mut out = Map::new();
    out.insert("key".into(), instance.key.clone().into());
    out.insert("startMs".into(), js_number(instance.start_ms));
    out.insert("endMs".into(), js_number(instance.end_ms));
    out.insert("resetAt".into(), instance.reset_at.map_or(Value::Null, js_number));
    out.insert("peak".into(), js_number(instance.peak));
    out.insert("peakAt".into(), js_number(instance.peak_at));
    out.insert("exhaustedAt".into(), instance.exhausted_at.map_or(Value::Null, js_number));
    out.insert("current".into(), instance.current.into());
    out.insert("tokens".into(), js_number(tokens));
    out.insert("turns".into(), js_number(turns));
    put_cost_fields(&mut out, cost_usd, (instance.value.is_some() && instance.outside_unpriced == 0.0).then_some(instance.outside_cost_usd), unpriced > 0.0);
    out.insert("costPerPercent".into(), instance.value.as_ref().map_or(Value::Null, |v| js_number(round_to(v.cost_per_percent, 6))));
    out.insert("estimateSamples".into(), instance.estimate.as_ref().map_or(0, |e| e.samples).into());
    out.insert("outside".into(), js_number(round_to(instance.outside, 2)));
    out.insert("unattributed".into(), js_number(round_to(instance.unattributed, 2)));
    Value::Object(out)
}

/// What a quota history question names.
#[derive(Clone, Debug, Default)]
pub struct QuotaHistoryQuery {
    pub provider: String,
    pub account: String,
    pub label: String,
    /// provider -> the account its pool has in use.
    pub in_use: BTreeMap<String, String>,
    /// meter provider -> every provider whose turns count against that meter.
    pub meter_providers: BTreeMap<String, Vec<String>>,
    /// `window` (the default) or a statistics view.
    pub view: String,
    pub anchor: Option<String>,
    pub from_ms: Option<f64>,
    pub to_ms: Option<f64>,
}

fn series_value(series: &[Series]) -> Value {
    Value::Array(
        series
            .iter()
            .map(|s| {
                let mut out = Map::new();
                out.insert("provider".into(), s.provider.clone().into());
                out.insert("account".into(), s.account.clone().into());
                out.insert("windows".into(), Value::Array(s.windows.iter().cloned().map(Value::from).collect()));
                Value::Object(out)
            })
            .collect(),
    )
}

fn focus_value(f: &Instance) -> Value {
    let mut o = Map::new();
    o.insert("startMs".into(), js_number(f.start_ms));
    o.insert("endMs".into(), js_number(f.end_ms));
    o.insert("resetAt".into(), f.reset_at.map_or(Value::Null, js_number));
    o.insert("usedPct".into(), js_number(f.last_pct));
    o.insert("readAt".into(), js_number(f.last_at));
    o.insert("peak".into(), js_number(f.peak));
    o.insert("exhaustedAt".into(), f.exhausted_at.map_or(Value::Null, js_number));
    o.insert("current".into(), f.current.into());
    // Whether the window's opening is known, so an even pace can be drawn.
    o.insert("paced".into(), f.paced.into());
    Value::Object(o)
}

fn slot_value(slot: &Slot, points: &[Point], last_point: f64, shown: &[&Instance]) -> Value {
    let mut o = Map::new();
    o.insert("fromMs".into(), js_number(slot.from_ms));
    o.insert("toMs".into(), js_number(slot.to_ms));
    o.insert("future".into(), slot.future.into());
    o.insert("startPct".into(), js_number(value_at(points, slot.from_ms)));
    o.insert("endPct".into(), js_number(value_at(points, min(slot.to_ms, last_point))));
    o.insert("consumed".into(), js_number(round_to(slot.usage.consumed + slot.outside + slot.unattributed, 2)));
    o.insert("outside".into(), js_number(round_to(slot.outside, 2)));
    o.insert("unattributed".into(), js_number(round_to(slot.unattributed, 2)));
    o.insert("tokens".into(), js_number(slot.usage.tokens()));
    o.insert("turns".into(), js_number(slot.usage.turns));
    let slot_rate = period_quota_rate(shown, slot.from_ms, slot.to_ms);
    put_cost_fields(
        &mut o,
        slot.usage.cost_usd,
        if slot_rate.is_none() || slot.outside_unpriced > 0.0 { None } else { Some(slot.outside_cost_usd) },
        slot.usage.cost_known_turns < slot.usage.turns,
    );
    let mut slot_models: Vec<Value> = slot
        .models
        .iter()
        .map(|(model, usage)| {
            let mut m = Map::new();
            m.insert("model".into(), model.clone().into());
            put_identity(&mut m, model);
            m.insert("consumed".into(), js_number(round_to(usage.consumed, 2)));
            m.insert("tokens".into(), js_number(usage.tokens()));
            m.insert("costUsd".into(), rounded_cost(usage.cost_usd));
            Value::Object(m)
        })
        .collect();
    sort_model_tiers(&mut slot_models, model_of_row, &["consumed", "tokens"]);
    o.insert("models".into(), Value::Array(slot_models));
    Value::Object(o)
}

/// The history of one limit window over a period: the meter's path, who moved it (per model and
/// hover slot), where each window in it peaked and, for the open window, where the current pace
/// ends it. `view: window` selects one window (the latest, or `anchor`); any other view reads
/// [from_ms, to_ms]. The list of every window is read a page at a time ([`read_quota_windows`]).
pub(crate) fn read_quota_history(conn: &Connection, query: &QuotaHistoryQuery, now: i64) -> Result<Value> {
    let now = now as f64;
    let view = if query.view.is_empty() { "window" } else { query.view.as_str() };
    let subscriptions = list_quota_series(conn)?;
    let selection = pick_selection(&subscriptions, &query.provider, &query.account, &query.label, &query.in_use);
    let mut base = Map::new();
    base.insert("generatedAt".into(), js_number(now));
    base.insert("view".into(), view.to_string().into());
    base.insert("subscriptions".into(), series_value(&subscriptions));
    base.insert("selection".into(), selection.as_ref().map_or(Value::Null, Selection::to_value));
    let Some(selection) = selection else {
        base.insert("period".into(), Value::Null);
        return Ok(Value::Object(base));
    };
    let rows = read_quota_rows(conn, &selection, &selection.label)?;
    let first_ts = rows[0].ts;
    let mut instances = quota_instances(&rows, &selection.label, Some(now));
    drop(rows);
    let listed: Vec<usize> = (0..instances.len()).filter(|&i| !instances[i].idle).collect();
    let mut range = Map::new();
    range.insert("firstDay".into(), day_key(first_ts as i64).into());
    let Some((period, period_from, period_to)) = history_period(query, view, &instances, &listed, now) else {
        base.insert("range".into(), Value::Object(range));
        base.insert("period".into(), Value::Null);
        return Ok(Value::Object(base));
    };

    let domain_from = if period_from > 0.0 { period_from } else { first_ts };
    let domain_to = max(period_to, domain_from + MINUTE);
    let overlapping = |i: &Instance| i.end_ms > domain_from && i.start_ms < domain_to;
    let shown: Vec<usize> = (0..instances.len()).filter(|&i| overlapping(&instances[i])).collect();
    let calibrated = calibrated_windows(&instances, &listed, &shown);
    let from = calibrated.iter().fold(domain_from, |m, &i| min(m, instances[i].start_ms));
    let to = shown.iter().fold(domain_to, |m, &i| max(m, instances[i].end_ms));
    let providers = providers_for_meter(&selection, &query.meter_providers);
    let calibrated_refs: Vec<&Instance> = calibrated.iter().map(|&i| &instances[i]).collect();
    let (events, finer) = read_records_and_finer_rises(conn, (&selection, &providers), &[], &calibrated_refs, (from, to), now, |_| true)?;
    let (pieces, outside) = allocate_quota(&mut instances, &shown, &events, &finer, &listed);
    let shown_refs: Vec<&Instance> = shown.iter().map(|&i| &instances[i]).collect();
    let points = quota_points(&shown_refs);

    let (mut slots, slot_ms) = quota_slots(domain_from, domain_to, now);
    let (totals, models) = fold_events_into_slots(&events, &pieces, &mut slots, domain_from, domain_to, slot_ms);
    let (outside_total, unattributed_total) = spread_outside_usage(&outside, &mut slots, domain_from, domain_to, slot_ms);
    let focus = if view == "window" {
        let anchor = period.get("anchor").and_then(Value::as_str).unwrap_or("");
        listed.iter().map(|&i| &instances[i]).find(|i| i.key == anchor)
    } else {
        None
    };
    // A window that has not moved, as right after a reset, has no points to weigh but has the value its history row shows.
    let focus_rate = || focus.and_then(|f| f.value.as_ref()).map(|v| round_to(v.cost_per_percent, 6));
    let cost_per_percent = period_quota_rate(&shown_refs, domain_from, domain_to).or_else(focus_rate);
    let outside_cost_usd = if cost_per_percent.is_none() || slots.iter().any(|s| s.outside_unpriced > 0.0) {
        None
    } else {
        Some(slots.iter().fold(0.0, |sum, s| sum + s.outside_cost_usd))
    };

    let mut exported_models: Vec<Value> = models.iter().map(|(key, usage)| export_model(key, usage)).collect();
    sort_model_tiers(&mut exported_models, model_of_row, &["consumed", "tokens"]);
    let mut layers: Vec<Layer> = exported_models
        .iter()
        .filter(|m| m["consumed"].as_f64().unwrap_or(0.0) > 0.0)
        .take(SERIES_LIMIT)
        .map(|m| Layer::Model(m["model"].as_str().unwrap_or("").to_string()))
        .collect();
    if outside_total > 0.0 {
        layers.push(Layer::Outside);
    }
    if unattributed_total > 0.0 {
        layers.push(Layer::Unattributed);
    }
    let last_point = points.last().map_or(domain_from, |p| p.at);
    let peaks: Vec<&Instance> = listed.iter().map(|&i| &instances[i]).filter(|i| overlapping(i)).collect();

    let mut out = base;
    out.insert("range".into(), Value::Object(range));
    out.insert("period".into(), period);
    let mut domain = Map::new();
    domain.insert("fromMs".into(), js_number(domain_from));
    domain.insert("toMs".into(), js_number(domain_to));
    out.insert("domain".into(), Value::Object(domain));
    let forecast = forecast_for(focus, &points);
    out.insert(
        "points".into(),
        Value::Array(
            decimate(clip_points(&points, domain_from, domain_to), domain_from, domain_to)
                .iter()
                .map(|p| Value::Array(vec![js_number(p.at), js_number(p.percent), p.kind.into()]))
                .collect(),
        ),
    );
    out.insert("focus".into(), focus.map_or(Value::Null, focus_value));
    out.insert("forecast".into(), forecast);
    let mut summary = Map::new();
    summary.insert("consumed".into(), js_number(round_to(totals.consumed + outside_total + unattributed_total, 2)));
    summary.insert("outside".into(), js_number(round_to(outside_total, 2)));
    summary.insert("unattributed".into(), js_number(round_to(unattributed_total, 2)));
    put_cost_fields(&mut summary, totals.cost_usd, outside_cost_usd, totals.cost_known_turns < totals.turns);
    summary.insert("costPerPercent".into(), cost_per_percent.map_or(Value::Null, js_number));
    let standard = focus.and_then(|f| f.standard.as_ref()).map(|e| js_number(round_to(e.cost_per_percent, 6)));
    summary.insert("standardCostPerPercent".into(), standard.unwrap_or(Value::Null));
    summary.insert("estimateSamples".into(), shown_refs.iter().fold(0usize, |sum, i| sum + i.estimate.as_ref().map_or(0, |e| e.samples)).into());
    summary.insert("maxedOut".into(), peaks.iter().filter(|i| i.exhausted_at.is_some_and(|e| e >= domain_from && e <= domain_to)).count().into());
    out.insert("summary".into(), Value::Object(summary));
    out.insert("totals".into(), Value::Object(export_usage(&totals)));
    out.insert("outside".into(), js_number(round_to(outside_total, 2)));
    out.insert("unattributed".into(), js_number(round_to(unattributed_total, 2)));
    out.insert("models".into(), Value::Array(exported_models));
    out.insert("slotMs".into(), js_number(slot_ms));
    let slot_values: Vec<Value> = slots.iter().map(|slot| slot_value(slot, &points, last_point, &shown_refs)).collect();
    out.insert("slots".into(), Value::Array(slot_values));
    out.insert("modelSeries".into(), Value::Array(model_series(&slots, &shown_refs, &layers, now)));
    out.insert("peaks".into(), Value::Array(if view == "window" { Vec::new() } else { peak_values(&peaks) }));
    Ok(Value::Object(out))
}

/// The period a history question covers and its bounds (from, to]: the window `view: window` selects, or the
/// statistics period [from_ms, to_ms].
fn history_period(query: &QuotaHistoryQuery, view: &str, instances: &[Instance], listed: &[usize], now: f64) -> Option<(Value, f64, f64)> {
    if view == "window" {
        window_period(instances, listed, query.anchor.as_deref()).map(|p| {
            let from = p["fromMs"].as_f64().unwrap_or(0.0);
            let to = p["toMs"].as_f64().unwrap_or(0.0);
            (p, from, to)
        })
    } else {
        let mut p = Map::new();
        p.insert("view".into(), view.to_string().into());
        p.insert("fromMs".into(), query.from_ms.map_or(Value::Null, js_number));
        p.insert("toMs".into(), query.to_ms.map_or(Value::Null, js_number));
        // A statistics period never reaches past now: its `toMs` is now, or the last millisecond of a range that ended
        // earlier, which as a range (from, to] ends one past it.
        Some((Value::Object(p), query.from_ms.unwrap_or(0.0), query.to_ms.map_or(0.0, |to| min(to + 1.0, now))))
    }
}

/// Equal slots over the domain, and their width.
fn quota_slots(domain_from: f64, domain_to: f64, now: f64) -> (Vec<Slot>, f64) {
    let span = domain_to - domain_from;
    let slot_ms = SLOT_MINUTES.iter().map(|m| m * MINUTE).find(|size| span / size <= MAX_SLOTS).unwrap_or_else(|| (span / MAX_SLOTS).ceil());
    let mut slots: Vec<Slot> = Vec::new();
    let mut start = domain_from;
    while start < domain_to {
        slots.push(Slot {
            from_ms: start,
            to_ms: min(start + slot_ms, domain_to),
            future: start >= now,
            usage: Usage::default(),
            models: Ordered::default(),
            outside: 0.0,
            outside_cost_usd: 0.0,
            outside_unpriced: 0.0,
            unattributed: 0.0,
        });
        start += slot_ms;
    }
    (slots, slot_ms)
}

/// Each piece of a record, added to the slots its run covers and to the totals of the domain and of
/// its model: a record spanning several rises or slots gives each the part that ran there.
fn fold_events_into_slots(events: &[Event], pieces: &[Piece], slots: &mut [Slot], domain_from: f64, domain_to: f64, slot_ms: f64) -> (Usage, Ordered<Usage>) {
    let last_slot = (slots.len() - 1) as f64;
    let slot_at = |time: f64| min(last_slot, max(0.0, ((time - domain_from) / slot_ms).floor())) as usize;
    // A record that ran no time belongs to the range (from, to] its end falls in, as every run does.
    let slot_ending = |time: f64| min(last_slot, max(0.0, ((time - domain_from) / slot_ms).ceil() - 1.0)) as usize;
    let mut totals = Usage::default();
    let mut models: Ordered<Usage> = Ordered::default();
    let mut deposit = |slot: &mut Slot, event: &Event, share: f64, part: f64| {
        totals.add(event, share, part);
        models.entry(&event.model, Usage::default).add(event, share, part);
        slot.usage.add(event, share, part);
        slot.models.entry(&event.model, Usage::default).add(event, share, part);
    };
    for piece in pieces {
        let event = &events[piece.event];
        if piece.to_ms <= piece.from_ms {
            if piece.to_ms > domain_from && piece.to_ms <= domain_to {
                deposit(&mut slots[slot_ending(piece.to_ms)], event, piece.share, piece.fraction);
            }
            continue;
        }
        let (from, to) = (max(piece.from_ms, domain_from), min(piece.to_ms, domain_to));
        let mut index = slot_at(from);
        while index < slots.len() && slots[index].from_ms < to {
            let overlap = min(to, slots[index].to_ms) - max(from, slots[index].from_ms);
            if overlap > 0.0 {
                let part = overlap / (piece.to_ms - piece.from_ms);
                deposit(&mut slots[index], event, piece.share * part, piece.fraction * part);
            }
            index += 1;
        }
    }
    (totals, models)
}

/// A period over several windows marks where each of them peaked.
fn peak_values(peaks: &[&Instance]) -> Vec<Value> {
    peaks
        .iter()
        .map(|i| {
            let mut o = Map::new();
            o.insert("key".into(), i.key.clone().into());
            o.insert("peak".into(), js_number(i.peak));
            o.insert("peakAt".into(), js_number(i.peak_at));
            Value::Object(o)
        })
        .collect()
}

/// What a window-list question names.
#[derive(Clone, Debug, Default)]
pub struct QuotaWindowsQuery {
    pub provider: String,
    pub account: String,
    pub label: String,
    pub in_use: BTreeMap<String, String>,
    pub meter_providers: BTreeMap<String, Vec<String>>,
    pub page: f64,
}

/// One page of a limit window's history, newest first: every window that opened, with its peak,
/// the shape it rose in and what the requests behind it cost. `page` is clamped to the pages
/// there are.
pub(crate) fn read_quota_windows(conn: &Connection, query: &QuotaWindowsQuery, now: i64) -> Result<Value> {
    let now = now as f64;
    let selection = pick_selection(&list_quota_series(conn)?, &query.provider, &query.account, &query.label, &query.in_use);
    let mut base = Map::new();
    base.insert("generatedAt".into(), js_number(now));
    base.insert("selection".into(), selection.as_ref().map_or(Value::Null, Selection::to_value));
    base.insert("page".into(), 0.into());
    base.insert("pageCount".into(), 0.into());
    base.insert("total".into(), 0.into());
    base.insert("windows".into(), Value::Array(Vec::new()));
    let Some(selection) = selection else {
        return Ok(Value::Object(base));
    };
    let mut instances = quota_instances(&read_quota_rows(conn, &selection, &selection.label)?, &selection.label, Some(now));
    let chronological: Vec<usize> = (0..instances.len()).filter(|&i| !instances[i].idle).collect();
    let listed: Vec<usize> = chronological.iter().rev().copied().collect();
    let page_count = listed.len().div_ceil(HISTORY_PAGE_SIZE);
    if page_count == 0 {
        return Ok(Value::Object(base));
    }
    // `Math.floor(page) || 0`, clamped.
    let requested = if query.page.is_finite() { query.page.floor() } else { 0.0 };
    let index = min(max(0.0, requested), (page_count - 1) as f64) as usize;
    let shown: Vec<usize> = listed.iter().skip(index * HISTORY_PAGE_SIZE).take(HISTORY_PAGE_SIZE).copied().collect();
    let calibrated = calibrated_windows(&instances, &chronological, &shown);
    let from = calibrated.iter().fold(f64::INFINITY, |m, &i| min(m, instances[i].start_ms));
    let to = shown.iter().fold(f64::NEG_INFINITY, |m, &i| max(m, instances[i].end_ms));
    let providers = providers_for_meter(&selection, &query.meter_providers);
    let calibrated_refs: Vec<&Instance> = calibrated.iter().map(|&i| &instances[i]).collect();
    let (events, finer) = read_records_and_finer_rises(conn, (&selection, &providers), &[], &calibrated_refs, (from, to), now, |_| true)?;
    allocate_quota(&mut instances, &shown, &events, &finer, &chronological);
    base.insert("page".into(), index.into());
    base.insert("pageCount".into(), page_count.into());
    base.insert("total".into(), listed.len().into());
    base.insert("windows".into(), Value::Array(shown.iter().map(|&i| history_row(&instances[i], &events)).collect()));
    Ok(Value::Object(base))
}

/// Options of the service-level quota history call (`getQuotaHistory`), as the client sends
/// them.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaHistoryOptions {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
    /// The limit window's label.
    #[serde(default)]
    pub window: Option<String>,
    #[serde(default)]
    pub page: Option<f64>,
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub anchor: Option<String>,
    #[serde(default)]
    pub start_day: Option<String>,
    #[serde(default)]
    pub end_day: Option<String>,
    #[serde(default)]
    pub start_time: Option<String>,
    #[serde(default)]
    pub end_time: Option<String>,
    /// Meter provider -> every provider whose turns count against that meter.
    #[serde(skip)]
    pub meter_providers: BTreeMap<String, Vec<String>>,
}

/// Request text is cut to 200 UTF-16 units, like the service's `quotaText`.
pub fn quota_text(value: Option<&str>) -> String {
    mixdog_js::slice_utf16(value.unwrap_or(""), 200)
}

/// The account and window [`get_quota_history`] answers `options` on, without reading the window; it need not be the one asked for.
pub fn quota_selection(conn: &Connection, options: &QuotaHistoryOptions, in_use: &BTreeMap<String, String>) -> Result<Option<Selection>> {
    let [provider, account, label] = [&options.provider, &options.account, &options.window].map(|text| quota_text(text.as_deref()));
    Ok(pick_selection(&list_quota_series(conn)?, &provider, &account, &label, in_use))
}

/// `getQuotaHistory` over the ledger, before the account service adds its labels: a window
/// list page when `page` is given, else the history of the named window or period.
pub fn get_quota_history(conn: &Connection, options: &QuotaHistoryOptions, in_use: &BTreeMap<String, String>, now: i64) -> Result<Value> {
    let provider = quota_text(options.provider.as_deref());
    let account = quota_text(options.account.as_deref());
    let label = quota_text(options.window.as_deref());
    if let Some(page) = options.page {
        return read_quota_windows(
            conn,
            &QuotaWindowsQuery { provider, account, label, in_use: in_use.clone(), meter_providers: options.meter_providers.clone(), page },
            now,
        );
    }
    let view = options.view.clone().filter(|v| v != "window").unwrap_or_else(|| "window".to_string());
    let period = if view == "window" {
        None
    } else {
        Some(resolve_usage_stats_period(
            &PeriodRequest {
                view: Some(view.clone()),
                anchor: options.anchor.clone(),
                start_day: options.start_day.clone(),
                end_day: options.end_day.clone(),
                start_time: options.start_time.clone(),
                end_time: options.end_time.clone(),
            },
            now,
        )?)
    };
    let anchor = quota_text(options.anchor.as_deref());
    let mut history = read_quota_history(
        conn,
        &QuotaHistoryQuery {
            provider,
            account,
            label,
            in_use: in_use.clone(),
            meter_providers: options.meter_providers.clone(),
            view,
            anchor: (!anchor.is_empty() && period.is_none()).then_some(anchor),
            from_ms: period.as_ref().and_then(|p| p["fromMs"].as_f64()),
            to_ms: period.as_ref().and_then(|p| p["toMs"].as_f64()),
        },
        now,
    )?;
    // The caller's period replaces the thin one the history carries, in the same place.
    if let (Some(period), Some(slot)) = (period, history.get_mut("period")) {
        *slot = period;
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod by_day;
    mod recorded;

    const MIN_MS: f64 = 60_000.0;
    const HOUR_MS: f64 = 60.0 * MIN_MS;
    const START: f64 = 1_000.0 * MIN_MS;

    /// A ledger holding a record per (end, duration) on `prov`'s account `acc`, with each record's day ranked.
    fn ledger(records: &[(f64, f64)]) -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        conn.execute("INSERT INTO usage_routes(id,signature) VALUES (1,'[\"prov\",\"m\",\"oauth\",\"cli\",\"subscription\",null,\"live\",0,\"acc\"]')", [])
            .unwrap();
        conn.execute("INSERT INTO usage_sessions(id,value) VALUES (1,'s')", []).unwrap();
        for (index, &(ts, duration)) in records.iter().enumerate() {
            let day = day_key(ts as i64);
            conn.execute("INSERT OR IGNORE INTO daily VALUES (?1,0,'prov','m','live','subscription',0,2,2,2,2,2,2,0,0)", [&day]).unwrap();
            conn.execute(
                "INSERT INTO usage_events VALUES (?1,?2,?3,1,1,1,1,1,0,0.5,?4)",
                rusqlite::params![vec![1u8, index as u8], ts as i64, day.replace('-', "").parse::<i64>().unwrap(), duration],
            )
            .unwrap();
        }
        conn
    }

    fn selection(label: &str) -> Selection {
        Selection { provider: "prov".into(), account: "acc".into(), label: label.into() }
    }

    fn reading(label: &str, rolling: bool, ts: f64, used_pct: f64, reset_at: f64) -> QuotaReading {
        QuotaReading {
            provider: "prov".into(),
            account: "acc".into(),
            label: label.into(),
            rolling,
            sample: QuotaSample { ts: ts as i64, used_pct, reset_at: Some(reset_at as i64) },
        }
    }

    /// What a window's own view folds into its domain: (pieces' totals, the slots).
    fn view(all: &mut [Instance], index: usize, events: &[Event], listed: &[usize]) -> (Usage, Vec<Slot>) {
        let (pieces, _) = allocate_quota(all, &[index], events, &[], listed);
        let (from, to) = (all[index].start_ms, all[index].end_ms);
        let (mut slots, slot_ms) = quota_slots(from, to, START + 120.0 * MIN_MS);
        let (totals, _) = fold_events_into_slots(events, &pieces, &mut slots, from, to, slot_ms);
        (totals, slots)
    }

    fn record(ts: f64, span_ms: f64, cost_usd: f64) -> Event {
        Event {
            ts,
            model: "m".into(),
            turns: 1.0,
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
            cost_usd,
            cost_known_turns: 1.0,
            unmeasured_turns: 0.0,
            speed_output: 0.0,
            speed_ms: 0.0,
            tokens: 0.0,
            span_ms,
        }
    }

    fn row(minutes: f64, used_pct: f64) -> Row {
        Row { ts: START + minutes * MIN_MS, until: START + minutes * MIN_MS, used_pct, reset_at: None, rolling: false }
    }

    fn window(rows: Vec<Row>) -> Instance {
        Instance { start_ms: START, end_ms: START + 60.0 * MIN_MS, rows, ..Default::default() }
    }

    #[test]
    fn a_meter_that_dips_and_returns_rises_only_above_its_highest_reading() {
        let instance = window(vec![row(5.0, 20.0), row(10.0, 19.0), row(15.0, 20.0), row(20.0, 21.0)]);
        // A reading no record ran up to is judged with the stretch it is in; these all have one.
        let events = vec![record(START + 20.0 * MIN_MS, 20.0 * MIN_MS, 1.0)];

        let intervals = window_intervals(&instance, &events, &[]);

        let points: Vec<f64> = intervals.iter().map(|i| i.points).collect();
        assert_eq!(points, vec![20.0, 1.0]);
    }

    #[test]
    fn records_running_between_the_highest_reading_and_a_dip_count_in_the_next_rise() {
        let instance = window(vec![row(5.0, 10.0), row(10.0, 9.0), row(15.0, 11.0)]);
        let events = vec![record(START + 10.0 * MIN_MS, 2.0 * MIN_MS, 1.0)];

        let intervals = window_intervals(&instance, &events, &[]);

        assert_eq!(intervals.len(), 2);
        assert_eq!(intervals[1].from_ms, START + 5.0 * MIN_MS);
        assert!(intervals[1].total > 0.0 && intervals[1].external == 0.0, "{:?}", intervals[1]);
    }

    #[test]
    fn a_rolling_meter_counts_its_rise_from_the_previous_reading() {
        let mut instance = window(vec![row(5.0, 20.0), row(10.0, 19.0), row(15.0, 20.0)]);
        instance.rolling = true;

        let points: Vec<f64> = window_intervals(&instance, &[], &[]).iter().map(|i| i.points).collect();

        assert_eq!(points, vec![20.0, 1.0]);
    }

    #[test]
    fn a_long_record_spanning_several_rises_leaves_none_of_them_outside() {
        let instance = window(vec![row(10.0, 1.0), row(20.0, 2.0), row(30.0, 3.0)]);
        let events = vec![record(START + 30.0 * MIN_MS, 30.0 * MIN_MS, 3.0)];

        let intervals = window_intervals(&instance, &events, &[]);

        assert_eq!(intervals.len(), 3);
        for interval in &intervals {
            assert!(interval.total > 0.0, "a rise inside the record's run has no record: {interval:?}");
            assert!((interval.cost_usd - 1.0).abs() < 1e-9, "{interval:?}");
        }
        let mut all = vec![instance];
        let (pieces, outside) = allocate_quota(&mut all, &[0], &events, &[], &[0]);
        assert!(outside.is_empty() && all[0].outside == 0.0);
        let share: f64 = pieces.iter().map(|p| p.share).sum();
        assert!((share - 3.0).abs() < 1e-9, "{pieces:?}");
    }

    #[test]
    fn a_covered_rise_is_not_outside_whatever_its_dollars_per_point() {
        let instance = window(vec![row(10.0, 1.0), row(20.0, 30.0)]);
        let events = vec![record(START + 10.0 * MIN_MS, MIN_MS, 5.0), record(START + 20.0 * MIN_MS, MIN_MS, 0.01)];
        let mut all = vec![instance];

        let (_, outside) = allocate_quota(&mut all, &[0], &events, &[], &[0]);

        assert!(outside.is_empty() && all[0].outside == 0.0, "{outside:?}");
    }

    #[test]
    fn a_weekly_rise_takes_the_outside_share_its_five_hour_companion_shows() {
        let weekly = window(vec![row(60.0, 3.0)]);
        let events = vec![record(START + 30.0 * MIN_MS, 30.0 * MIN_MS, 3.0)];
        // The first five-hour reading is confirmed by a later poll, so the next rise is not its lagged debit.
        let five = window(vec![Row { until: START + 35.0 * MIN_MS, ..row(30.0, 2.0) }, row(60.0, 4.0)]);
        let finer = window_intervals(&five, &events, &[]);
        assert!(finer[0].total > 0.0 && finer[1].total == 0.0);
        let mut all = vec![weekly];

        let (_, outside) = allocate_quota(&mut all, &[0], &events, &finer, &[0]);

        assert!((all[0].outside - 1.5).abs() < 1e-9, "{outside:?}");
        assert!(all[0].intervals[0].external > 0.0 && !is_value_evidence(&all[0].intervals[0]));
    }

    #[test]
    fn a_record_crossing_slots_gives_each_slot_its_share_of_the_rises() {
        let instance = window(vec![row(30.0, 1.0), row(60.0, 2.0)]);
        let events = vec![record(START + 60.0 * MIN_MS, 60.0 * MIN_MS, 2.0)];
        let mut all = vec![instance];
        let (pieces, _) = allocate_quota(&mut all, &[0], &events, &[], &[0]);
        let (mut slots, slot_ms) = quota_slots(START, START + 60.0 * MIN_MS, START + 120.0 * MIN_MS);
        assert!(slots.len() > 1);

        let (totals, _) = fold_events_into_slots(&events, &pieces, &mut slots, START, START + 60.0 * MIN_MS, slot_ms);

        let first_half: f64 = slots.iter().filter(|s| s.to_ms <= START + 30.0 * MIN_MS).map(|s| s.usage.consumed).sum();
        let second_half: f64 = slots.iter().filter(|s| s.from_ms >= START + 30.0 * MIN_MS).map(|s| s.usage.consumed).sum();
        assert!((first_half - 1.0).abs() < 1e-9 && (second_half - 1.0).abs() < 1e-9, "{first_half} {second_half}");
        assert!((totals.consumed - 2.0).abs() < 1e-9 && (totals.turns - 1.0).abs() < 1e-9, "{} {}", totals.consumed, totals.turns);
    }

    #[test]
    fn a_record_across_two_windows_is_split_between_their_rows() {
        let first = Instance { end_ms: START + 30.0 * MIN_MS, ..window(vec![row(30.0, 1.0)]) };
        let second = Instance { start_ms: START + 30.0 * MIN_MS, ..window(vec![row(60.0, 1.0)]) };
        let events = vec![record(START + 60.0 * MIN_MS, 60.0 * MIN_MS, 2.0)];

        let (a, b) = (history_row(&first, &events), history_row(&second, &events));

        assert!((a["turns"].as_f64().unwrap() - 0.5).abs() < 1e-6, "{a}");
        assert!((b["turns"].as_f64().unwrap() - 0.5).abs() < 1e-6, "{b}");
        assert!((a["costUsd"].as_f64().unwrap() - 1.0).abs() < 1e-6, "{a}");
    }

    #[test]
    fn records_of_one_millisecond_keep_their_own_durations() {
        let ts = 1_795_500_000_000.0;
        let conn = ledger(&[(ts, 0.0), (ts, 600_000.0)]);
        let sel = selection("5H");

        let events = read_quota_events(&conn, &sel, std::slice::from_ref(&sel.provider), Vec::new(), ts - 1.0, ts + 1.0).unwrap();

        let mut spans: Vec<f64> = events.iter().map(|e| e.span_ms).collect();
        spans.sort_by(f64::total_cmp);
        assert_eq!(spans, vec![0.0, 600_000.0]);
    }

    #[test]
    fn the_part_of_a_record_no_rise_covers_stays_where_it_ran() {
        let mut all = vec![window(vec![row(30.0, 1.0)])];
        let events = vec![record(START + 60.0 * MIN_MS, 60.0 * MIN_MS, 2.0)];

        let (totals, slots) = view(&mut all, 0, &events, &[0]);

        let turns: Vec<f64> = slots.iter().map(|s| s.usage.turns).collect();
        assert_eq!(turns, vec![0.5, 0.5], "the uncovered half ran in the second slot");
        assert_eq!((slots[0].usage.consumed, slots[1].usage.consumed, totals.turns), (1.0, 0.0, 1.0));
    }

    #[test]
    fn a_record_across_two_windows_counts_once_across_their_views() {
        let first = Instance { end_ms: START + 30.0 * MIN_MS, ..window(vec![row(30.0, 1.0)]) };
        let second = Instance { start_ms: START + 30.0 * MIN_MS, ..window(vec![row(60.0, 1.0)]) };
        let events = vec![record(START + 60.0 * MIN_MS, 60.0 * MIN_MS, 2.0)];
        let mut all = vec![first, second];

        let turns: Vec<f64> = (0..2).map(|index| view(&mut all, index, &events, &[0, 1]).0.turns).collect();

        assert_eq!(turns, vec![0.5, 0.5]);
    }

    #[test]
    fn a_record_running_past_midnight_is_read_with_the_day_it_ended_on() {
        let midnight = local_ms(chrono::NaiveDate::from_ymd_opt(2026, 11, 24).unwrap().and_hms_opt(0, 0, 0).unwrap()) as f64;
        let conn = ledger(&[(midnight + 5.0 * MIN_MS, 10.0 * MIN_MS)]);
        let sel = selection("5H");

        let events = read_quota_events(&conn, &sel, std::slice::from_ref(&sel.provider), Vec::new(), midnight - HOUR_MS, midnight - MIN_MS).unwrap();

        assert_eq!(events.len(), 1, "the record ran before midnight");
        assert!((events[0].fraction_in(midnight - HOUR_MS, midnight - MIN_MS) - 0.4).abs() < 1e-9);
    }

    #[test]
    fn a_record_at_the_boundary_of_two_windows_counts_once_across_them() {
        let boundary = START + 30.0 * MIN_MS;
        let first = Instance { end_ms: boundary, ..window(vec![row(30.0, 1.0)]) };
        let second = Instance { start_ms: boundary, ..window(vec![row(60.0, 1.0)]) };
        let at_end = vec![record(boundary, 0.0, 1.0)];
        for events in [at_end.clone(), vec![record(boundary + 1.0, 2.0, 1.0)]] {
            let (a, b) = (history_row(&first, &events), history_row(&second, &events));
            assert_eq!(a["turns"].as_f64().unwrap() + b["turns"].as_f64().unwrap(), 1.0, "{a} {b}");
        }
        assert_eq!(history_row(&first, &at_end)["turns"].as_f64(), Some(1.0), "a record belongs to the range its end is in");
        let mut all = vec![first, second];

        let turns: Vec<f64> = (0..2).map(|index| view(&mut all, index, &at_end, &[0, 1]).0.turns).collect();

        assert_eq!(turns, vec![1.0, 0.0]);
    }

    #[test]
    fn a_finer_rise_is_judged_by_its_records_outside_the_coarse_range() {
        let t0 = 1_795_500_000_000.0;
        // The five-hour window opened two hours before the weekly one; its first rise's record ran before the week.
        let mut conn = ledger(&[(t0 - HOUR_MS, 30.0 * MIN_MS), (t0 + 45.0 * MIN_MS, 10.0 * MIN_MS)]);
        let (five, week) = (t0 + 3.0 * HOUR_MS, t0 + 7.0 * 24.0 * HOUR_MS);
        record_quota_samples(
            &mut conn,
            &[
                reading("5H", false, t0 + 30.0 * MIN_MS, 4.0, five),
                reading("5H", false, t0 + HOUR_MS, 6.0, five),
                reading("7D", false, t0 + HOUR_MS, 1.0, week),
            ],
        )
        .unwrap();
        let query = QuotaWindowsQuery { provider: "prov".into(), account: "acc".into(), label: "7D".into(), ..QuotaWindowsQuery::default() };

        let page = read_quota_windows(&conn, &query, (t0 + 2.0 * HOUR_MS) as i64).unwrap();

        assert_eq!(page["windows"][0]["outside"].as_f64(), Some(0.0), "{page}");
    }

    #[test]
    fn a_window_is_rolling_only_when_its_readings_declare_it() {
        let mut conn = ledger(&[]);
        let reset = START + 5.0 * HOUR_MS;
        record_quota_samples(&mut conn, &[reading("W", false, START, 10.0, reset), reading("5H", true, START, 10.0, reset)]).unwrap();
        let rolling = |label: &str| quota_instances(&read_quota_rows(&conn, &selection(label), label).unwrap(), label, Some(START))[0].rolling;

        assert!(!rolling("W"), "Grok Build's weekly window resets");
        assert!(rolling("5H"), "Muse Code's sized window declares itself rolling");
    }

    /// The limits offered for the account, and the one a question naming `5H` is answered on.
    fn offered_and_picked(conn: &Connection, now: f64) -> (Value, Value) {
        let query = QuotaHistoryQuery { provider: "prov".into(), account: "acc".into(), label: "5H".into(), ..QuotaHistoryQuery::default() };
        let history = read_quota_history(conn, &query, now as i64).unwrap();
        (history["subscriptions"][0]["windows"].clone(), history["selection"]["label"].clone())
    }

    #[test]
    fn an_account_without_a_weekly_window_is_told_before_any_window_is_read() {
        let mut conn = ledger(&[]);
        let sample = |account: &str, label: &str| sample_for("prov", account, label, START, 10.0, START + HOUR_MS);
        record_quota_samples(&mut conn, &[sample("a", "5H"), sample("a", "7D"), sample("b", "5H"), sample("c", "W")]).unwrap();
        for (account, picked, label, weekly) in [("a", "a", "7D", true), ("b", "b", "5H", false), ("c", "c", "W", true), ("none", "a", "7D", true)] {
            let options = QuotaHistoryOptions { provider: Some("prov".into()), account: Some(account.into()), window: Some("7D".into()), ..Default::default() };
            let selection = quota_selection(&conn, &options, &BTreeMap::new()).unwrap().unwrap();
            assert_eq!((selection.account.as_str(), selection.label.as_str(), selection.is_weekly()), (picked, label, weekly));
            let history = get_quota_history(&conn, &options, &BTreeMap::new(), (START + MIN_MS) as i64).unwrap();
            assert_eq!(history["selection"], selection.to_value());
        }
    }

    #[test]
    fn a_limit_its_account_is_read_twice_without_is_not_offered_until_it_is_reported_again() {
        let both = (serde_json::json!(["5H", "7D"]), serde_json::json!("5H"));
        let weekly_only = (serde_json::json!(["7D"]), serde_json::json!("7D"));
        let at = |minutes: f64| START + minutes * MIN_MS;
        let week = START + 7.0 * 24.0 * HOUR_MS;
        let mut conn = ledger(&[]);
        let mut record = |readings: &[QuotaReading], now: f64| {
            record_quota_samples(&mut conn, readings).unwrap();
            offered_and_picked(&conn, now)
        };
        let weekly = |minutes: f64, used_pct: f64| reading("7D", false, at(minutes), used_pct, week);
        let mut idle = reading("5H", false, at(5.0), 0.0, 0.0);
        idle.sample.reset_at = None;

        assert_eq!(record(&[reading("5H", false, START, 3.0, at(4.0)), weekly(0.0, 10.0)], at(1.0)), both);
        assert_eq!(record(&[idle.clone(), weekly(5.0, 10.0)], at(6.0)), both);
        // One answer without it, however late it comes.
        assert_eq!(record(&[weekly(600.0, 11.0)], at(601.0)), both);
        assert_eq!(record(&[weekly(605.0, 11.0)], at(606.0)), weekly_only);
        assert_eq!(record(&[weekly(610.0, 12.0)], at(611.0)), weekly_only, "the next move of the weekly meter does not bring it back");

        idle.sample.ts = at(615.0) as i64;
        assert_eq!(record(&[idle, weekly(615.0, 12.0)], at(616.0)), both);
        let stored: i64 = conn.query_row("SELECT COUNT(*) FROM quota_samples WHERE label='5H'", [], |r| r.get(0)).unwrap();
        assert_eq!(stored, 2, "its history stays");
    }

    #[test]
    fn a_flat_meter_read_past_the_missing_limits_length_ends_it() {
        let at = |minutes: f64| START + minutes * MIN_MS;
        // The weekly meter stays at 0 % while its reset moves on, or at 100 %: one held row either way.
        for used_pct in [0.0, 100.0] {
            let weekly = |minutes: f64| {
                let moved = if used_pct == 0.0 { minutes } else { 0.0 };
                reading("7D", false, at(minutes), used_pct, at(moved) + 7.0 * 24.0 * HOUR_MS)
            };
            let mut conn = ledger(&[]);
            record_quota_samples(&mut conn, &[reading("5H", false, START, 3.0, at(200.0)), weekly(0.0)]).unwrap();
            let mut offered = Vec::new();
            for step in 1..=61 {
                let minutes = f64::from(step) * 5.0;
                record_quota_samples(&mut conn, &[weekly(minutes)]).unwrap();
                offered.push(offered_and_picked(&conn, at(minutes)).0);
            }

            let rows: i64 = conn.query_row("SELECT COUNT(*) FROM quota_samples WHERE label='7D'", [], |r| r.get(0)).unwrap();
            assert_eq!(rows, 1);
            assert!(offered[..60].iter().all(|windows| *windows == serde_json::json!(["5H", "7D"])), "{used_pct}: {offered:?}");
            assert_eq!(offered[60], serde_json::json!(["7D"]), "{used_pct}: read past five hours after its last reading");
        }
    }

    #[test]
    fn a_flat_meter_does_not_end_a_limit_still_reported_or_one_of_unknown_length() {
        let both = serde_json::json!(["5H", "7D"]);
        let week = START + 7.0 * 24.0 * HOUR_MS;
        let mut conn = ledger(&[]);
        let mut offered_after = |labels: &[&str], hours: f64| {
            let at = START + hours * HOUR_MS;
            let readings: Vec<QuotaReading> = labels.iter().map(|label| reading(label, false, at, 0.0, week)).collect();
            record_quota_samples(&mut conn, &readings).unwrap();
            offered_and_picked(&conn, at).0
        };

        assert_eq!(offered_after(&["5H", "7D"], 0.0), both);
        assert_eq!(offered_after(&["5H", "7D"], 48.0), both, "one late answer");
        assert_eq!(offered_after(&["7D"], 48.1), both, "one partial answer");
        assert_eq!(offered_after(&["5H", "7D"], 48.2), both);

        let mut conn = ledger(&[]);
        record_quota_samples(&mut conn, &[reading("API", false, START, 0.0, week), reading("7D", false, START, 0.0, week)]).unwrap();
        record_quota_samples(&mut conn, &[reading("7D", false, START + 90.0 * 24.0 * HOUR_MS, 0.0, week)]).unwrap();
        assert_eq!(offered_and_picked(&conn, START + 90.0 * 24.0 * HOUR_MS).0, serde_json::json!(["7D", "API"]));
    }

    #[test]
    fn limits_no_longer_read_at_all_stay_offered() {
        let mut conn = ledger(&[]);
        let week = START + 7.0 * 24.0 * HOUR_MS;
        record_quota_samples(&mut conn, &[reading("5H", false, START, 3.0, START + HOUR_MS), reading("7D", false, START, 10.0, week)]).unwrap();

        assert_eq!(offered_and_picked(&conn, START + 90.0 * 24.0 * HOUR_MS).0, serde_json::json!(["5H", "7D"]));
    }

    #[test]
    fn a_limit_no_longer_reported_has_no_open_window() {
        let reset = START + 5.0 * HOUR_MS;
        let used = Row { reset_at: Some(reset), until: START + 20.0 * MIN_MS, ..row(10.0, 3.0) };
        let idle = Row { until: START + 30.0 * HOUR_MS, ..row(301.0, 0.0) };

        let running = quota_instances(&[used], "5H", None);
        assert_eq!((running[0].current, running[0].end_ms), (false, used.until), "its last window ended with its last reading");

        let after_reset = quota_instances(&[used, idle], "5H", None);
        assert!(after_reset[1].idle && after_reset.iter().all(|i| !i.current), "{after_reset:?}");
        assert!(quota_instances(&[used, idle], "5H", Some(idle.until))[1].current);
    }

    #[test]
    fn a_value_is_shown_once_it_rests_on_enough_distinct_records_with_the_windows_before() {
        // Ten one-point rises split between two windows, each rise with a record of its own.
        let rises = |from: i32, to: i32, base: i32| (from..=to).map(|i| row(f64::from(i) * 5.0, f64::from(i - base))).collect::<Vec<_>>();
        let earlier = Instance { end_ms: START + 25.0 * MIN_MS, ..window(rises(1, 5, 0)) };
        let later = Instance { start_ms: START + 25.0 * MIN_MS, ..window(rises(6, 10, 5)) };
        let records: Vec<Event> = (1..=10).map(|i| record(START + f64::from(i) * 5.0 * MIN_MS, MIN_MS, 1.0)).collect();
        for (count, shown) in [(9, false), (10, true)] {
            let mut all = vec![earlier.clone(), later.clone()];

            allocate_quota(&mut all, &[1], &records[..count], &[], &[0, 1]);

            assert_eq!(all[1].value.is_some(), shown, "{count} records");
            assert_eq!(all[1].estimate.as_ref().map(|e| e.samples), Some(count));
        }
    }

    #[test]
    fn the_standard_value_leaves_out_the_rises_a_request_at_a_paid_speed_ran_in() {
        let rows = (1..=20).map(|i| row(f64::from(i) * 5.0, f64::from(i))).collect();
        let records = (1..=20).map(|i| {
            let (tier, cost) = if i <= 10 { (SpeedTier::Standard, 1.0) } else { (SpeedTier::Ultrafast, 0.2) };
            Event { model: tier.key("m"), ..record(START + f64::from(i) * 5.0 * MIN_MS, MIN_MS, cost) }
        });
        let mut all = vec![window(rows)];

        allocate_quota(&mut all, &[0], &records.collect::<Vec<_>>(), &[], &[0]);

        let [value, standard] = [&all[0].value, &all[0].standard].map(|e| e.as_ref().unwrap().cost_per_percent);
        assert!((value - 0.6).abs() < 1e-9 && (standard - 1.0).abs() < 1e-9, "{value} {standard}");
    }

    /// Windows in a row, each rising by `points` in `rises` equal steps with a record at `rate` dollars a point behind
    /// every step, and the value the last one gets.
    fn last_value(windows: &[(f64, usize, f64)]) -> Option<f64> {
        let (mut all, mut events, mut minute): (Vec<Instance>, Vec<Event>, f64) = (Vec::new(), Vec::new(), 0.0);
        for &(points, rises, rate) in windows {
            let step = points / rises as f64;
            let start_ms = START + minute * MIN_MS;
            let mut rows = Vec::new();
            for rise in 1..=rises {
                minute += 1.0;
                rows.push(row(minute, step * rise as f64));
                events.push(record(START + minute * MIN_MS, MIN_MS / 2.0, step * rate));
            }
            all.push(Instance { start_ms, end_ms: START + minute * MIN_MS, peak: points, rows, ..Default::default() });
        }
        let listed: Vec<usize> = (0..all.len()).collect();
        let last = all.len() - 1;
        allocate_quota(&mut all, &[last], &events, &[], &listed);
        all[last].value.as_ref().map(|v| v.cost_per_percent)
    }

    #[test]
    fn a_window_with_enough_evidence_is_worth_what_its_own_records_cost() {
        let value = last_value(&[(100.0, 50, 27.0), (99.0, 50, 33.0), (60.0, 12, 58.0)]).unwrap();

        assert!((value - 58.0).abs() < 1e-6, "{value}");
    }

    #[test]
    fn a_fresh_window_continues_from_the_newest_earlier_evidence() {
        let value = last_value(&[(100.0, 50, 27.0), (99.0, 50, 33.0), (2.0, 2, 58.0)]).unwrap();

        assert!((value - (2.0 * 58.0 + 18.0 * 33.0) / 20.0).abs() < 1e-6, "{value}");
    }

    #[test]
    fn a_fresh_window_reads_back_until_it_has_enough_records() {
        let value = last_value(&[(60.0, 20, 27.0), (30.0, 1, 33.0), (2.0, 2, 58.0)]);

        assert!(value.is_some_and(|v| v > 27.0 && v < 35.5), "{value:?}");
    }

    #[test]
    fn a_value_does_not_jump_as_its_window_gathers_enough_evidence() {
        let with_current = |points: f64, rises: usize| last_value(&[(100.0, 50, 27.0), (99.0, 50, 33.0), (points, rises, 58.0)]).unwrap();
        let by_points: Vec<f64> = (1..=60).map(|half| with_current(f64::from(half) / 2.0, 12)).collect();
        let by_records: Vec<f64> = (1..=12).map(|rises| with_current(60.0, rises)).collect();

        for (values, largest_step) in [(by_points, (58.0 - 33.0) * 0.5 / 20.0), (by_records, (58.0 - 33.0) / 10.0)] {
            assert!(values.windows(2).all(|v| v[1] >= v[0] - 1e-6 && v[1] - v[0] <= largest_step + 1e-6), "{values:?}");
            assert!((values.last().unwrap() - 58.0).abs() < 1e-6, "{values:?}");
        }
    }

    /// Minutes after the first window of [`after_resets`] opened.
    fn minute(minutes: f64) -> f64 {
        1_795_500_000_000.0 + minutes * MIN_MS
    }

    /// A five-hour window that rose `rises` times by a point, ten minutes apart, each with a $0.50 record, then the
    /// `later` readings as (minute, used %, reset minute).
    fn after_resets(rises: i32, later: &[(f64, f64, f64)]) -> Connection {
        let ends: Vec<f64> = (1..=rises).map(|i| f64::from(i) * 10.0).collect();
        let mut conn = ledger(&ends.iter().map(|&end| (minute(end), MIN_MS)).collect::<Vec<_>>());
        let polls: Vec<QuotaReading> = ends
            .iter()
            .map(|&end| (end, end / 10.0, 300.0))
            .chain(later.iter().copied())
            .map(|(at, used_pct, reset)| reading("5H", false, minute(at), used_pct, minute(reset)))
            .collect();
        record_quota_samples(&mut conn, &polls).unwrap();
        conn
    }

    // A reset at 0 %, and one after a window that others used up: the first has the calibrated window before it, the
    // second only that one, which holds no record.
    const RESET: [(f64, f64, f64); 1] = [(305.0, 0.0, 600.0)];
    const RESET_AFTER_OUTSIDE_USE: [(f64, f64, f64); 3] = [(305.0, 0.0, 600.0), (310.0, 100.0, 600.0), (605.0, 0.0, 905.0)];

    #[test]
    fn the_summary_of_a_window_just_reset_has_the_value_its_history_row_shows() {
        for (rises, later, rate) in [(12, &RESET[..], Some(0.5)), (3, &RESET[..], None), (12, &RESET_AFTER_OUTSIDE_USE[..], None)] {
            let conn = after_resets(rises, later);
            let now = minute(later.last().unwrap().0 + 5.0) as i64;
            let latest = QuotaHistoryQuery { provider: "prov".into(), account: "acc".into(), label: "5H".into(), ..QuotaHistoryQuery::default() };
            let list = QuotaWindowsQuery { provider: "prov".into(), account: "acc".into(), label: "5H".into(), ..QuotaWindowsQuery::default() };

            let history = read_quota_history(&conn, &latest, now).unwrap();
            let page = read_quota_windows(&conn, &list, now).unwrap();

            let (summary, row) = (&history["summary"], &page["windows"][0]);
            assert_eq!((history["focus"]["usedPct"].as_f64(), row["current"].as_bool()), (Some(0.0), Some(true)), "{history}");
            assert_eq!(summary["costPerPercent"].as_f64(), rate, "{summary}");
            for field in ["costPerPercent", "outsideCostUsd", "estimatedTotalCostUsd"] {
                assert_eq!(summary[field], row[field], "{field}: {summary} {row}");
            }
        }
    }

    #[test]
    fn a_period_without_movement_has_no_rate_whatever_its_windows_are_worth() {
        let rate = |later: &[(f64, f64, f64)], from: f64, to: f64| {
            let query = QuotaHistoryQuery {
                provider: "prov".into(),
                account: "acc".into(),
                label: "5H".into(),
                view: "custom".into(),
                from_ms: Some(minute(from)),
                to_ms: Some(minute(to)),
                ..QuotaHistoryQuery::default()
            };
            read_quota_history(&after_resets(12, later), &query, minute(to) as i64).unwrap()["summary"]["costPerPercent"].as_f64()
        };

        assert_eq!(rate(&RESET, 0.0, 310.0), Some(0.5), "the period the meter moved in");
        let still = [
            ("the rises came before the period", rate(&RESET, 130.0, 310.0)),
            ("the only window's value is inherited", rate(&RESET, 306.0, 310.0)),
            ("the newest window has no value", rate(&RESET_AFTER_OUTSIDE_USE, 320.0, 610.0)),
        ];
        assert!(still.iter().all(|(_, rate)| rate.is_none()), "{still:?}");
    }

    #[test]
    fn a_period_ending_now_keeps_its_slots_and_one_that_ended_runs_through_its_last_millisecond() {
        let now = 1_795_500_000_000.0;
        let mut conn = ledger(&[]);
        record_quota_samples(&mut conn, &[reading("5H", false, now - HOUR_MS, 10.0, now + HOUR_MS)]).unwrap();
        let query = |view: &str, from_ms: f64, to_ms: f64| QuotaHistoryQuery {
            provider: "prov".into(),
            account: "acc".into(),
            label: "5H".into(),
            view: view.into(),
            from_ms: Some(from_ms),
            to_ms: Some(to_ms),
            ..QuotaHistoryQuery::default()
        };

        let hour = read_quota_history(&conn, &query("hour", now - 24.0 * HOUR_MS, now), now as i64).unwrap();
        let closed = read_quota_history(&conn, &query("custom", now - 48.0 * HOUR_MS, now - 24.0 * HOUR_MS - 1.0), now as i64).unwrap();

        let slots = hour["slots"].as_array().unwrap();
        assert_eq!((hour["slotMs"].as_f64(), slots.len(), hour["domain"]["toMs"].as_f64()), (Some(30.0 * MIN_MS), 48, Some(now)));
        assert!(slots.iter().all(|s| s["future"] == false), "{slots:?}");
        assert_eq!(closed["domain"]["toMs"].as_f64(), Some(now - 24.0 * HOUR_MS));
    }

    #[test]
    fn a_window_that_opened_before_the_period_is_drawn_from_the_period_start_at_its_meter_there() {
        let now = 1_795_500_000_000.0;
        let mut conn = ledger(&[]);
        let reset = now + HOUR_MS;
        record_quota_samples(&mut conn, &[reading("5H", false, now - 4.0 * HOUR_MS, 40.0, reset)]).unwrap();
        record_quota_samples(&mut conn, &[reading("5H", false, now - 30.0 * MIN_MS, 80.0, reset)]).unwrap();
        let from = now - 2.0 * HOUR_MS;
        let query = QuotaHistoryQuery {
            provider: "prov".into(),
            account: "acc".into(),
            label: "5H".into(),
            view: "custom".into(),
            from_ms: Some(from),
            to_ms: Some(now),
            ..QuotaHistoryQuery::default()
        };

        let answer = read_quota_history(&conn, &query, now as i64).unwrap();

        let points: Vec<(f64, f64)> = answer["points"].as_array().unwrap().iter().map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap())).collect();
        assert_eq!(answer["domain"]["fromMs"].as_f64(), Some(from));
        assert!(points.iter().all(|&(at, _)| at >= from && at <= now), "{points:?}");
        assert_eq!(points[0].0, from, "{points:?}");
        assert!(points[0].1 > 40.0 && points[0].1 < 80.0, "{points:?}");
    }

    #[test]
    fn the_record_read_is_bounded_on_the_time_index_by_the_longest_run_of_its_routes() {
        use rusqlite::types::Null;
        let conn = ledger(&[]);
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {}", quota_events_sql())).unwrap();

        let plan: Vec<String> =
            stmt.query_map(rusqlite::params![Null, Null, Null, Null, Null], |r| r.get(3)).unwrap().collect::<std::result::Result<_, _>>().unwrap();

        assert!(plan.iter().any(|row| row.starts_with("SEARCH e ") && row.contains("ts>? AND ts<?")), "{plan:?}");
        assert!(plan.iter().any(|row| row.contains("usage_events_route_duration (route=?)")), "{plan:?}");
    }

    fn insert_turn(conn: &Connection, id: u8, route_id: i64, provider: &str, model: &str, account: Option<&str>, rank: i64, ts: f64, duration: f64) {
        let account_json = account.map_or_else(|| "null".to_string(), |a| format!("\"{a}\""));
        let sig = format!(r#"["{provider}","{model}","acp","acp","subscription",null,"live",{rank},{account_json}]"#);
        conn.execute("INSERT OR IGNORE INTO usage_routes(id,signature) VALUES (?1,?2)", params![route_id, sig]).unwrap();
        conn.execute("INSERT OR IGNORE INTO usage_sessions(id,value) VALUES (1,'s')", []).unwrap();
        let day = day_key(ts as i64);
        conn.execute("INSERT OR IGNORE INTO daily VALUES (?1,?2,?3,?4,'live','subscription',0,2,2,2,2,2,2,0,0)", params![&day, rank, provider, model]).unwrap();
        conn.execute(
            "INSERT INTO usage_events VALUES (?1,?2,?3,?4,1,1,1,1,0,0.5,?5)",
            params![vec![2u8, id], ts as i64, day.replace('-', "").parse::<i64>().unwrap(), route_id, duration],
        )
        .unwrap();
    }

    fn sample_for(provider: &str, account: &str, label: &str, ts: f64, used_pct: f64, reset_at: f64) -> QuotaReading {
        QuotaReading {
            provider: provider.into(),
            account: account.into(),
            label: label.into(),
            rolling: false,
            sample: QuotaSample { ts: ts as i64, used_pct, reset_at: Some(reset_at as i64) },
        }
    }

    #[test]
    fn turns_under_a_second_provider_sharing_a_meter_count_against_it() {
        let t0 = 1_795_500_000_000.0;
        let reset = t0 + 5.0 * HOUR_MS;
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        insert_turn(&conn, 1, 1, "acp-antigravity", "gemini-4-neon", None, 0, t0 + 15.0 * MIN_MS, 5.0 * MIN_MS);
        insert_turn(&conn, 2, 1, "acp-antigravity", "gemini-4-neon", None, 0, t0 + 25.0 * MIN_MS, 5.0 * MIN_MS);
        record_quota_samples(
            &mut conn,
            &[
                sample_for("acp-antigravity-cli", "default", "5H", t0 + 10.0 * MIN_MS, 0.0, reset),
                sample_for("acp-antigravity-cli", "default", "5H", t0 + 30.0 * MIN_MS, 10.0, reset),
                sample_for("other-provider", "default", "5H", t0 + 10.0 * MIN_MS, 0.0, reset),
                sample_for("other-provider", "default", "5H", t0 + 29.0 * MIN_MS, 10.0, reset),
            ],
        )
        .unwrap();
        let now = (t0 + HOUR_MS) as i64;
        let shared = BTreeMap::from([("acp-antigravity-cli".to_string(), vec!["acp-antigravity-cli".to_string(), "acp-antigravity".to_string()])]);

        // Without the shared provider set, the meter misses the second provider's turns and marks the rise outside.
        let unshared = read_quota_history(
            &conn,
            &QuotaHistoryQuery { provider: "acp-antigravity-cli".into(), account: "default".into(), label: "5H".into(), ..QuotaHistoryQuery::default() },
            now,
        )
        .unwrap();
        assert_eq!(unshared["totals"]["turns"].as_f64(), Some(0.0), "{unshared}");
        assert_eq!(unshared["summary"]["outside"].as_f64(), Some(10.0), "{unshared}");

        // With the shared set, history totals, models, hover slots and the window list all count them.
        let history = read_quota_history(
            &conn,
            &QuotaHistoryQuery {
                provider: "acp-antigravity-cli".into(),
                account: "default".into(),
                label: "5H".into(),
                meter_providers: shared.clone(),
                ..QuotaHistoryQuery::default()
            },
            now,
        )
        .unwrap();
        assert_eq!(history["totals"]["turns"].as_f64(), Some(2.0), "{history}");
        assert_eq!(history["totals"]["tokens"].as_f64(), Some(6.0), "{history}");
        assert_eq!(history["totals"]["costUsd"].as_f64(), Some(1.0), "{history}");
        assert_eq!(history["summary"]["outside"].as_f64(), Some(0.0), "{history}");
        assert_eq!(history["models"][0]["model"].as_str(), Some("gemini-4-neon"), "{history}");
        let slot_turns: f64 = history["slots"].as_array().unwrap().iter().filter_map(|s| s["turns"].as_f64()).sum();
        assert!((slot_turns - 2.0).abs() < 1e-6, "{history}");

        let windows = read_quota_windows(
            &conn,
            &QuotaWindowsQuery {
                provider: "acp-antigravity-cli".into(),
                account: "default".into(),
                label: "5H".into(),
                meter_providers: shared.clone(),
                ..QuotaWindowsQuery::default()
            },
            now,
        )
        .unwrap();
        assert_eq!(windows["windows"][0]["turns"].as_f64(), Some(2.0), "{windows}");
        assert_eq!(windows["windows"][0]["outside"].as_f64(), Some(0.0), "{windows}");

        // Service-level options carry the map through even when the caller names no provider.
        let via_options = get_quota_history(
            &conn,
            &QuotaHistoryOptions { window: Some("5H".into()), meter_providers: shared.clone(), ..Default::default() },
            &BTreeMap::new(),
            now,
        )
        .unwrap();
        assert_eq!(via_options["selection"]["provider"].as_str(), Some("acp-antigravity-cli"), "{via_options}");
        assert_eq!(via_options["totals"]["turns"].as_f64(), Some(2.0), "{via_options}");

        // A provider that shares nothing is unaffected.
        let unrelated = read_quota_history(
            &conn,
            &QuotaHistoryQuery {
                provider: "other-provider".into(),
                account: "default".into(),
                label: "5H".into(),
                meter_providers: shared,
                ..QuotaHistoryQuery::default()
            },
            now,
        )
        .unwrap();
        assert_eq!(unrelated["totals"]["turns"].as_f64(), Some(0.0), "{unrelated}");
    }

    #[test]
    fn antigravity_windows_scope_each_model_family_to_its_own_meter() {
        let t0 = 1_795_500_000_000.0;
        let reset_5h = t0 + 5.0 * HOUR_MS;
        let reset_7d = t0 + 7.0 * 24.0 * HOUR_MS;
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        // Shared ACP Antigravity meter: Gemini turns on `acp-antigravity`, Claude/GPT turns on `acp-antigravity-cli`.
        insert_turn(&conn, 1, 1, "acp-antigravity", "gemini-4-neon", None, 0, t0 + 15.0 * MIN_MS, 5.0 * MIN_MS);
        insert_turn(&conn, 2, 2, "acp-antigravity-cli", "claude-opus-5-5", None, 0, t0 + 16.0 * MIN_MS, 5.0 * MIN_MS);
        insert_turn(&conn, 3, 3, "acp-antigravity-cli", "gpt-oss-120b-medium", None, 0, t0 + 17.0 * MIN_MS, 5.0 * MIN_MS);
        // Antigravity OAuth meter with a separate `7D Argon` bucket.
        insert_turn(&conn, 4, 4, "antigravity-oauth", "gemini-4-neon", Some("acct"), 0, t0 + 15.0 * MIN_MS, 5.0 * MIN_MS);
        insert_turn(&conn, 5, 5, "antigravity-oauth", "gemini-4-argon-high", Some("acct"), 0, t0 + 16.0 * MIN_MS, 5.0 * MIN_MS);
        insert_turn(&conn, 6, 6, "antigravity-oauth", "claude-opus-5-5", Some("acct"), 0, t0 + 17.0 * MIN_MS, 5.0 * MIN_MS);
        record_quota_samples(
            &mut conn,
            &[
                sample_for("acp-antigravity-cli", "default", "5H", t0 + 20.0 * MIN_MS, 5.0, reset_5h),
                sample_for("acp-antigravity-cli", "default", "5H Claude/GPT", t0 + 20.0 * MIN_MS, 5.0, reset_5h),
                sample_for("antigravity-oauth", "acct", "7D", t0 + 20.0 * MIN_MS, 5.0, reset_7d),
                sample_for("antigravity-oauth", "acct", "7D Argon", t0 + 20.0 * MIN_MS, 5.0, reset_7d),
                sample_for("antigravity-oauth", "acct", "7D Claude/GPT", t0 + 20.0 * MIN_MS, 5.0, reset_7d),
            ],
        )
        .unwrap();
        let now = (t0 + HOUR_MS) as i64;
        let shared = BTreeMap::from([("acp-antigravity-cli".to_string(), vec!["acp-antigravity-cli".to_string(), "acp-antigravity".to_string()])]);
        let models_of = |provider: &str, account: &str, label: &str| -> Vec<String> {
            let history = read_quota_history(
                &conn,
                &QuotaHistoryQuery {
                    provider: provider.into(),
                    account: account.into(),
                    label: label.into(),
                    meter_providers: shared.clone(),
                    ..QuotaHistoryQuery::default()
                },
                now,
            )
            .unwrap();
            let mut names: Vec<String> = history["models"].as_array().unwrap().iter().filter_map(|m| m["model"].as_str().map(str::to_string)).collect();
            names.sort();
            names
        };

        assert_eq!(models_of("acp-antigravity-cli", "default", "5H"), vec!["gemini-4-neon"]);
        assert_eq!(models_of("acp-antigravity-cli", "default", "5H Claude/GPT"), vec!["claude-opus-5-5", "gpt-oss-120b-medium"]);
        assert_eq!(models_of("antigravity-oauth", "acct", "7D"), vec!["gemini-4-neon"]);
        assert_eq!(models_of("antigravity-oauth", "acct", "7D Argon"), vec!["gemini-4-argon-high"]);
        assert_eq!(models_of("antigravity-oauth", "acct", "7D Claude/GPT"), vec!["claude-opus-5-5"]);
    }

    #[test]
    fn acp_antigravity_default_model_turns_count_in_gemini_windows_only() {
        let t0 = 1_795_500_000_000.0;
        let reset_5h = t0 + 5.0 * HOUR_MS;
        let reset_7d = t0 + 7.0 * 24.0 * HOUR_MS;
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        insert_turn(&conn, 1, 1, "acp-antigravity", "default", None, 0, t0 + 15.0 * MIN_MS, 5.0 * MIN_MS);
        record_quota_samples(
            &mut conn,
            &[
                sample_for("acp-antigravity-cli", "default", "5H", t0 + 10.0 * MIN_MS, 0.0, reset_5h),
                sample_for("acp-antigravity-cli", "default", "5H", t0 + 20.0 * MIN_MS, 10.0, reset_5h),
                sample_for("acp-antigravity-cli", "default", "7D", t0 + 10.0 * MIN_MS, 0.0, reset_7d),
                sample_for("acp-antigravity-cli", "default", "7D", t0 + 20.0 * MIN_MS, 10.0, reset_7d),
                sample_for("acp-antigravity-cli", "default", "5H Claude/GPT", t0 + 10.0 * MIN_MS, 0.0, reset_5h),
                sample_for("acp-antigravity-cli", "default", "5H Claude/GPT", t0 + 20.0 * MIN_MS, 10.0, reset_5h),
                sample_for("acp-antigravity-cli", "default", "7D Claude/GPT", t0 + 10.0 * MIN_MS, 0.0, reset_7d),
                sample_for("acp-antigravity-cli", "default", "7D Claude/GPT", t0 + 20.0 * MIN_MS, 10.0, reset_7d),
            ],
        )
        .unwrap();
        let now = (t0 + HOUR_MS) as i64;
        let shared = BTreeMap::from([("acp-antigravity-cli".to_string(), vec!["acp-antigravity-cli".to_string(), "acp-antigravity".to_string()])]);
        let query = |label: &str| {
            read_quota_history(
                &conn,
                &QuotaHistoryQuery {
                    provider: "acp-antigravity-cli".into(),
                    account: "default".into(),
                    label: label.into(),
                    meter_providers: shared.clone(),
                    ..QuotaHistoryQuery::default()
                },
                now,
            )
            .unwrap()
        };

        for label in ["5H", "7D"] {
            let h = query(label);
            assert_eq!(h["totals"]["turns"].as_f64(), Some(1.0), "{label}: {h}");
            assert_eq!(h["summary"]["outside"].as_f64(), Some(0.0), "{label}: {h}");
            assert_eq!(h["models"][0]["model"].as_str(), Some("default"), "{label}: {h}");
        }
        for label in ["5H Claude/GPT", "7D Claude/GPT"] {
            let h = query(label);
            assert_eq!(h["totals"]["turns"].as_f64(), Some(0.0), "{label}: {h}");
            assert_eq!(h["summary"]["outside"].as_f64(), Some(10.0), "{label}: {h}");
            assert!(h["models"].as_array().unwrap().is_empty(), "{label}: {h}");
        }
    }

    #[test]
    fn antigravity_argon_exclusion_applies_only_to_windows_where_7d_argon_was_reported() {
        let week = 7.0 * 24.0 * HOUR_MS;
        let w1_start = 1_794_000_000_000.0;
        let w1_reset = w1_start + week;
        let w2_start = w1_reset;
        let w2_reset = w2_start + week;
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        // Window 1 (before 7D Argon existed): both Neon and Argon belong to 7D.
        insert_turn(&conn, 1, 1, "antigravity-oauth", "gemini-4-neon", Some("acct"), 0, w1_start + HOUR_MS, 5.0 * MIN_MS);
        insert_turn(&conn, 2, 2, "antigravity-oauth", "gemini-4-argon-high", Some("acct"), 0, w1_start + 2.0 * HOUR_MS, 5.0 * MIN_MS);
        // Window 2 (7D Argon reported): only Neon belongs to 7D; Argon belongs to 7D Argon.
        insert_turn(&conn, 3, 1, "antigravity-oauth", "gemini-4-neon", Some("acct"), 0, w2_start + HOUR_MS, 5.0 * MIN_MS);
        insert_turn(&conn, 4, 2, "antigravity-oauth", "gemini-4-argon-high", Some("acct"), 0, w2_start + 2.0 * HOUR_MS, 5.0 * MIN_MS);
        record_quota_samples(
            &mut conn,
            &[
                sample_for("antigravity-oauth", "acct", "7D", w1_start + 3.0 * HOUR_MS, 10.0, w1_reset),
                sample_for("antigravity-oauth", "acct", "7D", w2_start + 3.0 * HOUR_MS, 10.0, w2_reset),
                sample_for("antigravity-oauth", "acct", "7D Argon", w2_start + 3.0 * HOUR_MS, 5.0, w2_reset),
            ],
        )
        .unwrap();
        let now = (w2_start + 4.0 * HOUR_MS) as i64;

        let windows = read_quota_windows(
            &conn,
            &QuotaWindowsQuery { provider: "antigravity-oauth".into(), account: "acct".into(), label: "7D".into(), ..QuotaWindowsQuery::default() },
            now,
        )
        .unwrap();
        let rows = windows["windows"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{windows}");
        // Newest first: rows[0] is w2 (Argon excluded), rows[1] is w1 (Argon included).
        assert_eq!(rows[0]["turns"].as_f64(), Some(1.0), "w2 excludes Argon: {windows}");
        assert_eq!(rows[1]["turns"].as_f64(), Some(2.0), "w1 predates 7D Argon so keeps Argon: {windows}");

        let w1_key = rows[1]["key"].as_str().unwrap().to_owned();
        let w1_history = read_quota_history(
            &conn,
            &QuotaHistoryQuery {
                provider: "antigravity-oauth".into(),
                account: "acct".into(),
                label: "7D".into(),
                anchor: Some(w1_key),
                ..QuotaHistoryQuery::default()
            },
            now,
        )
        .unwrap();
        let mut w1_models: Vec<&str> = w1_history["models"].as_array().unwrap().iter().filter_map(|m| m["model"].as_str()).collect();
        w1_models.sort_unstable();
        assert_eq!(w1_models, vec!["gemini-4-argon-high", "gemini-4-neon"], "{w1_history}");

        let w2_history = read_quota_history(
            &conn,
            &QuotaHistoryQuery { provider: "antigravity-oauth".into(), account: "acct".into(), label: "7D".into(), ..QuotaHistoryQuery::default() },
            now,
        )
        .unwrap();
        let w2_models: Vec<&str> = w2_history["models"].as_array().unwrap().iter().filter_map(|m| m["model"].as_str()).collect();
        assert_eq!(w2_models, vec!["gemini-4-neon"], "{w2_history}");
    }

    #[test]
    fn argon_excluded_windows_respects_inclusive_overlap_boundaries() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::schema::create(&mut conn).unwrap();
        let reset = 100_000.0;
        // One `7D Argon` row spanning `[ts = 2_000, seen_until = 5_000]` for `(antigravity-oauth, acct)`,
        // plus an overlapping row for a different account that must not leak across accounts.
        record_quota_samples(
            &mut conn,
            &[
                sample_for("antigravity-oauth", "acct", "7D Argon", 2_000.0, 5.0, reset),
                sample_for("antigravity-oauth", "acct", "7D Argon", 5_000.0, 5.0, reset),
                sample_for("antigravity-oauth", "other", "7D Argon", 100.0, 5.0, reset),
                sample_for("antigravity-oauth", "other", "7D Argon", 9_900.0, 5.0, reset),
            ],
        )
        .unwrap();

        let window = |start: f64, end: f64, first_ts: f64, last_at: f64| Instance {
            start_ms: start,
            end_ms: end,
            last_at,
            rows: vec![Row { ts: first_ts, until: last_at, used_pct: 10.0, reset_at: Some(reset), rolling: false }],
            ..Instance::default()
        };
        let empty = Instance { start_ms: 99.0, end_ms: 199.0, last_at: 3_000.0, rows: Vec::new(), ..Instance::default() };

        let cases = [
            window(1.0, 10.0, 500.0, 1_999.0),   // strictly before (`argon.ts == last_at + 1`): excluded = false
            window(2.0, 20.0, 500.0, 2_000.0),   // touching right (`argon.ts == last_at`): excluded = true
            window(3.0, 30.0, 1_000.0, 3_000.0), // overlapping left edge: excluded = true
            window(4.0, 40.0, 2_500.0, 4_500.0), // contained inside Argon span: excluded = true
            window(5.0, 50.0, 4_000.0, 6_000.0), // overlapping right edge: excluded = true
            window(6.0, 60.0, 5_000.0, 7_000.0), // touching left (`argon.seen_until == first.ts`): excluded = true
            window(7.0, 70.0, 5_001.0, 7_000.0), // strictly after (`argon.seen_until == first.ts - 1`): excluded = false
            empty,                               // empty rows: excluded = false
        ];
        let refs: Vec<&Instance> = cases.iter().collect();
        let sel = Selection { provider: "antigravity-oauth".into(), account: "acct".into(), label: "7D".into() };
        assert_eq!(argon_excluded_windows(&conn, &sel, &refs).unwrap(), vec![(2.0, 20.0), (3.0, 30.0), (4.0, 40.0), (5.0, 50.0), (6.0, 60.0)]);

        // Non-Gemini label and non-Antigravity provider do not exclude.
        let claude = Selection { provider: "antigravity-oauth".into(), account: "acct".into(), label: "7D Claude/GPT".into() };
        assert!(argon_excluded_windows(&conn, &claude, &refs).unwrap().is_empty());
        let other_provider = Selection { provider: "anthropic-oauth".into(), account: "acct".into(), label: "7D".into() };
        assert!(argon_excluded_windows(&conn, &other_provider, &refs).unwrap().is_empty());

        // Production schema enforces `seen_until INTEGER NOT NULL`.
        assert!(
            conn.execute(
                "INSERT INTO quota_samples(provider,account,label,ts,seen_until,used_pct,reset_at,rolling) VALUES ('antigravity-oauth','acct','7D Argon',8000,NULL,5.0,NULL,0)",
                [],
            )
            .is_err()
        );

        // Even against a nullable table, a NULL `seen_until` does not match or error.
        let nullable = Connection::open_in_memory().unwrap();
        nullable
            .execute_batch(
                "CREATE TABLE quota_samples (provider TEXT, account TEXT, label TEXT, ts INTEGER, seen_until INTEGER, used_pct REAL, reset_at INTEGER, rolling INTEGER);
                 INSERT INTO quota_samples VALUES ('antigravity-oauth','acct','7D Argon',2000,NULL,5.0,NULL,0);",
            )
            .unwrap();
        assert!(argon_excluded_windows(&nullable, &sel, &refs).unwrap().is_empty());
    }
}
