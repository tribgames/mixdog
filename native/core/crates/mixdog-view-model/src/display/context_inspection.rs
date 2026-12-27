use std::cmp::Ordering;

use mixdog_js::json_number;
use serde_json::Map;
use serde_json::Value;

/// `contextShares(weights, total)`: `total` split by the weights into whole numbers that add up to it (the largest
/// remainders take the units the floors leave), so no category is counted twice.
pub fn context_shares(weights: &[f64], total: f64) -> Vec<f64> {
    let sum: f64 = weights.iter().sum();
    if sum == 0.0 || sum.is_nan() {
        return vec![0.0; weights.len()];
    }
    let exact: Vec<f64> = weights.iter().map(|weight| weight / sum * total).collect();
    let mut shares: Vec<f64> = exact.iter().map(|value| value.floor()).collect();
    let mut remaining = total - shares.iter().sum::<f64>();
    let mut order: Vec<usize> = (0..exact.len()).collect();
    order.sort_by(|&a, &b| (exact[b] - shares[b] - (exact[a] - shares[a])).partial_cmp(&0.0).unwrap_or(Ordering::Equal));
    for index in order {
        let before = remaining;
        remaining -= 1.0;
        if before <= 0.0 {
            break;
        }
        shares[index] += 1.0;
    }
    shares
}

/// A category's key with the tokens it holds, as `buildContextMap` takes it.
#[derive(Clone, Debug, PartialEq)]
pub struct CategoryTokens {
    pub key: String,
    pub tokens: f64,
}

/// The options of `buildContextMap`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContextMapOptions {
    pub window_tokens: f64,
    pub cells: f64,
    pub fit: bool,
}

impl Default for ContextMapOptions {
    fn default() -> Self {
        Self { window_tokens: 0.0, cells: 128.0, fit: false }
    }
}

/// What `buildContextMap` returns.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextMap {
    /// One key per cell of the map, in category order, the free window last.
    pub cells: Vec<String>,
    pub block_tokens: f64,
    pub scale_tokens: f64,
    pub occupied: f64,
    pub overflow: bool,
}

impl ContextMap {
    /// The object Node builds.
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("cells".into(), Value::Array(self.cells.iter().cloned().map(Value::String).collect()));
        map.insert("blockTokens".into(), json_number(self.block_tokens));
        map.insert("scaleTokens".into(), json_number(self.scale_tokens));
        map.insert("occupied".into(), json_number(self.occupied));
        map.insert("overflow".into(), Value::Bool(self.overflow));
        Value::Object(map)
    }
}

/// `buildContextMap(categories, { windowTokens, cells, fit })`: what the context holds and what is still open. The
/// auto-compact buffer is headroom policy, not content, and reading it as a third kind of occupancy only crowded the
/// picture; the window it reserves is already the window this map measures.
pub fn build_context_map(categories: &[CategoryTokens], options: ContextMapOptions) -> ContextMap {
    let occupied: f64 = categories.iter().map(|category| category.tokens).sum();
    let window = options.window_tokens.max(0.0);
    let free = (window - occupied).max(0.0);
    let mut segments: Vec<(&str, f64)> = categories.iter().map(|category| (category.key.as_str(), category.tokens)).collect();
    segments.push(("free", if options.fit { 0.0 } else { free }));
    let scale_tokens: f64 = segments.iter().map(|(_, tokens)| tokens).sum();
    let weights: Vec<f64> = segments.iter().map(|(_, tokens)| *tokens).collect();
    let counts = context_shares(&weights, options.cells);
    let cells = if scale_tokens != 0.0 && !scale_tokens.is_nan() {
        segments.iter().zip(&counts).flat_map(|((key, _), count)| std::iter::repeat_n((*key).to_owned(), *count as usize)).collect()
    } else {
        Vec::new()
    };
    ContextMap { cells, block_tokens: scale_tokens / options.cells, scale_tokens, occupied, overflow: window > 0.0 && occupied > window }
}
