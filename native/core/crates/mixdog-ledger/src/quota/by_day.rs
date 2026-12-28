//! What a percent of a plan's limit was worth on each day, over all the accounts of the plan.

use super::*;
use crate::quota_estimate::day_value;

const DAY: f64 = 24.0 * HOUR;

/// A rise that tells what the plan is worth.
struct Evidence {
    account: usize,
    /// When the window it is in opened.
    opened_ms: f64,
    to_ms: f64,
    points: f64,
    cost_usd: f64,
    /// The records behind it, by window and place in the window.
    records: Vec<(usize, usize)>,
}

/// The limit of an account, and the same limit under the other sign-ins of that account: their readings are of it and their requests
/// use it as well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shared {
    pub limit: Selection,
    pub others: Vec<Selection>,
}

/// Whether the rise led to the first reading ever of its account, in a window open for longer than [`MEASURED_GAP_MS`] by
/// then: most of it is use from before the account was in the app, whatever ran since.
fn before_first_reading(window: usize, instance: &Instance, rise: &Interval) -> bool {
    let first = instance.rows[0];
    window == 0 && first.used_pct > 0.0 && first.ts - instance.start_ms > MEASURED_GAP_MS && rise.from_ms == instance.start_ms
}

/// Where the evidence for `day` may begin: with the window open as the day began and those just before it
/// ([`earlier_windows`]); nowhere for an account not used by then.
fn searched_from(all: &[Instance], listed: &[usize], (from_ms, to_ms): (f64, f64)) -> f64 {
    let begun = &listed[..listed.partition_point(|&index| all[index].start_ms < to_ms)];
    let Some(&own) = begun.iter().find(|&&index| all[index].end_ms > from_ms).or(begun.last()) else {
        return f64::INFINITY;
    };
    all[earlier_windows(all, listed, own).first().copied().unwrap_or(own)].start_ms
}

/// Dollars at list prices per percent of the limit on each of `days`, UTC days as [from, to) in ms, for a plan the
/// `accounts` share, each named with its limit; none where too little is known.
///
/// It rests on the rises that are all Mixdog's, priced and at standard speed, each counted on the day it ended;
/// [`day_value`] weighs the days. A window's records are read once, however many days rest on it, and one window at a
/// time, as a month of them is large.
pub fn quota_values_by_day(
    conn: &Connection,
    accounts: &[Shared],
    meter_providers: &BTreeMap<String, Vec<String>>,
    days: &[(i64, i64)],
    now: i64,
) -> Result<Vec<Option<f64>>> {
    let days: Vec<(f64, f64)> = days.iter().map(|&(from, to)| (from as f64, to as f64)).collect();
    let last_ms = days.iter().fold(f64::NEG_INFINITY, |last, day| max(last, day.1));
    let mut evidence: Vec<Evidence> = Vec::new();
    // By account and day.
    let mut searched: Vec<Vec<f64>> = Vec::new();
    for (account, Shared { limit: selection, others }) in accounts.iter().enumerate() {
        let providers = providers_for_meter(selection, meter_providers);
        let others: Vec<(&Selection, Vec<String>)> = others.iter().map(|other| (other, providers_for_meter(other, meter_providers))).collect();
        let instances = quota_instances(&read_shared_rows(conn, selection, &others, &selection.label)?, &selection.label, Some(now as f64));
        let listed: Vec<usize> = (0..instances.len()).filter(|&i| !instances[i].idle).collect();
        let from: Vec<f64> = days.iter().map(|&day| searched_from(&instances, &listed, day)).collect();
        let first_ms = from.iter().copied().fold(f64::INFINITY, min);
        searched.push(from);
        for (window, instance) in instances.iter().enumerate() {
            if instance.idle || instance.start_ms < first_ms || instance.start_ms >= last_ms {
                continue;
            }
            let span = (instance.start_ms, instance.end_ms);
            let (events, finer) = read_records_and_finer_rises(conn, (selection, &providers), &others, &[instance], span, now as f64)?;
            let rises = window_intervals(instance, &events, &finer);
            let telling = rises.iter().filter(|rise| is_value_evidence(rise) && rise.standard && !before_first_reading(window, instance, rise));
            evidence.extend(telling.map(|rise| Evidence {
                account,
                opened_ms: instance.start_ms,
                to_ms: rise.to_ms,
                points: rise.points,
                cost_usd: rise.cost_usd,
                records: covering_records(rise, &events).into_iter().map(|record| (window, record)).collect(),
            }));
        }
    }
    evidence.sort_by(|a, b| b.to_ms.total_cmp(&a.to_ms));
    let value_on = |(day, &(from_ms, to_ms)): (usize, &(f64, f64))| {
        let known: Vec<&Evidence> = evidence.iter().filter(|rise| rise.to_ms < to_ms && rise.opened_ms >= searched[rise.account][day]).collect();
        let days_before = |rise: &Evidence| max(0.0, ((from_ms - rise.to_ms) / DAY).ceil());
        let by_day = known.chunk_by(|a, b| days_before(a) == days_before(b)).map(|rises| {
            let (cost, points) = rises.iter().fold((0.0, 0.0), |(cost, points), rise| (cost + rise.cost_usd, points + rise.points));
            (cost, points, rises.iter().flat_map(|rise| rise.records.iter().map(|record| (rise.account, *record))).collect())
        });
        day_value(by_day).filter(|value| value.samples >= MIN_VALUE_SAMPLES).map(|value| value.cost_per_percent)
    };
    Ok(days.iter().enumerate().map(value_on).collect())
}
