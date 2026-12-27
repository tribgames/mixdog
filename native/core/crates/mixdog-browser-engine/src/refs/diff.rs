//! Semantic report comparison only (`diffSnapshotElements` of `snapshot-diff.ts`); never supplies identity for input recovery.

use std::collections::HashMap;
use std::collections::HashSet;

use mixdog_app_protocol_host::v2::browser_engine::BrowserSnapshotElement;

use super::ref_set::RefSet;
use super::ref_set::state_key;

/// An earlier element with no counterpart now, named so a reply can say what went away (a Start button, a spinner)
/// rather than only how many.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoneElement {
    pub role: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotDiff {
    pub changed: Vec<BrowserSnapshotElement>,
    /// The subset of `changed` the earlier observation never named at all. When that observation covered the whole page
    /// these are genuinely new; when it was capped or filtered they may be untouched elements it simply left out, which is
    /// why they are marked instead of merged into one "new" list.
    pub unseen: Vec<BrowserSnapshotElement>,
    pub unchanged: usize,
    pub gone: Vec<GoneElement>,
}

fn identity(role: &str, name: &str, href: &str) -> String {
    serde_json::json!([role, name, href]).to_string()
}

/// What changed in `elements` (the new observation) against the refs of the earlier observation `previous`.
pub fn snapshot_diff(previous: &RefSet, elements: &[BrowserSnapshotElement]) -> SnapshotDiff {
    let mut remaining: HashMap<String, usize> = HashMap::new();
    // Identities in the order the earlier observation first named them, with how many of each are still unmatched.
    let mut order: Vec<(String, String, String)> = Vec::new();
    let mut identities: HashMap<String, usize> = HashMap::new();
    let mut known: HashSet<String> = HashSet::new();
    for entry in previous.iter() {
        *remaining.entry(state_key(&entry.role, &entry.name, &entry.href, &entry.value, &entry.states)).or_default() += 1;
        let id = identity(&entry.role, &entry.name, &entry.href);
        if known.insert(id.clone()) {
            order.push((id.clone(), entry.role.clone(), entry.name.clone()));
        }
        *identities.entry(id).or_default() += 1;
    }
    let mut changed = Vec::new();
    let mut unseen = Vec::new();
    let mut unchanged = 0;
    for element in elements {
        let href = element.href.as_deref().unwrap_or_default();
        let value = element.value.as_deref().unwrap_or_default();
        let key = state_key(&element.role, &element.name, href, value, element.states.as_deref().unwrap_or_default());
        let id = identity(&element.role, &element.name, href);
        match remaining.get_mut(&key) {
            Some(left) if *left > 0 => {
                *left -= 1;
                unchanged += 1;
            }
            _ => {
                changed.push(element.clone());
                if !known.contains(&id) {
                    unseen.push(element.clone());
                }
            }
        }
        if let Some(count) = identities.get_mut(&id) {
            *count = count.saturating_sub(1);
        }
    }
    // A value or focus change is not a disappearance. Multiplicity still matters when controls have identical names;
    // these keys never authorize an action.
    let mut gone = Vec::new();
    for (id, role, name) in order {
        for _ in 0..identities.get(&id).copied().unwrap_or(0) {
            gone.push(GoneElement { role: role.clone(), name: name.clone() });
        }
    }
    SnapshotDiff { changed, unseen, unchanged, gone }
}
