//! What a percent of a plan's limit was worth on each day, over all the accounts of the plan.

use std::collections::HashSet;

use super::*;
use crate::quota_estimate::day_value;

const DAY: f64 = 24.0 * HOUR;
const FABLE_PROVIDER: &str = "anthropic-oauth";
/// The limit a Claude plan has for Fable beside the shared one. Mythos moved it as well.
pub const FABLE_LABEL: &str = "7D Fable";
const FABLE_MODELS: [&str; 2] = ["fable", "mythos"];
/// Fable's use counts in the shared limit too, of which its own, when full, is this much.
const FABLE_PART: f64 = 0.5;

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

/// Dollars at list prices per percent of a limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worth {
    /// By all models but Claude's Fable, which uses its plan's limit much faster.
    pub usd: Option<f64>,
    /// By Fable alone, where it has a limit of its own, on a day it was used.
    pub fable_usd: Option<f64>,
}

/// Points a meter moved by over (from_ms, to_ms].
struct Move {
    from_ms: f64,
    to_ms: f64,
    points: f64,
}

impl Move {
    fn points_in(&self, from_ms: f64, to_ms: f64) -> f64 {
        if self.to_ms <= self.from_ms {
            return if self.to_ms > from_ms && self.to_ms <= to_ms { self.points } else { 0.0 };
        }
        self.points * max(0.0, min(self.to_ms, to_ms) - max(self.from_ms, from_ms)) / (self.to_ms - self.from_ms)
    }
}

fn is_fable(event: &Event) -> bool {
    names_model(&SpeedTier::split_key(&event.model).0.to_lowercase(), &FABLE_MODELS)
}

/// Whether the rise led to the first reading ever of its account, in a window open for longer than [`MEASURED_GAP_MS`] by
/// then: most of it is use from before the account was in the app, whatever ran since.
fn before_first_reading(window: usize, instance: &Instance, rise: &Interval) -> bool {
    let first = instance.rows[0];
    window == 0 && first.used_pct > 0.0 && first.ts - instance.start_ms > MEASURED_GAP_MS && rise.from_ms == instance.start_ms
}

/// Whether the rise is all Mixdog's, priced and at standard speed.
fn is_telling(window: usize, instance: &Instance, rise: &Interval) -> bool {
    is_value_evidence(rise) && rise.standard && !before_first_reading(window, instance, rise)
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

/// Where a rise's points came from: from each of its records as much as it weighs, else over all of its time.
fn moves_of<'a>(rise: &'a Interval, events: &'a [Event]) -> impl Iterator<Item = Move> + 'a {
    let weigh = |record: usize| events[record].fraction_in(rise.from_ms, rise.to_ms) * events[record].weight(rise.weight);
    let records = covering_records(rise, events);
    let total: f64 = records.iter().map(|&record| weigh(record)).sum();
    let whole = (total <= 0.0).then_some(Move { from_ms: rise.from_ms, to_ms: rise.to_ms, points: rise.points });
    let by_record = records.into_iter().filter(move |_| total > 0.0).map(move |record| {
        let (from_ms, to_ms) = events[record].run_in(rise.from_ms, rise.to_ms);
        Move { from_ms, to_ms, points: rise.points * weigh(record) / total }
    });
    by_record.chain(whole)
}

/// The readings of `meter` from `from_ms` on, when a window of the shared limit opened, up to `to_ms`, when the next one did, as rises
/// above where it stood then: a limit that is reset or raised within the week moves both at once, this one maybe by too little to open
/// a window of its own. None where it did not move.
fn meter_within(meter: &Instance, from_ms: f64, to_ms: f64) -> Option<Instance> {
    let start_ms = max(meter.start_ms, from_ms);
    let begun = meter.rows.partition_point(|row| row.ts <= start_ms);
    let stood = begun.checked_sub(1).map_or(0.0, |last| meter.rows[last].used_pct);
    let rows = meter.rows[begun..].iter().take_while(|row| row.ts < to_ms);
    let rows: Vec<Row> = rows.map(|row| Row { used_pct: row.used_pct - stood, ..*row }).collect();
    (!rows.is_empty()).then(|| Instance { rows, start_ms, rolling: meter.rolling, jitter: meter.jitter, ..Instance::default() })
}

/// The worth on each of `days`, over all accounts, by the evidence `searched` for it; none where too little is known.
fn worth(mut rises: Vec<Evidence>, searched: &[Vec<f64>], days: &[(f64, f64)]) -> Vec<Option<f64>> {
    rises.sort_by(|a, b| b.to_ms.total_cmp(&a.to_ms));
    let value_on = |(day, &(from_ms, to_ms)): (usize, &(f64, f64))| {
        let known: Vec<&Evidence> = rises.iter().filter(|rise| rise.to_ms < to_ms && rise.opened_ms >= searched[rise.account][day]).collect();
        let days_before = |rise: &Evidence| max(0.0, ((from_ms - rise.to_ms) / DAY).ceil());
        let by_day = known.chunk_by(|a, b| days_before(a) == days_before(b)).filter_map(|rises| {
            let (cost, points) = rises.iter().fold((0.0, 0.0), |(cost, points), rise| (cost + rise.cost_usd, points + rise.points));
            let records: HashSet<_> = rises.iter().flat_map(|rise| rise.records.iter().map(|record| (rise.account, *record))).collect();
            (cost > 0.0 && points > 0.0 && !records.is_empty()).then_some((cost, points, records))
        });
        day_value(by_day).filter(|value| value.samples >= MIN_VALUE_SAMPLES).map(|value| value.cost_per_percent)
    };
    days.iter().enumerate().map(value_on).collect()
}

/// What a percent of the limit was worth on each of `days`, UTC days as [from, to) in ms, for a plan the `accounts` share,
/// each named with its limit.
///
/// It rests on the rises that are all Mixdog's, priced and at standard speed, each counted on the day it ended;
/// [`day_value`] weighs the days. A window's records are read once, however many days rest on it, and one window at a
/// time, as a month of them is large.
///
/// Fable's own meter tells its part of each rise of the shared one, in the same windows: none is read for it alone. The rest may
/// come out below nothing in a rise, as both read whole percents; over a day that evens out. A rise in which Fable ran and its meter
/// was not read tells nothing. An account that never had such a meter does not pay for Fable from the limit.
pub fn quota_values_by_day(
    conn: &Connection,
    accounts: &[Shared],
    meter_providers: &BTreeMap<String, Vec<String>>,
    days: &[(i64, i64)],
    now: i64,
) -> Result<Vec<Worth>> {
    let days: Vec<(f64, f64)> = days.iter().map(|&(from, to)| (from as f64, to as f64)).collect();
    let last_ms = days.iter().fold(f64::NEG_INFINITY, |last, day| max(last, day.1));
    let (mut rises, mut fable_rises): (Vec<Evidence>, Vec<Evidence>) = (Vec::new(), Vec::new());
    // By account and day.
    let mut searched: Vec<Vec<f64>> = Vec::new();
    for (account, Shared { limit: selection, others }) in accounts.iter().enumerate() {
        let providers = providers_for_meter(selection, meter_providers);
        let others: Vec<(&Selection, Vec<String>)> = others.iter().map(|other| (other, providers_for_meter(other, meter_providers))).collect();
        let instances_of =
            |label: &str| -> Result<Vec<Instance>> { Ok(quota_instances(&read_shared_rows(conn, selection, &others, label)?, label, Some(now as f64))) };
        let instances = instances_of(&selection.label)?;
        let splits = selection.provider == FABLE_PROVIDER;
        let fable_meter = if splits { instances_of(FABLE_LABEL)? } else { Vec::new() };
        let by_credits = splits && fable_meter.is_empty();
        let listed: Vec<usize> = (0..instances.len()).filter(|&i| !instances[i].idle).collect();
        let from: Vec<f64> = days.iter().map(|&day| searched_from(&instances, &listed, day)).collect();
        let first_ms = from.iter().copied().fold(f64::INFINITY, min);
        searched.push(from);
        for (place, &window) in listed.iter().enumerate() {
            let instance = &instances[window];
            let opened_ms = instance.start_ms;
            if opened_ms < first_ms || opened_ms >= last_ms {
                continue;
            }
            let span = (opened_ms, instance.end_ms);
            let counts = |event: &Event| !(by_credits && is_fable(event));
            let (events, finer) = read_records_and_finer_rises(conn, (selection, &providers), &others, &[instance], span, now as f64, counts)?;
            let fable_events: Vec<Event> = events.iter().filter(|event| splits && is_fable(event)).cloned().collect();
            let next_ms = listed.get(place + 1).map_or(f64::INFINITY, |&next| instances[next].start_ms);
            let mut fable_moves: Vec<Move> = Vec::new();
            for (own, meter) in fable_meter.iter().enumerate().filter(|(_, meter)| !meter.idle) {
                let Some(meter) = meter_within(meter, opened_ms, next_ms) else { continue };
                for rise in window_intervals(&meter, &fable_events, &[]) {
                    if is_telling(own, &meter, &rise) {
                        let records = covering_records(&rise, &fable_events).into_iter().map(|record| (window, record)).collect();
                        let (to_ms, points, cost_usd) = (rise.to_ms, rise.points, rise.cost_usd);
                        fable_rises.push(Evidence { account, opened_ms, to_ms, points, cost_usd, records });
                    }
                    fable_moves.extend(moves_of(&rise, &fable_events));
                }
            }
            let fable_read =
                fable_meter.iter().flat_map(|meter| &meter.rows).filter(|row| row.ts < next_ms).fold(f64::NEG_INFINITY, |last, row| max(last, row.until));
            for rise in window_intervals(instance, &events, &finer).iter().filter(|rise| is_telling(window, instance, rise)) {
                let (from_ms, to_ms) = (rise.from_ms, rise.to_ms);
                let (fable, records): (Vec<usize>, Vec<usize>) =
                    covering_records(rise, &events).into_iter().partition(|&record| splits && is_fable(&events[record]));
                if !fable.is_empty() && fable_read < to_ms {
                    continue;
                }
                let fable_points: f64 = fable_moves.iter().map(|moved| moved.points_in(from_ms, to_ms)).sum();
                let fable_usd: f64 = fable.iter().map(|&record| events[record].fraction_in(from_ms, to_ms) * events[record].cost_usd).sum();
                rises.push(Evidence {
                    account,
                    opened_ms,
                    to_ms,
                    points: rise.points - FABLE_PART * fable_points,
                    cost_usd: rise.cost_usd - fable_usd,
                    records: records.into_iter().map(|record| (window, record)).collect(),
                });
            }
        }
    }
    let used = |&(from_ms, to_ms): &(f64, f64)| fable_rises.iter().any(|rise| rise.to_ms >= from_ms && rise.to_ms < to_ms);
    // A plan is used on while Fable is not, and its limits may change meanwhile: an old figure of Fable's would say they did not.
    let used: Vec<bool> = days.iter().map(used).collect();
    let fable = worth(fable_rises, &searched, &days).into_iter().zip(used).map(|(usd, used)| usd.filter(|_| used).map(|usd| usd / FABLE_PART));
    Ok(worth(rises, &searched, &days).into_iter().zip(fable).map(|(usd, fable_usd)| Worth { usd, fable_usd }).collect())
}
