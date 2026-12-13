//! A narrowed catalog document (`model-catalog-projection.mjs`) as the metadata lookup reads it, held as compact JSON
//! text packed into one contiguous string arena instead of a tree of values or tens of thousands of small allocations.
//!
//! The lookup only ever reads a row by its key (a LiteLLM key, or a models.dev provider and model id), walks one provider's
//! rows, or lists the providers. Packing keys and compact row JSON into one flat arena with flat index tables keeps the
//! resident footprint near the raw projected text size and avoids fragmenting the system heap with ~35k small allocations
//! at boot. Rows keep their member order and numbers exactly (`preserve_order`, `float_roundtrip`), so a parsed row is the
//! value the document held.
//!
//! A packed overlay ([`Overlay::pack`], or one read back from its projection file) keeps only the keys in its arena: each
//! row is its own zstd frame, compressed against a dictionary of rows sampled from the same document, and a read
//! decompresses that one frame. Every row stays in memory, at about a seventh of its text, so no read touches the disk and
//! none can miss a row the document holds.

use std::collections::HashMap;
use std::hash::Hasher;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use serde_json::Map;
use serde_json::Value;
use zstd::zstd_safe;

const EMPTY_SLOT: u32 = u32::MAX;
/// The most row text a packed overlay's dictionary samples.
const DICTIONARY_BYTES: usize = 64 * 1024;
/// The level rows are packed at: packing runs off every read path, and a frame decompresses as fast at any level.
const PACK_LEVEL: i32 = 9;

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

    fn end(self) -> usize {
        self.start as usize + self.len as usize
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
    /// All keys, and (unless the rows are packed) the compact projected JSON rows, packed contiguously.
    arena: Box<str>,
    /// The rows as compressed frames: when set, a row span indexes these frames rather than `arena`.
    packed: Option<Arc<Packed>>,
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

/// Every row of a document as its own zstd frame, all compressed against one dictionary of the document's rows.
pub(crate) struct Packed {
    frames: Box<[u8]>,
    dictionary: Box<[u8]>,
    /// Decompression states and their text buffers, one taken per read and put back after it, so readers on several
    /// threads decompress side by side; a raw-content dictionary costs nothing to load per frame.
    scratch: Mutex<Vec<Scratch>>,
    /// The passes over the whole table now running ([`Passing`]).
    passes: AtomicUsize,
    /// While a pass runs, each row read once, by frame: a pass decompresses a row once however often it reads it.
    memo: Mutex<HashMap<u32, Value>>,
}

struct Scratch {
    context: zstd_safe::DCtx<'static>,
    text: Vec<u8>,
}

/// The text buffer a read puts back for the next: a larger one, left by an unusually long row, is let go instead.
const SCRATCH_KEPT: usize = 64 * 1024;

impl std::fmt::Debug for Packed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Packed").field("frames", &self.frames.len()).field("dictionary", &self.dictionary.len()).finish()
    }
}

impl Packed {
    fn new(frames: Box<[u8]>, dictionary: Box<[u8]>) -> Self {
        Self { frames, dictionary, scratch: Mutex::new(Vec::new()), passes: AtomicUsize::new(0), memo: Mutex::new(HashMap::new()) }
    }

    /// `read` over the row text of the frame at `span`, decompressed into a reused buffer.
    fn with_bytes<R>(&self, span: Span, read: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let frame = self.frames.get(span.start as usize..span.end())?;
        let size = usize::try_from(zstd_safe::get_frame_content_size(frame).ok()??).ok()?;
        let taken = self.scratch.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let mut scratch = taken.unwrap_or_else(|| Scratch { context: zstd_safe::DCtx::create(), text: Vec::new() });
        scratch.text.clear();
        scratch.text.reserve(size);
        let answer = scratch.context.decompress_using_dict(&mut scratch.text, frame, &self.dictionary).ok().map(|_| read(&scratch.text));
        if scratch.text.capacity() > SCRATCH_KEPT {
            scratch.text = Vec::new();
        }
        self.scratch.lock().unwrap_or_else(PoisonError::into_inner).push(scratch);
        answer
    }

    fn value(&self, span: Span) -> Value {
        let passing = self.passes.load(Ordering::Acquire) > 0;
        if passing && let Some(value) = self.memo.lock().unwrap_or_else(PoisonError::into_inner).get(&span.start) {
            return value.clone();
        }
        let value = self.with_bytes(span, parse).unwrap_or(Value::Null);
        if passing {
            let mut memo = self.memo.lock().unwrap_or_else(PoisonError::into_inner);
            // Checked under the lock the last pass clears it under, so nothing outlives the passes.
            if self.passes.load(Ordering::Acquire) > 0 {
                memo.insert(span.start, value.clone());
            }
        }
        value
    }
}

/// A pass over a packed table ([`Overlay::passing`]): while one is held, every row read is decompressed once and kept,
/// and the rows kept are let go with the last pass.
pub(crate) struct Passing(Arc<Packed>);

impl Drop for Passing {
    fn drop(&mut self) {
        let mut memo = self.0.memo.lock().unwrap_or_else(PoisonError::into_inner);
        let kept = if self.0.passes.fetch_sub(1, Ordering::AcqRel) == 1 { std::mem::take(&mut *memo) } else { HashMap::new() };
        drop(memo);
        // The rows are let go outside the lock: a reader on another thread never waits for them.
        drop(kept);
    }
}

/// Builds a packed overlay's keys and frames from a resident one, remembering which row each frame was made from.
struct Packer<'a> {
    source: &'a Overlay,
    keys: String,
    frames: Vec<u8>,
    scratch: Vec<u8>,
    context: zstd_safe::CCtx<'static>,
    dictionary: Option<zstd_safe::CDict<'static>>,
    made: Vec<(Span, Span)>,
}

impl Packer<'_> {
    fn key(&mut self, key: Span) -> Span {
        let source = self.source;
        let start = u32::try_from(self.keys.len()).expect("catalog overlay exceeds 4 GiB");
        self.keys.push_str(key.slice(&source.arena));
        Span { start, len: key.len }
    }

    fn row(&mut self, row: Span) -> Option<Span> {
        let source = self.source;
        let text = row.slice(&source.arena).as_bytes();
        self.scratch.clear();
        self.scratch.reserve(zstd_safe::compress_bound(text.len()));
        match &self.dictionary {
            Some(dictionary) => self.context.compress_using_cdict(&mut self.scratch, text, dictionary),
            None => self.context.compress(&mut self.scratch, text, PACK_LEVEL),
        }
        .ok()?;
        let frame = Span { start: u32::try_from(self.frames.len()).ok()?, len: u32::try_from(self.scratch.len()).ok()? };
        self.frames.extend_from_slice(&self.scratch);
        self.made.push((row, frame));
        Some(frame)
    }

    fn entry(&mut self, (key, row): (Span, Span)) -> Option<(Span, Span)> {
        Some((self.key(key), self.row(row)?))
    }
}

/// Rows spread evenly across the document, concatenated up to [`DICTIONARY_BYTES`]: what each packed row is compressed
/// against.
fn sample_rows(arena: &str, rows: &[Span]) -> Vec<u8> {
    let total: usize = rows.iter().map(|row| row.len as usize).sum();
    let mut sample = Vec::with_capacity(total.min(DICTIONARY_BYTES));
    for row in rows.iter().step_by((total / DICTIONARY_BYTES).max(1)) {
        let text = row.slice(arena).as_bytes();
        if sample.len() + text.len() > DICTIONARY_BYTES {
            break;
        }
        sample.extend_from_slice(text);
    }
    sample
}

pub(crate) fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_span(out: &mut Vec<u8>, span: Span) {
    put_u32(out, span.start);
    put_u32(out, span.len);
}

/// A cursor over a projection file's section.
pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn span(&mut self) -> Option<Span> {
        Some(Span { start: self.u32()?, len: self.u32()? })
    }

    /// A count of items of `size` bytes each, when that many remain.
    fn count(&mut self, size: usize) -> Option<usize> {
        let count = self.u32()? as usize;
        (count <= self.0.len() / size).then_some(count)
    }
}

/// The overlay over `arena` (and `packed`, when the rows are frames) with its hash tables built.
fn assemble(arena: Box<str>, packed: Option<Arc<Packed>>, rows: Vec<(Span, Span)>, raw_providers: Vec<(Span, Vec<(Span, Span)>)>) -> Overlay {
    let row_slots = build_slots(&arena, rows.len(), |i| rows[i].0).into_boxed_slice();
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
        packed,
        rows: rows.into_boxed_slice(),
        row_slots,
        providers: providers.into_boxed_slice(),
        provider_slots,
        model_entries: model_entries.into_boxed_slice(),
        model_slots: model_slots.into_boxed_slice(),
    }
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
        assemble(self.arena.into_boxed_str(), None, rows, Vec::new())
    }

    pub(crate) fn finish_models_dev(self, raw_providers: Vec<(Span, Vec<(Span, Span)>)>) -> Overlay {
        assemble(self.arena.into_boxed_str(), None, Vec::new(), raw_providers)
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

fn parse(text: &[u8]) -> Value {
    // Every row was written by `ArenaBuilder::push_json` from a value, so it parses back.
    serde_json::from_slice(text).unwrap_or(Value::Null)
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

    /// `read` over the text of the row at `span`: the arena's slice, or its frame decompressed.
    fn with_row_bytes<R>(&self, span: Span, read: impl FnOnce(&[u8]) -> R) -> Option<R> {
        match &self.packed {
            None => Some(read(span.slice(&self.arena).as_bytes())),
            Some(packed) => packed.with_bytes(span, read),
        }
    }

    fn row_value(&self, span: Span) -> Value {
        match &self.packed {
            None => parse(span.slice(&self.arena).as_bytes()),
            Some(packed) => packed.value(span),
        }
    }

    /// A pass over this table (a listing, a picker read): until it is dropped, each row is decompressed once however often
    /// it is read. `None` for rows that are not packed, which a read slices as they are.
    pub(crate) fn passing(&self) -> Option<Passing> {
        let packed = self.packed.as_ref()?;
        packed.passes.fetch_add(1, Ordering::AcqRel);
        Some(Passing(packed.clone()))
    }

    fn hash_entry(&self, hasher: &mut impl Hasher, (k, v): (Span, Span)) {
        let ks = k.slice(&self.arena);
        hasher.write_usize(ks.len());
        hasher.write(ks.as_bytes());
        self.with_row_bytes(v, |vs| {
            hasher.write_usize(vs.len());
            hasher.write(vs);
        });
    }

    /// Deterministic hash of every kept key and row in document order.
    pub(crate) fn hash_into(&self, hasher: &mut impl Hasher) {
        hasher.write_usize(self.rows.len());
        for &entry in &self.rows {
            self.hash_entry(hasher, entry);
        }
        hasher.write_usize(self.providers.len());
        for provider in &self.providers {
            let name = provider.name.slice(&self.arena);
            hasher.write_usize(name.len());
            hasher.write(name.as_bytes());
            let (entries, _) = self.provider_slice(provider);
            hasher.write_usize(entries.len());
            for &entry in entries {
                self.hash_entry(hasher, entry);
            }
        }
    }

    /// The same document with every row packed into its own frame and only the keys left in the arena. `None` for an
    /// overlay already packed, or when a frame does not read back as exactly the row it was made from.
    pub(crate) fn pack(&self) -> Option<Overlay> {
        if self.packed.is_some() {
            return None;
        }
        let all: Vec<Span> = self.rows.iter().chain(self.model_entries.iter()).map(|&(_, row)| row).collect();
        let dictionary = sample_rows(&self.arena, &all);
        let mut packer = Packer {
            source: self,
            keys: String::new(),
            frames: Vec::new(),
            scratch: Vec::new(),
            context: zstd_safe::CCtx::create(),
            dictionary: (!dictionary.is_empty()).then(|| zstd_safe::CDict::create(&dictionary, PACK_LEVEL)),
            made: Vec::with_capacity(all.len()),
        };
        let rows = self.rows.iter().map(|&entry| packer.entry(entry)).collect::<Option<Vec<_>>>()?;
        let mut providers = Vec::with_capacity(self.providers.len());
        for provider in &self.providers {
            let name = packer.key(provider.name);
            let (entries, _) = self.provider_slice(provider);
            providers.push((name, entries.iter().map(|&entry| packer.entry(entry)).collect::<Option<Vec<_>>>()?));
        }
        let Packer { keys, frames, made, .. } = packer;
        let packed = Arc::new(Packed::new(frames.into_boxed_slice(), dictionary.into_boxed_slice()));
        if !made.iter().all(|&(row, frame)| packed.with_bytes(frame, |text| text == row.slice(&self.arena).as_bytes()) == Some(true)) {
            return None;
        }
        Some(assemble(keys.into_boxed_str(), Some(packed), rows, providers))
    }

    /// What a projection file keeps of a packed overlay besides its index ([`Self::encode_index`]): the keys, the
    /// dictionary and the frames. `None` while the rows are not packed.
    pub(crate) fn packed_sections(&self) -> Option<(&str, &[u8], &[u8])> {
        let packed = self.packed.as_ref()?;
        Some((&self.arena, &packed.dictionary, &packed.frames))
    }

    /// The index as a projection file keeps it: the rows, then each provider with its entries.
    pub(crate) fn encode_index(&self, out: &mut Vec<u8>) {
        put_u32(out, self.rows.len() as u32);
        for &(k, v) in &self.rows {
            put_span(out, k);
            put_span(out, v);
        }
        put_u32(out, self.providers.len() as u32);
        for provider in &self.providers {
            put_span(out, provider.name);
            let (entries, _) = self.provider_slice(provider);
            put_u32(out, entries.len() as u32);
            for &(k, v) in entries {
                put_span(out, k);
                put_span(out, v);
            }
        }
    }

    /// A packed overlay read back from a projection file's sections: `None` unless the index reads to its very end and
    /// every key and frame it names lies inside its section.
    pub(crate) fn from_sections(keys: Box<str>, index: &[u8], dictionary: Box<[u8]>, frames: Box<[u8]>) -> Option<Overlay> {
        let key_inside = |span: Span| span.end() <= keys.len() && keys.is_char_boundary(span.start as usize) && keys.is_char_boundary(span.end());
        let entry = |reader: &mut Reader<'_>| {
            let (key, row) = (reader.span()?, reader.span()?);
            (key_inside(key) && row.end() <= frames.len()).then_some((key, row))
        };
        let mut reader = Reader(index);
        let count = reader.count(16)?;
        let rows = (0..count).map(|_| entry(&mut reader)).collect::<Option<Vec<_>>>()?;
        let count = reader.count(12)?;
        let mut providers = Vec::with_capacity(count);
        for _ in 0..count {
            let name = reader.span().filter(|span| key_inside(*span))?;
            let count = reader.count(16)?;
            providers.push((name, (0..count).map(|_| entry(&mut reader)).collect::<Option<Vec<_>>>()?));
        }
        if !reader.0.is_empty() {
            return None;
        }
        Some(assemble(keys, Some(Arc::new(Packed::new(frames, dictionary))), rows, providers))
    }

    /// The bytes this overlay holds: the arena, the index tables, and once packed the frames, the dictionary and the
    /// decompression states and buffers its reads keep.
    #[cfg(test)]
    pub(crate) fn held_bytes(&self) -> usize {
        use std::mem::size_of;
        let tables = (self.rows.len() + self.model_entries.len()) * size_of::<(Span, Span)>()
            + (self.row_slots.len() + self.provider_slots.len() + self.model_slots.len()) * size_of::<u32>()
            + self.providers.len() * size_of::<ProviderIndex>();
        let packed = self.packed.as_ref().map_or(0, |packed| {
            let scratch = packed.scratch.lock().unwrap_or_else(PoisonError::into_inner);
            packed.frames.len() + packed.dictionary.len() + scratch.iter().map(|s| s.context.sizeof() + s.text.capacity()).sum::<usize>()
        });
        self.arena.len() + tables + packed
    }

    #[cfg(test)]
    pub(crate) fn is_packed(&self) -> bool {
        self.packed.is_some()
    }

    /// The LiteLLM row under `key`.
    pub fn row(&self, key: &str) -> Option<Value> {
        let idx = lookup_slot(&self.arena, &self.row_slots, key, |i| self.rows[i].0)?;
        Some(self.row_value(self.rows[idx].1))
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
        Some(self.row_value(entries[idx].1))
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
        Some(entries.iter().map(|&(k, v)| (k.slice(&self.arena).to_owned(), self.row_value(v))).collect())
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
