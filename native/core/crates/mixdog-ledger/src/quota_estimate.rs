//! What a quota point is worth in dollars, from the meter rises the records cover.

use std::collections::HashSet;
use std::hash::Hash;

/// Distinct records a value must rest on before it is shown in dollars.
pub(crate) const MIN_VALUE_SAMPLES: usize = 10;
/// Points a window's value must rest on. The meter reads whole percents, so a rise over this many is off by about one
/// point in twenty: 5 %.
const MIN_VALUE_POINTS: f64 = 20.0;

/// What a meter rise is weighed by when the records behind it are split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Turns,
    CostUsd,
    Tokens,
}

/// One meter rise of one window with the records behind it. Its points are Mixdog's, outside use (`external`) and
/// unattributed; a rise no record covers has no Mixdog part.
#[derive(Clone, Debug)]
pub struct Interval {
    pub from_ms: f64,
    pub to_ms: f64,
    pub points: f64,
    pub cost_usd: f64,
    pub start: usize,
    pub end: usize,
    pub weight: Weight,
    pub total: f64,
    /// Points of the rise that came from outside Mixdog.
    pub external: f64,
    /// Points the readings cannot assign to Mixdog or to outside use: a move across an unmeasured gap, or within the
    /// meter's own jitter band.
    pub unattributed: f64,
    pub priced: bool,
    /// No record behind it ran at a paid speed, which a limit may charge at another multiple than the API does.
    pub standard: bool,
}

/// A fitted value: dollars per quota point.
#[derive(Clone, Debug)]
pub struct Estimate {
    pub cost_per_percent: f64,
    pub samples: usize,
}

/// A rise whose points are all Mixdog's and whose records are all priced.
pub fn is_value_evidence(row: &Interval) -> bool {
    row.priced
        && row.total > 0.0
        && row.external == 0.0
        && row.unattributed == 0.0
        && row.cost_usd.is_finite()
        && row.cost_usd > 0.0
        && row.points.is_finite()
        && row.points > 0.0
}

/// Dollars per point: the cost of the window's `own` covered priced rises over the points they moved. While those hold
/// fewer than [`MIN_VALUE_POINTS`] or [`MIN_VALUE_SAMPLES`], the `earlier` rises (newest first) stand in for the missing
/// share only, so their weight falls to nothing as the window's own evidence becomes enough. `records` names the records
/// behind a rise; `samples` is how many distinct ones the value rests on.
pub(crate) fn quota_value(own: &[&Interval], earlier: &[&Interval], records: impl Fn(&Interval) -> Vec<usize>) -> Option<Estimate> {
    let mut seen: HashSet<usize> = own.iter().flat_map(|rise| records(rise)).collect();
    let (own_cost, own_points) = own.iter().fold((0.0, 0.0), |(cost, points), rise| (cost + rise.cost_usd, points + rise.points));
    let held = own_points.min(MIN_VALUE_POINTS * (seen.len() as f64 / MIN_VALUE_SAMPLES as f64).min(1.0));
    let missing = MIN_VALUE_POINTS - held;
    let (mut earlier_cost, mut earlier_points) = (0.0, 0.0);
    for rise in earlier {
        let short_of_records = seen.len() < MIN_VALUE_SAMPLES;
        if !short_of_records && earlier_points >= missing {
            break;
        }
        // The rises read only for their records still weigh no more than what is missing.
        let part = if short_of_records { 1.0 } else { ((missing - earlier_points) / rise.points).min(1.0) };
        earlier_cost += part * rise.cost_usd;
        earlier_points += part * rise.points;
        seen.extend(records(rise));
        if part < 1.0 {
            break;
        }
    }
    let filled = earlier_points.min(missing);
    let share = |cost: f64, points: f64, weight: f64| if points > 0.0 { cost * weight / points } else { 0.0 };
    let cost = share(own_cost, own_points, held) + share(earlier_cost, earlier_points, filled);
    (held + filled > 0.0).then_some(Estimate { cost_per_percent: cost / (held + filled), samples: seen.len() })
}

/// Dollars per point on a day: the median of what a point was worth on that day and on the days before it, each weighted by
/// the points it moved. `days` are (cost, points, records), the day itself first, then backwards; each weighs no more than
/// is still missing of [`MIN_VALUE_POINTS`], and no more than its share of [`MIN_VALUE_SAMPLES`] bears out. A median, as use
/// from outside that no reading tells apart makes a day of little use look cheap, which would pull a sum down.
pub(crate) fn day_value<R: Eq + Hash>(days: impl Iterator<Item = (f64, f64, HashSet<R>)>) -> Option<Estimate> {
    let mut missing = MIN_VALUE_POINTS;
    let mut seen: HashSet<R> = HashSet::new();
    let mut weighed: Vec<(f64, f64)> = Vec::new();
    for (cost, points, records) in days {
        let weight = points.min(MIN_VALUE_POINTS * records.len() as f64 / MIN_VALUE_SAMPLES as f64).min(missing);
        weighed.push((cost / points, weight));
        seen.extend(records);
        missing -= weight;
        if missing <= 0.0 {
            break;
        }
    }
    weighed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = weighed.iter().map(|(_, weight)| weight).sum::<f64>() / 2.0;
    let mut below = 0.0;
    let middle = weighed.iter().position(|(_, weight)| {
        below += weight;
        below >= half
    })?;
    // Where the days part evenly, midway between the two in the middle.
    let upper = if below == half { weighed.get(middle + 1).unwrap_or(&weighed[middle]) } else { &weighed[middle] };
    Some(Estimate { cost_per_percent: (weighed[middle].0 + upper.0) / 2.0, samples: seen.len() })
}
