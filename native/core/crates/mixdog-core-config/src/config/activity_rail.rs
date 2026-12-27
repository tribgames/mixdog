//! The activity rail's two stored values. `desktop.activityRailPins` tells the visible ones of the eleven items a 1.5.9 client
//! knows (it drops the whole list over any other id) and carries the one revision; `desktop.activityRailLayout` tells every
//! item's section, place and visibility. Each write of either stores both. An older core writes the pins alone: the layout then
//! has an older revision, and the pins decide for their items while the layout keeps the rest.

use mixdog_core_api::CoreError;
use mixdog_protocol::ConfigWriteMode;
use mixdog_protocol::config::keys::DESKTOP_ACTIVITY_RAIL_LAYOUT;
use serde_json::Value;
use serde_json::json;

use super::ConfigError;
use super::Doc;
use super::desktop;
use super::get_in;
use super::remove_in;
use super::schema::ACTIVITY_RAIL_PIN_IDS;
use super::schema::DEFAULT_ACTIVITY_RAIL_PINS;
use super::set_in;

const PINS: &[&str] = &["desktop", "activityRailPins"];
const LAYOUT: &[&str] = &["desktop", "activityRailLayout"];
const DEFAULT_LOWER: &[&str] = &["usage", "statistics", "settings"];
/// Stands between the two sections where a layout is one list of places.
const DIVIDER: &str = "|";
/// A paired phone may write the layout, and ids of a later version are kept: both are bounded.
const MAX_ITEMS: usize = 64;
const MAX_ID_LEN: usize = 64;
const MAX_REVISION: u64 = (1 << 53) - 1;

#[derive(Debug, Clone, PartialEq)]
struct Layout {
    /// The upper section's items, the divider, the lower section's, hidden ones included.
    places: Vec<String>,
    hidden: Vec<String>,
}

fn at(list: &[String], id: &str) -> Option<usize> {
    list.iter().position(|known| known == id)
}

fn is_pin(id: &str) -> bool {
    ACTIVITY_RAIL_PIN_IDS.contains(&id)
}

fn ids<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    value.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter(|id| *id != DIVIDER)
}

impl Layout {
    /// A complete layout from any stored value: a repeated id counts once, a missing one takes its default place and visibility,
    /// and an id of a later version stays.
    fn read(stored: &Value) -> Self {
        let mut places: Vec<String> = Vec::new();
        for id in ids(stored, "upper").chain([DIVIDER]).chain(ids(stored, "lower")) {
            if at(&places, id).is_none() {
                places.push(id.to_owned());
            }
        }
        let mut hidden: Vec<String> = ids(stored, "hidden").filter(|id| at(&places, id).is_some()).map(str::to_owned).collect();
        for (lower, order) in [(false, ACTIVITY_RAIL_PIN_IDS), (true, DEFAULT_LOWER)] {
            for (index, id) in order.iter().enumerate() {
                if at(&places, id).is_some() {
                    continue;
                }
                let divider = at(&places, DIVIDER).expect("the divider is placed");
                let before = order[..index].iter().rev().find_map(|other| at(&places, other).filter(|place| (*place > divider) == lower));
                places.insert(before.map_or(if lower { divider + 1 } else { 0 }, |place| place + 1), (*id).to_owned());
                if !lower && !DEFAULT_ACTIVITY_RAIL_PINS.contains(id) {
                    hidden.push((*id).to_owned());
                }
            }
        }
        hidden.retain(|id| id != "settings");
        Self { places, hidden }
    }

    fn pins(&self) -> Vec<String> {
        self.places.iter().filter(|id| is_pin(id) && !self.hidden.contains(id)).cloned().collect()
    }

    /// The layout with the pins' items visible exactly as `pins` tells, in its order, and as few of them moved as that takes, each
    /// next to the pin it follows. `reconcileActivityRailLayout` (activity-rail-layout.ts) is the same rule for a client on an
    /// older core; both run `activity_rail_cases.json`.
    fn with_pins(&self, pins: &[String]) -> Self {
        let settled = self.settled(pins);
        let mut places: Vec<String> = self.places.iter().filter(|id| settled.contains(id) || !pins.contains(id)).cloned().collect();
        for (index, id) in pins.iter().enumerate().filter(|(_, id)| !settled.contains(id)) {
            let place = match index {
                0 => places.iter().position(|other| settled.contains(other)),
                _ => at(&places, &pins[index - 1]).map(|before| before + 1),
            };
            places.insert(place.expect("one pin is settled and the pin before is placed"), id.clone());
        }
        let hidden = places.iter().filter(|id| if is_pin(id) { !pins.contains(id) } else { self.hidden.contains(id) }).cloned().collect();
        Self { places, hidden }
    }

    /// The pins that keep their place: the heaviest run already in the pins' order, where one item that was visible outweighs any
    /// number of newly shown ones. Of two equal runs the later one, so an item moved up the single list goes to the upper section.
    fn settled(&self, pins: &[String]) -> Vec<String> {
        let mut runs: Vec<(usize, Vec<String>)> = Vec::new();
        for (index, id) in pins.iter().enumerate() {
            let mut best = (0, Vec::new());
            for (earlier, run) in runs.iter().enumerate().take(index) {
                if at(&self.places, &pins[earlier]) < at(&self.places, id) && run.0 > best.0 {
                    best = run.clone();
                }
            }
            best.0 += if self.hidden.contains(id) { 1 } else { pins.len() + 1 };
            best.1.push(id.clone());
            runs.push(best);
        }
        runs.into_iter().max_by_key(|run| run.0).map(|run| run.1).unwrap_or_default()
    }

    /// Same places and the same set of hidden items.
    fn same(&self, other: &Self) -> bool {
        self.places == other.places && self.hidden.len() == other.hidden.len() && self.hidden.iter().all(|id| other.hidden.contains(id))
    }
}

/// The rail as the document holds it: its revision (0 while none is stored) and the one layout its two values stand for. Pins that
/// cannot be read are no rail, whatever the layout says.
fn stored(doc: &Doc) -> (u64, Layout) {
    match desktop::activity_rail_pins(get_in(doc, PINS)) {
        Some(pins) => (pins.revision, Layout::read(get_in(doc, LAYOUT).unwrap_or(&Value::Null)).with_pins(&pins.pins)),
        None => (0, Layout::read(&Value::Null)),
    }
}

/// Stores both values under the next revision. The default pins are the revision alone, and a layout the pins already stand for is
/// not stored.
fn store(doc: &mut Doc, layout: &Layout, previous: u64, path: &str) -> Result<(), ConfigError> {
    let revision = previous + 1;
    if revision > MAX_REVISION {
        return Err(ConfigError::InvalidParams { path: path.to_owned(), expected: "Activity rail pin revision is exhausted.".into() });
    }
    let pins = layout.pins();
    let is_default = pins == DEFAULT_ACTIVITY_RAIL_PINS;
    set_in(doc, PINS, if is_default { json!({ "revision": revision }) } else { json!({ "pins": pins, "revision": revision }) });
    if layout.same(&Layout::read(&Value::Null).with_pins(&pins)) {
        remove_in(doc, LAYOUT);
    } else {
        let (upper, lower) = layout.places.split_at(at(&layout.places, DIVIDER).expect("the divider is placed"));
        set_in(doc, LAYOUT, json!({ "upper": upper, "lower": lower[1..], "hidden": layout.hidden, "revision": revision }));
    }
    Ok(())
}

/// `desktop.activityRailPins`, unconditional: an older client names no revision.
pub(super) fn write_pins(doc: &mut Doc, pins: &[String], mode: ConfigWriteMode, path: &str) -> Result<(), ConfigError> {
    let (revision, layout) = stored(doc);
    if mode == ConfigWriteMode::InitializeIfMissing && revision > 0 {
        return Ok(());
    }
    store(doc, &layout.with_pins(pins), revision, path)
}

/// `desktop.activityRailLayout`: the value names the revision it was made from, and one made from another than the stored is
/// refused whole, so its writer makes its change again on the current rail.
pub(super) fn write_layout(doc: &mut Doc, value: &Value) -> Result<(), ConfigError> {
    let (revision, _) = stored(doc);
    if value.get("revision").and_then(Value::as_u64) != Some(revision) {
        return Err(ConfigError::Rejected(CoreError::DomainError {
            domain: "config".into(),
            code: Some("ACTIVITY_RAIL_STALE".into()),
            message: Some("The activity rail changed meanwhile.".into()),
            detail: None,
        }));
    }
    store(doc, &Layout::read(value), revision, DESKTOP_ACTIVITY_RAIL_LAYOUT)
}

/// `{upper, lower, hidden, revision}`: every item this version knows is placed once and none is hidden that is not placed.
pub(super) fn accepts_layout(value: &Value) -> bool {
    let list = |key: &str| -> Option<Vec<&str>> {
        value.get(key)?.as_array()?.iter().map(|id| id.as_str().filter(|id| !id.is_empty() && id.len() <= MAX_ID_LEN && *id != DIVIDER)).collect()
    };
    let (Some(upper), Some(lower), Some(hidden)) = (list("upper"), list("lower"), list("hidden")) else { return false };
    let placed: std::collections::BTreeSet<&str> = upper.iter().chain(&lower).copied().collect();
    value.get("revision").is_some_and(Value::is_u64)
        && placed.len() == upper.len() + lower.len()
        && placed.len() <= MAX_ITEMS
        && ACTIVITY_RAIL_PIN_IDS.iter().chain(DEFAULT_LOWER).all(|id| placed.contains(id))
        && hidden.len() <= placed.len()
        && hidden.iter().all(|id| *id != "settings" && placed.contains(id))
}

#[cfg(test)]
#[path = "activity_rail_tests.rs"]
mod tests;
