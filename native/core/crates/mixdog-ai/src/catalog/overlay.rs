//! A narrowed catalog document (`model-catalog-projection.mjs`) as the metadata lookup reads it, held as compact JSON
//! text packed into one contiguous string arena instead of a tree of values or tens of thousands of small allocations.
//!
//! The lookup only ever reads a row by its key (a LiteLLM key, or a models.dev provider and model id), walks one provider's
//! rows, or lists the providers. Packing keys and compact row JSON into one flat arena with flat index tables keeps the
//! resident footprint near the raw projected text size and avoids fragmenting the system heap with ~35k small allocations
//! at boot. Rows keep their member order and numbers exactly (`preserve_order`, `float_roundtrip`), so a parsed row is the
//! value the document held.

use std::hash::Hasher;
use std::sync::LazyLock;

use serde_json::Map;
use serde_json::Value;

const EMPTY_SLOT: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    start: u32,
    len: u32,
}

impl Span {
    #[inline]
    fn slice(self, arena: &str) -> &str {
        let start = self.start as usize;
        &arena[start..start + self.len as usize]
    }
}

#[derive(Clone, Copy, Debug)]
struct ProviderIndex {
    name: Span,
    entries_start: u32,
    entries_len: u32,
    slots_start: u32,
    slots_len: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Overlay {
    /// All keys and compact projected JSON rows packed contiguously.
    arena: Box<str>,
    /// LiteLLM: `(key, row_json)` in document order.
    rows: Box<[(Span, Span)]>,
    /// Open-addressed hash table over `rows` (power-of-2 length, or empty).
    row_slots: Box<[u32]>,
    /// models.dev: providers in document order.
    providers: Box<[ProviderIndex]>,
    /// Open-addressed hash table over `providers` (power-of-2 length, or empty).
    provider_slots: Box<[u32]>,
    /// models.dev: all `(model_id, row_json)` entries packed across providers.
    model_entries: Box<[(Span, Span)]>,
    /// models.dev: all per-provider open-addressed hash slots packed contiguously.
    model_slots: Box<[u32]>,
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn slots_len_for(entries: usize) -> usize {
    if entries == 0 {
        return 0;
    }
    ((entries * 10) / 7 + 1).next_power_of_two().max(4)
}

fn build_slots(arena: &str, count: usize, key_at: impl Fn(usize) -> Span) -> Vec<u32> {
    let len = slots_len_for(count);
    let mut slots = vec![EMPTY_SLOT; len];
    if len == 0 {
        return slots;
    }
    let mask = len - 1;
    for idx in 0..count {
        let key = key_at(idx).slice(arena);
        let mut slot = (fnv1a(key.as_bytes()) as usize) & mask;
        while slots[slot] != EMPTY_SLOT {
            slot = (slot + 1) & mask;
        }
        slots[slot] = idx as u32;
    }
    slots
}

fn lookup_slot(arena: &str, slots: &[u32], key: &str, key_at: impl Fn(usize) -> Span) -> Option<usize> {
    if slots.is_empty() {
        return None;
    }
    let mask = slots.len() - 1;
    let mut slot = (fnv1a(key.as_bytes()) as usize) & mask;
    loop {
        let entry = slots[slot];
        if entry == EMPTY_SLOT {
            return None;
        }
        let idx = entry as usize;
        if key_at(idx).slice(arena) == key {
            return Some(idx);
        }
        slot = (slot + 1) & mask;
    }
}

/// Reusable arena and JSON serialization buffer used while streaming a catalog document into an [`Overlay`].
#[derive(Default)]
pub(crate) struct ArenaBuilder {
    arena: String,
    scratch: Vec<u8>,
}

impl ArenaBuilder {
    pub(crate) fn push_str(&mut self, text: &str) -> Span {
        let start = u32::try_from(self.arena.len()).expect("catalog overlay exceeds 4 GiB");
        let len = u32::try_from(text.len()).expect("catalog entry exceeds 4 GiB");
        self.arena.push_str(text);
        Span { start, len }
    }

    pub(crate) fn push_json(&mut self, row: &Value) -> Span {
        self.scratch.clear();
        serde_json::to_writer(&mut self.scratch, row).expect("Value always serializes to JSON");
        let text = std::str::from_utf8(&self.scratch).expect("serde_json emits valid UTF-8");
        let start = u32::try_from(self.arena.len()).expect("catalog overlay exceeds 4 GiB");
        let len = u32::try_from(text.len()).expect("catalog entry exceeds 4 GiB");
        self.arena.push_str(text);
        Span { start, len }
    }

    pub(crate) fn slice(&self, span: Span) -> &str {
        span.slice(&self.arena)
    }

    pub(crate) fn finish_litellm(self, rows: Vec<(Span, Span)>) -> Overlay {
        let arena = self.arena.into_boxed_str();
        let row_slots = build_slots(&arena, rows.len(), |i| rows[i].0).into_boxed_slice();
        Overlay {
            arena,
            rows: rows.into_boxed_slice(),
            row_slots,
            providers: Box::new([]),
            provider_slots: Box::new([]),
            model_entries: Box::new([]),
            model_slots: Box::new([]),
        }
    }

    pub(crate) fn finish_models_dev(self, raw_providers: Vec<(Span, Vec<(Span, Span)>)>) -> Overlay {
        let arena = self.arena.into_boxed_str();
        let total_models: usize = raw_providers.iter().map(|(_, m)| m.len()).sum();
        let total_slots: usize = raw_providers.iter().map(|(_, m)| slots_len_for(m.len())).sum();
        let mut providers = Vec::with_capacity(raw_providers.len());
        let mut model_entries = Vec::with_capacity(total_models);
        let mut model_slots = Vec::with_capacity(total_slots);
        for (name, models) in raw_providers {
            let entries_start = model_entries.len() as u32;
            let entries_len = models.len() as u32;
            let slots_start = model_slots.len() as u32;
            let slots = build_slots(&arena, models.len(), |i| models[i].0);
            let slots_len = slots.len() as u32;
            model_entries.extend(models);
            model_slots.extend(slots);
            providers.push(ProviderIndex { name, entries_start, entries_len, slots_start, slots_len });
        }
        let provider_slots = build_slots(&arena, providers.len(), |i| providers[i].name).into_boxed_slice();
        Overlay {
            arena,
            rows: Box::new([]),
            row_slots: Box::new([]),
            providers: providers.into_boxed_slice(),
            provider_slots,
            model_entries: model_entries.into_boxed_slice(),
            model_slots: model_slots.into_boxed_slice(),
        }
    }
}

/// First-appearance ordered map keyed by arena [`Span`]s during streaming parse: a repeated key keeps its first place
/// and replaces its value with the latest (matching `serde_json::Value` object semantics) without allocating per-key `String`s.
pub(crate) struct PlacedSpans<V> {
    entries: Vec<(Span, Option<V>)>,
    slots: Vec<u32>,
}

impl<V> Default for PlacedSpans<V> {
    fn default() -> Self {
        Self { entries: Vec::new(), slots: Vec::new() }
    }
}

impl<V> PlacedSpans<V> {
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn insert(&mut self, builder: &mut ArenaBuilder, key: &str, value: Option<V>) {
        if let Some(idx) = lookup_slot(&builder.arena, &self.slots, key, |i| self.entries[i].0) {
            self.entries[idx].1 = value;
            return;
        }
        let key_span = builder.push_str(key);
        let idx = self.entries.len();
        self.entries.push((key_span, value));
        if self.slots.is_empty() || (self.entries.len() * 10) > (self.slots.len() * 7) {
            let new_len = slots_len_for(self.entries.len());
            self.slots = vec![EMPTY_SLOT; new_len];
            let mask = new_len - 1;
            for i in 0..self.entries.len() {
                let k = self.entries[i].0.slice(&builder.arena);
                let mut slot = (fnv1a(k.as_bytes()) as usize) & mask;
                while self.slots[slot] != EMPTY_SLOT {
                    slot = (slot + 1) & mask;
                }
                self.slots[slot] = i as u32;
            }
        } else {
            let mask = self.slots.len() - 1;
            let mut slot = (fnv1a(key.as_bytes()) as usize) & mask;
            while self.slots[slot] != EMPTY_SLOT {
                slot = (slot + 1) & mask;
            }
            self.slots[slot] = idx as u32;
        }
    }

    pub(crate) fn into_kept(self) -> impl Iterator<Item = (Span, V)> {
        self.entries.into_iter().filter_map(|(k, v)| v.map(|v| (k, v)))
    }
}

/// Whether a projected row is one the overlay holds.
pub(crate) fn holds(row: &Value) -> bool {
    held(row)
}

fn parse(text: &str) -> Value {
    // Every row was written by `ArenaBuilder::push_json` from a value, so it parses back.
    serde_json::from_str(text).unwrap_or(Value::Null)
}

/// A row is read only when it is truthy (`catModels[id] || null`); every held row is an object, which is.
fn held(row: &Value) -> bool {
    !matches!(row, Value::Null | Value::Bool(false)) && !row.as_str().is_some_and(str::is_empty) && !row.as_f64().is_some_and(|n| n == 0.0 || n.is_nan())
}

impl Overlay {
    /// The empty document a cold layer reads.
    pub fn empty() -> &'static Overlay {
        static EMPTY: LazyLock<Overlay> = LazyLock::new(Overlay::default);
        &EMPTY
    }

    /// A projected LiteLLM document: `{ key: row }`.
    pub fn from_projected_litellm(document: &Value) -> Self {
        let Some(map) = document.as_object() else { return Self::default() };
        let mut builder = ArenaBuilder::default();
        let mut rows = Vec::with_capacity(map.len());
        for (key, row) in map {
            if held(row) {
                let k = builder.push_str(key);
                let v = builder.push_json(row);
                rows.push((k, v));
            }
        }
        builder.finish_litellm(rows)
    }

    /// A projected models.dev document: `{ provider: { models: { id: row } } }`.
    pub fn from_projected_models_dev(document: &Value) -> Self {
        let Some(map) = document.as_object() else { return Self::default() };
        let mut builder = ArenaBuilder::default();
        let mut providers = Vec::with_capacity(map.len());
        for (provider, entry) in map {
            // A provider without a models map reads as absent, as it did in the document.
            let Some(models) = entry.get("models").and_then(Value::as_object) else { continue };
            let name = builder.push_str(provider);
            let mut entries = Vec::with_capacity(models.len());
            for (id, row) in models {
                if held(row) {
                    let k = builder.push_str(id);
                    let v = builder.push_json(row);
                    entries.push((k, v));
                }
            }
            providers.push((name, entries));
        }
        builder.finish_models_dev(providers)
    }

    fn provider_index(&self, provider: &str) -> Option<&ProviderIndex> {
        let idx = lookup_slot(&self.arena, &self.provider_slots, provider, |i| self.providers[i].name)?;
        Some(&self.providers[idx])
    }

    fn provider_slice(&self, provider: &ProviderIndex) -> (&[(Span, Span)], &[u32]) {
        let e_start = provider.entries_start as usize;
        let e_end = e_start + provider.entries_len as usize;
        let s_start = provider.slots_start as usize;
        let s_end = s_start + provider.slots_len as usize;
        (&self.model_entries[e_start..e_end], &self.model_slots[s_start..s_end])
    }

    /// Deterministic hash of every kept key and row in document order.
    pub(crate) fn hash_into(&self, hasher: &mut impl Hasher) {
        hasher.write_usize(self.rows.len());
        for &(k, v) in &self.rows {
            let ks = k.slice(&self.arena);
            let vs = v.slice(&self.arena);
            hasher.write_usize(ks.len());
            hasher.write(ks.as_bytes());
            hasher.write_usize(vs.len());
            hasher.write(vs.as_bytes());
        }
        hasher.write_usize(self.providers.len());
        for provider in &self.providers {
            let name = provider.name.slice(&self.arena);
            hasher.write_usize(name.len());
            hasher.write(name.as_bytes());
            let (entries, _) = self.provider_slice(provider);
            hasher.write_usize(entries.len());
            for &(k, v) in entries {
                let ks = k.slice(&self.arena);
                let vs = v.slice(&self.arena);
                hasher.write_usize(ks.len());
                hasher.write(ks.as_bytes());
                hasher.write_usize(vs.len());
                hasher.write(vs.as_bytes());
            }
        }
    }

    /// The LiteLLM row under `key`.
    pub fn row(&self, key: &str) -> Option<Value> {
        let idx = lookup_slot(&self.arena, &self.row_slots, key, |i| self.rows[i].0)?;
        Some(parse(self.rows[idx].1.slice(&self.arena)))
    }

    #[cfg(test)]
    pub(crate) fn row_keys(&self) -> Vec<&str> {
        self.rows.iter().map(|&(k, _)| k.slice(&self.arena)).collect()
    }

    /// The models.dev row of `id` under `provider`.
    pub fn model(&self, provider: &str, id: &str) -> Option<Value> {
        let provider = self.provider_index(provider)?;
        let (entries, slots) = self.provider_slice(provider);
        let idx = lookup_slot(&self.arena, slots, id, |i| entries[i].0)?;
        Some(parse(entries[idx].1.slice(&self.arena)))
    }

    pub fn has_model(&self, provider: &str, id: &str) -> bool {
        let Some(provider) = self.provider_index(provider) else { return false };
        let (entries, slots) = self.provider_slice(provider);
        lookup_slot(&self.arena, slots, id, |i| entries[i].0).is_some()
    }

    /// The models.dev providers, in document order.
    pub fn providers(&self) -> impl Iterator<Item = &str> {
        self.providers.iter().map(|p| p.name.slice(&self.arena))
    }

    /// Every row `provider` lists, in document order; `None` when the document has no such provider.
    pub fn provider_models(&self, provider: &str) -> Option<Map<String, Value>> {
        let provider = self.provider_index(provider)?;
        let (entries, _) = self.provider_slice(provider);
        Some(entries.iter().map(|&(k, v)| (k.slice(&self.arena).to_owned(), parse(v.slice(&self.arena)))).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_read_back_as_the_document_held_them() {
        let document = serde_json::json!({
            "openai": { "models": { "gpt-x": { "cost": { "input": 1.25, "output": 0.1 }, "name": "X", "tool_call": true }, "skip": null } },
            "empty": { "models": {} },
            "none": {}
        });
        let overlay = Overlay::from_projected_models_dev(&document);
        assert_eq!(overlay.model("openai", "gpt-x"), Some(document["openai"]["models"]["gpt-x"].clone()));
        assert!(overlay.has_model("openai", "gpt-x") && !overlay.has_model("openai", "skip"));
        assert_eq!(overlay.providers().collect::<Vec<_>>(), vec!["openai", "empty"]);
        assert_eq!(overlay.provider_models("empty").map(|m| m.len()), Some(0));
        assert!(overlay.provider_models("none").is_none());
        let litellm = Overlay::from_projected_litellm(&serde_json::json!({ "a/b": { "mode": "chat", "max_tokens": 8192 } }));
        assert_eq!(litellm.row("a/b").unwrap().to_string(), r#"{"mode":"chat","max_tokens":8192}"#);
        assert_eq!(litellm.row("missing"), None);
    }

    #[test]
    fn hash_collisions_and_load_factor_growth_resolve_cleanly() {
        // Grow `PlacedSpans` across multiple power-of-2 rehash boundaries (load factor <= 0.7)
        // and inject keys guaranteed to collide on the same masked hash bucket.
        let mut builder = ArenaBuilder::default();
        let mut placed = PlacedSpans::default();
        let total = 200usize;
        for i in 0..total {
            let key = format!("model-{i:04}");
            let val = builder.push_str(&format!(r#"{{"max_tokens":{i}}}"#));
            placed.insert(&mut builder, &key, Some(val));
        }

        // Find keys that hash to bucket 0 of the final table size (including one missing probe key).
        let final_len = slots_len_for(total + 8);
        let mask = final_len - 1;
        let mut bucket0_keys = Vec::new();
        for n in 0u64..100_000 {
            let candidate = format!("collide-{n}");
            if (fnv1a(candidate.as_bytes()) as usize) & mask == 0 {
                bucket0_keys.push(candidate);
                if bucket0_keys.len() == 9 {
                    break;
                }
            }
        }
        assert_eq!(bucket0_keys.len(), 9, "must find colliding keys for bucket 0");
        let missing_colliding = bucket0_keys.pop().unwrap();
        for (idx, key) in bucket0_keys.iter().enumerate() {
            let val = builder.push_str(&format!(r#"{{"max_tokens":{}}}"#, 10_000 + idx));
            placed.insert(&mut builder, key, Some(val));
        }

        let overlay = builder.finish_litellm(placed.into_kept().collect());
        assert_eq!(overlay.row_slots.len(), final_len);
        assert!(overlay.rows.len() * 10 <= overlay.row_slots.len() * 7, "table load factor stays <= 0.7");
        assert!(overlay.row_slots.contains(&EMPTY_SLOT), "at least one empty slot guarantees probe termination");

        for i in 0..total {
            assert_eq!(overlay.row(&format!("model-{i:04}")).unwrap()["max_tokens"], i);
        }
        for (idx, key) in bucket0_keys.iter().enumerate() {
            assert_eq!(overlay.row(key).unwrap()["max_tokens"], 10_000 + idx);
        }
        assert_eq!(overlay.row(&missing_colliding), None, "missing key colliding on populated bucket returns None");
    }
}
