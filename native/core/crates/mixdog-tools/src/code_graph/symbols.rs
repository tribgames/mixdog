//! A file's symbol records as the graph holds them: one row of numbers per symbol and every text of the file's symbols
//! once, in one string. A record of `SymbolInfo`s cost three allocations a symbol and 112 bytes of fields.

use std::collections::HashMap;

use mixdog_graph::calls::CallInfo;
use mixdog_graph::outline::SymbolInfo;

/// One symbol, borrowed from its file's [`Symbols`]: the fields of `SymbolInfo`, plus
/// `decl_col` (the 1-based column of the earliest identifier node matching `name` on `start_line`,
/// or `0` if none exists on that line).
#[derive(Clone, Copy, Debug)]
pub(super) struct Sym<'a> {
    pub name: &'a str,
    pub kind: &'static str,
    pub start_line: u32,
    pub end_line: u32,
    pub start_col: u32,
    pub end_col: u32,
    pub decl_col: u32,
    pub exported: bool,
    pub sig: &'a str,
    pub parent: &'a str,
    pub owner: &'a str,
}

impl<'a> From<&'a SymbolInfo> for Sym<'a> {
    fn from(symbol: &'a SymbolInfo) -> Self {
        Self {
            name: &symbol.name,
            kind: symbol.kind,
            start_line: symbol.start_line,
            end_line: symbol.end_line,
            start_col: symbol.start_col,
            end_col: symbol.end_col,
            decl_col: 0,
            exported: symbol.exported,
            sig: &symbol.sig,
            parent: &symbol.parent,
            owner: &symbol.owner,
        }
    }
}

/// Where a text sits in [`Symbols::text`].
#[derive(Clone, Copy)]
struct Span {
    at: u32,
    len: u32,
}

struct Row {
    name: Span,
    sig: Span,
    parent: Span,
    owner: Span,
    start_line: u32,
    end_line: u32,
    start_col: u32,
    end_col: u32,
    decl_col: u32,
    kind: u16,
    exported: bool,
}

#[derive(Default)]
pub(super) struct Symbols {
    rows: Box<[Row]>,
    /// The distinct kinds of the file; a row holds its kind's index.
    kinds: Box<[&'static str]>,
    text: Box<str>,
}

impl Symbols {
    pub fn from_extraction(symbols: &[SymbolInfo], decl_cols: &[u32]) -> Self {
        Self::pack(symbols.iter().enumerate().map(|(i, s)| {
            let mut sym = Sym::from(s);
            sym.decl_col = decl_cols.get(i).copied().unwrap_or(0);
            sym
        }))
    }

    pub fn pack<'s>(symbols: impl IntoIterator<Item = Sym<'s>>) -> Self {
        let mut text = String::new();
        let mut placed: HashMap<&'s str, Span> = HashMap::new();
        let mut kinds: Vec<&'static str> = Vec::new();
        let mut place = |s: &'s str| -> Span {
            if s.is_empty() {
                return Span { at: 0, len: 0 };
            }
            *placed.entry(s).or_insert_with(|| {
                let span = Span { at: text.len() as u32, len: s.len() as u32 };
                text.push_str(s);
                span
            })
        };
        let rows: Box<[Row]> = symbols
            .into_iter()
            .map(|s| {
                let kind = kinds.iter().position(|k| *k == s.kind).unwrap_or_else(|| {
                    kinds.push(s.kind);
                    kinds.len() - 1
                });
                Row {
                    name: place(s.name),
                    sig: place(s.sig),
                    parent: place(s.parent),
                    owner: place(s.owner),
                    start_line: s.start_line,
                    end_line: s.end_line,
                    start_col: s.start_col,
                    end_col: s.end_col,
                    decl_col: s.decl_col,
                    kind: u16::try_from(kind).expect("a file's symbols have fewer than 65536 distinct kinds"),
                    exported: s.exported,
                }
            })
            .collect();
        Self { rows, kinds: kinds.into_boxed_slice(), text: text.into_boxed_str() }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn get(&self, index: usize) -> Sym<'_> {
        let row = &self.rows[index];
        Sym {
            name: self.text_of(row.name),
            kind: self.kinds[usize::from(row.kind)],
            start_line: row.start_line,
            end_line: row.end_line,
            start_col: row.start_col,
            end_col: row.end_col,
            decl_col: row.decl_col,
            exported: row.exported,
            sig: self.text_of(row.sig),
            parent: self.text_of(row.parent),
            owner: self.text_of(row.owner),
        }
    }

    pub fn iter(&self) -> Iter<'_> {
        Iter { symbols: self, range: 0..self.rows.len() }
    }

    /// Heap bytes held.
    pub fn heap_bytes(&self) -> u64 {
        (std::mem::size_of_val(&*self.rows) + std::mem::size_of_val(&*self.kinds) + self.text.len()) as u64
    }

    /// Writes the already-packed symbol table into `out` without repacking or allocating per symbol.
    pub fn encode(&self, out: &mut Vec<u8>) {
        write_varint(self.kinds.len() as u64, out);
        for kind in &self.kinds {
            write_varint(kind.len() as u64, out);
            out.extend_from_slice(kind.as_bytes());
        }
        write_varint(self.text.len() as u64, out);
        out.extend_from_slice(self.text.as_bytes());
        write_varint(self.rows.len() as u64, out);
        for row in &self.rows {
            write_varint(u64::from(row.name.at), out);
            write_varint(u64::from(row.name.len), out);
            write_varint(u64::from(row.sig.at), out);
            write_varint(u64::from(row.sig.len), out);
            write_varint(u64::from(row.parent.at), out);
            write_varint(u64::from(row.parent.len), out);
            write_varint(u64::from(row.owner.at), out);
            write_varint(u64::from(row.owner.len), out);
            write_varint(u64::from(row.start_line), out);
            write_varint(u64::from(row.end_line), out);
            write_varint(u64::from(row.start_col), out);
            write_varint(u64::from(row.end_col), out);
            write_varint(u64::from(row.decl_col), out);
            write_varint(u64::from(row.kind), out);
            out.push(u8::from(row.exported));
        }
    }

    /// Decodes a packed symbol table directly from `bytes[cursor..]`, validating every span bound.
    pub fn decode(bytes: &[u8], cursor: &mut usize, intern: impl Fn(&str) -> &'static str) -> Option<Self> {
        let kinds_len = usize::try_from(read_varint(bytes, cursor)?).ok()?;
        // Each kind string takes at least 1 byte (its length varint).
        if kinds_len > bytes.len().saturating_sub(*cursor) {
            return None;
        }
        let mut kinds = Vec::with_capacity(kinds_len);
        for _ in 0..kinds_len {
            let len = usize::try_from(read_varint(bytes, cursor)?).ok()?;
            let s = std::str::from_utf8(bytes.get(*cursor..*cursor + len)?).ok()?;
            *cursor += len;
            kinds.push(intern(s));
        }
        let text_len = usize::try_from(read_varint(bytes, cursor)?).ok()?;
        let text_str = std::str::from_utf8(bytes.get(*cursor..*cursor + text_len)?).ok()?;
        *cursor += text_len;
        let text: Box<str> = text_str.into();
        let rows_len = usize::try_from(read_varint(bytes, cursor)?).ok()?;
        // Each row encodes 14 varints (>= 1 byte each) + 1 exported flag byte = at least 15 bytes.
        if rows_len > bytes.len().saturating_sub(*cursor) / 15 {
            return None;
        }
        let mut rows = Vec::with_capacity(rows_len);
        let valid_span = |s: Span| -> bool {
            let start = s.at as usize;
            let end = start.saturating_add(s.len as usize);
            end <= text.len() && text.is_char_boundary(start) && text.is_char_boundary(end)
        };
        for _ in 0..rows_len {
            let name = Span { at: u32::try_from(read_varint(bytes, cursor)?).ok()?, len: u32::try_from(read_varint(bytes, cursor)?).ok()? };
            let sig = Span { at: u32::try_from(read_varint(bytes, cursor)?).ok()?, len: u32::try_from(read_varint(bytes, cursor)?).ok()? };
            let parent = Span { at: u32::try_from(read_varint(bytes, cursor)?).ok()?, len: u32::try_from(read_varint(bytes, cursor)?).ok()? };
            let owner = Span { at: u32::try_from(read_varint(bytes, cursor)?).ok()?, len: u32::try_from(read_varint(bytes, cursor)?).ok()? };
            let start_line = u32::try_from(read_varint(bytes, cursor)?).ok()?;
            let end_line = u32::try_from(read_varint(bytes, cursor)?).ok()?;
            let start_col = u32::try_from(read_varint(bytes, cursor)?).ok()?;
            let end_col = u32::try_from(read_varint(bytes, cursor)?).ok()?;
            let decl_col = u32::try_from(read_varint(bytes, cursor)?).ok()?;
            let kind = u16::try_from(read_varint(bytes, cursor)?).ok()?;
            let exported = *bytes.get(*cursor)? != 0;
            *cursor += 1;
            if !valid_span(name) || !valid_span(sig) || !valid_span(parent) || !valid_span(owner) || usize::from(kind) >= kinds.len() {
                return None;
            }
            rows.push(Row { name, sig, parent, owner, start_line, end_line, start_col, end_col, decl_col, kind, exported });
        }
        Some(Self { rows: rows.into_boxed_slice(), kinds: kinds.into_boxed_slice(), text })
    }

    fn text_of(&self, span: Span) -> &str {
        &self.text[span.at as usize..(span.at + span.len) as usize]
    }
}

/// Exact `KindRole::Identifier` node counts parallel to `Record::tokens`.
/// Counts `< u16::MAX` sit inline (2 B/token); counts `>= u16::MAX` store `u16::MAX` and keep the
/// exact `u32` in `overflow` sorted by token position.
#[derive(Default)]
pub(super) struct TokenCounts {
    counts: Box<[u16]>,
    overflow: Box<[(u32, u32)]>,
}

impl TokenCounts {
    pub fn from_counts(raw: &[u32]) -> Self {
        let mut counts = Vec::with_capacity(raw.len());
        let mut overflow = Vec::new();
        for (i, &c) in raw.iter().enumerate() {
            if c < u32::from(u16::MAX) {
                counts.push(c as u16);
            } else {
                counts.push(u16::MAX);
                overflow.push((i as u32, c));
            }
        }
        Self { counts: counts.into_boxed_slice(), overflow: overflow.into_boxed_slice() }
    }

    #[cfg(test)]
    pub fn zeros(len: usize) -> Self {
        Self { counts: vec![0u16; len].into_boxed_slice(), overflow: Box::new([]) }
    }

    pub fn get(&self, pos: usize) -> u32 {
        let Some(&v) = self.counts.get(pos) else { return 0 };
        if v < u16::MAX {
            return u32::from(v);
        }
        let key = pos as u32;
        self.overflow.binary_search_by_key(&key, |&(idx, _)| idx).map_or(u32::from(u16::MAX), |at| self.overflow[at].1)
    }

    pub fn heap_bytes(&self) -> u64 {
        (2 * self.counts.len() + 8 * self.overflow.len()) as u64
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        write_varint(self.counts.len() as u64, out);
        for i in 0..self.counts.len() {
            write_varint(u64::from(self.get(i)), out);
        }
    }

    pub fn decode(bytes: &[u8], cursor: &mut usize, expected_len: usize) -> Option<Self> {
        let len = usize::try_from(read_varint(bytes, cursor)?).ok()?;
        if len != expected_len || len > bytes.len().saturating_sub(*cursor) {
            return None;
        }
        let mut counts = Vec::with_capacity(len);
        let mut overflow = Vec::new();
        for i in 0..len {
            let c = u32::try_from(read_varint(bytes, cursor)?).ok()?;
            if c < u32::from(u16::MAX) {
                counts.push(c as u16);
            } else {
                counts.push(u16::MAX);
                overflow.push((i as u32, c));
            }
        }
        Some(Self { counts: counts.into_boxed_slice(), overflow: overflow.into_boxed_slice() })
    }
}

pub(super) const ENCLOSING_OVERFLOW: u16 = 0xFFFE;
pub(super) const ENCLOSING_NONE: u16 = 0xFFFF;

pub(super) const CALL_KIND_CALL: u8 = 0;
pub(super) const CALL_KIND_METHOD: u8 = 1;
pub(super) const CALL_KIND_NEW: u8 = 2;

#[inline]
pub(super) fn call_kind_code(kind: &str) -> u8 {
    match kind {
        "method" => CALL_KIND_METHOD,
        "new" => CALL_KIND_NEW,
        _ => CALL_KIND_CALL,
    }
}

pub(super) const RECV_SELF: u8 = 1 << 0;
pub(super) const RECV_RUST_SELF_QUAL: u8 = 1 << 1;
pub(super) const RECV_NON_EMPTY: u8 = 1 << 2;

const SELF_RECEIVERS: [&str; 7] = ["", "this", "self", "super", "Self", "cls", "me"];

// Bit layout of packed `u64` (derived from `MAX_FILE_BYTES = 2 MiB = 2^21` bytes):
// - bits  0..22 (22 bits): `line` (1-based; max possible lines in 2 MiB = 2,097,153 < 2^22)
// - bits 22..43 (21 bits): `col`  (0-based char col; max in 2 MiB = 2,097,151 < 2^21)
// - bits 43..59 (16 bits): `enclosing_sym` (`0..=65533` symbol index, `ENCLOSING_OVERFLOW`, `ENCLOSING_NONE`)
// - bits 59..61 ( 2 bits): `kind` (`0` call, `1` method, `2` new)
// - bits 61..64 ( 3 bits): `recv_flags` (`RECV_SELF`, `RECV_RUST_SELF_QUAL`, `RECV_NON_EMPTY`)
const LINE_MASK: u64 = (1 << 22) - 1;
const COL_SHIFT: u32 = 22;
const COL_MASK: u64 = (1 << 21) - 1;
const ENC_SHIFT: u32 = 43;
const ENC_MASK: u64 = (1 << 16) - 1;
const KIND_SHIFT: u32 = 59;
const KIND_MASK: u64 = (1 << 2) - 1;
const RECV_SHIFT: u32 = 61;
const RECV_MASK: u64 = (1 << 3) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CompactCall {
    pub callee: u32,
    pub line: u32,
    pub col: u32,
    pub enclosing_sym: u16,
    pub kind: u8,
    pub recv_flags: u8,
}

impl CompactCall {
    #[inline]
    fn pack_meta(line: u32, col: u32, enclosing_sym: u16, kind: u8, recv_flags: u8) -> u64 {
        (u64::from(line) & LINE_MASK)
            | ((u64::from(col) & COL_MASK) << COL_SHIFT)
            | ((u64::from(enclosing_sym) & ENC_MASK) << ENC_SHIFT)
            | ((u64::from(kind) & KIND_MASK) << KIND_SHIFT)
            | ((u64::from(recv_flags) & RECV_MASK) << RECV_SHIFT)
    }

    #[inline]
    fn unpack(callee: u32, packed: u64) -> Self {
        Self {
            callee,
            line: (packed & LINE_MASK) as u32,
            col: ((packed >> COL_SHIFT) & COL_MASK) as u32,
            enclosing_sym: ((packed >> ENC_SHIFT) & ENC_MASK) as u16,
            kind: ((packed >> KIND_SHIFT) & KIND_MASK) as u8,
            recv_flags: ((packed >> RECV_SHIFT) & RECV_MASK) as u8,
        }
    }

    #[inline]
    pub fn is_method(self) -> bool {
        self.kind == CALL_KIND_METHOD
    }

    #[inline]
    pub fn is_self_recv(self) -> bool {
        self.recv_flags & RECV_SELF != 0
    }

    #[inline]
    pub fn is_rust_self_qual(self) -> bool {
        self.recv_flags & RECV_RUST_SELF_QUAL != 0
    }
}

/// Computes `recv_flags` from a raw call receiver string.
fn recv_flags_of(recv: &str) -> u8 {
    let mut flags = 0u8;
    if SELF_RECEIVERS.contains(&recv) {
        flags |= RECV_SELF;
    }
    if recv == "crate" || recv.starts_with("crate::") || recv.starts_with("self::") {
        flags |= RECV_RUST_SELF_QUAL;
    }
    if !recv.is_empty() {
        flags |= RECV_NON_EMPTY;
    }
    flags
}

/// Packs raw `CallInfo`s in O(S + C) on the parallel parse thread (zero varint decoding),
/// returning `(callee_name, packed_u64)` sorted by `callee_name` so word-table interning does
/// one hash lookup per unique callee per file.
pub(super) fn pack_raw_calls(symbols: &[SymbolInfo], calls: &[CallInfo]) -> Vec<(String, u64)> {
    let mut by_name: HashMap<&str, Vec<(usize, u32, u32)>> = HashMap::with_capacity(symbols.len());
    for (i, sym) in symbols.iter().enumerate() {
        by_name.entry(sym.name.as_str()).or_default().push((i, sym.start_line, sym.end_line));
    }
    let mut out = Vec::with_capacity(calls.len());
    for call in calls {
        let enclosing_sym = if call.in_symbol.is_empty() {
            ENCLOSING_NONE
        } else {
            let mut innermost: Option<(usize, u32)> = None;
            if let Some(cands) = by_name.get(call.in_symbol.as_str()) {
                for &(i, start_line, end_line) in cands {
                    if start_line <= call.line && end_line >= call.line && innermost.is_none_or(|(_, best)| start_line > best) {
                        innermost = Some((i, start_line));
                    }
                }
            }
            match innermost {
                Some((i, _)) if i < usize::from(ENCLOSING_OVERFLOW) => i as u16,
                Some(_) | None => ENCLOSING_OVERFLOW,
            }
        };
        let packed = CompactCall::pack_meta(call.line, call.col, enclosing_sym, call_kind_code(call.kind), recv_flags_of(&call.recv));
        out.push((call.name.clone(), packed));
    }
    out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Compact index-time call sites for one file (12 bytes per call, zero struct padding),
/// sorted ascending by `(callee_word_id, line, col)` for O(log C) callee lookup.
#[derive(Default)]
pub(super) struct CompactCalls {
    callees: Box<[u32]>,
    packed: Box<[u64]>,
}

impl CompactCalls {
    pub fn from_entries(mut entries: Vec<CompactCall>) -> Self {
        entries.sort_unstable_by_key(|a| (a.callee, a.line, a.col, a.kind, a.enclosing_sym));
        let mut callees = Vec::with_capacity(entries.len());
        let mut packed = Vec::with_capacity(entries.len());
        for e in entries {
            callees.push(e.callee);
            packed.push(CompactCall::pack_meta(e.line, e.col, e.enclosing_sym, e.kind, e.recv_flags));
        }
        Self { callees: callees.into_boxed_slice(), packed: packed.into_boxed_slice() }
    }

    pub fn from_packed_entries(mut entries: Vec<(u32, u64)>) -> Self {
        entries.sort_unstable_by_key(|&(callee, p)| {
            (callee, p & LINE_MASK, (p >> COL_SHIFT) & COL_MASK, (p >> KIND_SHIFT) & KIND_MASK, (p >> ENC_SHIFT) & ENC_MASK)
        });
        let mut callees = Vec::with_capacity(entries.len());
        let mut packed = Vec::with_capacity(entries.len());
        for (c, p) in entries {
            callees.push(c);
            packed.push(p);
        }
        Self { callees: callees.into_boxed_slice(), packed: packed.into_boxed_slice() }
    }

    pub fn callees(&self) -> &[u32] {
        &self.callees
    }

    /// Calls targeting `word_id` in ascending `(line, col)` order, in O(log C + matches).
    pub fn for_callee(&self, word_id: u32) -> impl Iterator<Item = CompactCall> + '_ {
        let start = self.callees.partition_point(|&id| id < word_id);
        let mut end = start;
        while end < self.callees.len() && self.callees[end] == word_id {
            end += 1;
        }
        (start..end).map(move |i| CompactCall::unpack(self.callees[i], self.packed[i]))
    }

    /// Iterates every call site in stored `(callee, line, col)` order.
    pub fn iter(&self) -> impl Iterator<Item = CompactCall> + '_ {
        (0..self.callees.len()).map(move |i| CompactCall::unpack(self.callees[i], self.packed[i]))
    }

    pub fn heap_bytes(&self) -> u64 {
        (4 * self.callees.len() + 8 * self.packed.len()) as u64
    }

    /// Remaps callee word IDs in-place (used when cold-loading from `.cgidx`).
    pub fn remap_callees(&mut self, remap: &[u32]) {
        let mut entries: Vec<CompactCall> = self
            .iter()
            .map(|mut c| {
                c.callee = remap[c.callee as usize];
                c
            })
            .collect();
        entries.sort_unstable_by_key(|a| (a.callee, a.line, a.col, a.kind, a.enclosing_sym));
        for (i, e) in entries.into_iter().enumerate() {
            self.callees[i] = e.callee;
            self.packed[i] = CompactCall::pack_meta(e.line, e.col, e.enclosing_sym, e.kind, e.recv_flags);
        }
    }

    /// Encodes grouped by dense snapshot callee ID (delta-varint callee IDs and line deltas).
    pub fn encode_base(&self, remap: &[u32], out: &mut Vec<u8>) {
        if self.callees.is_empty() {
            write_varint(0, out);
            return;
        }
        let mut entries: Vec<CompactCall> = self
            .iter()
            .map(|mut c| {
                c.callee = remap[c.callee as usize];
                c
            })
            .collect();
        entries.sort_unstable_by_key(|a| (a.callee, a.line, a.col, a.kind, a.enclosing_sym));
        let mut groups = 0usize;
        let mut i = 0;
        while i < entries.len() {
            groups += 1;
            let cid = entries[i].callee;
            while i < entries.len() && entries[i].callee == cid {
                i += 1;
            }
        }
        write_varint(groups as u64, out);
        let mut prev_callee = 0u32;
        let mut idx = 0;
        while idx < entries.len() {
            let cid = entries[idx].callee;
            let start = idx;
            while idx < entries.len() && entries[idx].callee == cid {
                idx += 1;
            }
            let delta = cid.checked_sub(prev_callee).expect("remapped callee ids sorted ascending");
            write_varint(u64::from(delta), out);
            prev_callee = cid;
            write_varint((idx - start) as u64, out);
            let mut prev_line = 0u32;
            for c in &entries[start..idx] {
                let ldelta = c.line.checked_sub(prev_line).expect("call lines sorted ascending within callee");
                write_varint(u64::from(ldelta), out);
                prev_line = c.line;
                write_varint(u64::from(c.col), out);
                let enc_code: u64 = match c.enclosing_sym {
                    ENCLOSING_NONE => 0,
                    ENCLOSING_OVERFLOW => 1,
                    sym => u64::from(sym) + 2,
                };
                write_varint(enc_code, out);
                out.push(((c.recv_flags & 0x07) << 2) | (c.kind & 0x03));
            }
        }
    }

    /// Decodes a grouped base call table from `bytes[cursor..]`, validating every callee ID.
    pub fn decode_base(bytes: &[u8], cursor: &mut usize, word_count: usize) -> Option<Self> {
        let groups = usize::try_from(read_varint(bytes, cursor)?).ok()?;
        // Each group takes at least 2 bytes (callee delta + call count).
        if groups > bytes.len().saturating_sub(*cursor) / 2 {
            return None;
        }
        let mut callees = Vec::new();
        let mut packed = Vec::new();
        let mut prev_callee = 0u32;
        for _ in 0..groups {
            let delta = u32::try_from(read_varint(bytes, cursor)?).ok()?;
            let cid = prev_callee.checked_add(delta)?;
            if (cid as usize) >= word_count {
                return None;
            }
            prev_callee = cid;
            let count = usize::try_from(read_varint(bytes, cursor)?).ok()?;
            // Each call takes at least 4 bytes (line delta + col + enc + flags).
            if count > bytes.len().saturating_sub(*cursor) / 4 {
                return None;
            }
            let mut prev_line = 0u32;
            for _ in 0..count {
                let ldelta = u32::try_from(read_varint(bytes, cursor)?).ok()?;
                let line = prev_line.checked_add(ldelta)?;
                prev_line = line;
                let col = u32::try_from(read_varint(bytes, cursor)?).ok()?;
                let enc_code = read_varint(bytes, cursor)?;
                let enclosing_sym = match enc_code {
                    0 => ENCLOSING_NONE,
                    1 => ENCLOSING_OVERFLOW,
                    n => u16::try_from(n - 2).ok().filter(|&v| v < ENCLOSING_OVERFLOW)?,
                };
                let flags = *bytes.get(*cursor)?;
                *cursor += 1;
                let kind = flags & 0x03;
                let recv_flags = (flags >> 2) & 0x07;
                callees.push(cid);
                packed.push(CompactCall::pack_meta(line, col, enclosing_sym, kind, recv_flags));
            }
        }
        Some(Self { callees: callees.into_boxed_slice(), packed: packed.into_boxed_slice() })
    }

    /// Encodes grouped by callee string for append-only `.cglog` delta frames.
    pub fn encode_delta(&self, word_of: impl Fn(u32) -> String, out: &mut Vec<u8>) {
        if self.callees.is_empty() {
            write_varint(0, out);
            return;
        }
        let mut groups = 0usize;
        let mut i = 0;
        while i < self.callees.len() {
            groups += 1;
            let cid = self.callees[i];
            while i < self.callees.len() && self.callees[i] == cid {
                i += 1;
            }
        }
        write_varint(groups as u64, out);
        let mut idx = 0;
        while idx < self.callees.len() {
            let cid = self.callees[idx];
            let start = idx;
            while idx < self.callees.len() && self.callees[idx] == cid {
                idx += 1;
            }
            let name = word_of(cid);
            write_varint(name.len() as u64, out);
            out.extend_from_slice(name.as_bytes());
            write_varint((idx - start) as u64, out);
            let mut prev_line = 0u32;
            for j in start..idx {
                let c = CompactCall::unpack(cid, self.packed[j]);
                let ldelta = c.line.checked_sub(prev_line).expect("call lines sorted ascending within callee");
                write_varint(u64::from(ldelta), out);
                prev_line = c.line;
                write_varint(u64::from(c.col), out);
                let enc_code: u64 = match c.enclosing_sym {
                    ENCLOSING_NONE => 0,
                    ENCLOSING_OVERFLOW => 1,
                    sym => u64::from(sym) + 2,
                };
                write_varint(enc_code, out);
                out.push(((c.recv_flags & 0x07) << 2) | (c.kind & 0x03));
            }
        }
    }

    /// Decodes a `.cglog` delta call table into `(callee_name, CompactCall)` groups.
    pub fn decode_delta(bytes: &[u8], cursor: &mut usize) -> Option<Vec<(String, Vec<CompactCall>)>> {
        let groups = usize::try_from(read_varint(bytes, cursor)?).ok()?;
        if groups > bytes.len().saturating_sub(*cursor) / 2 {
            return None;
        }
        let mut out = Vec::with_capacity(groups);
        for _ in 0..groups {
            let len = usize::try_from(read_varint(bytes, cursor)?).ok()?;
            let name = std::str::from_utf8(bytes.get(*cursor..*cursor + len)?).ok()?.to_owned();
            *cursor += len;
            let count = usize::try_from(read_varint(bytes, cursor)?).ok()?;
            if count > bytes.len().saturating_sub(*cursor) / 4 {
                return None;
            }
            let mut calls = Vec::with_capacity(count);
            let mut prev_line = 0u32;
            for _ in 0..count {
                let ldelta = u32::try_from(read_varint(bytes, cursor)?).ok()?;
                let line = prev_line.checked_add(ldelta)?;
                prev_line = line;
                let col = u32::try_from(read_varint(bytes, cursor)?).ok()?;
                let enc_code = read_varint(bytes, cursor)?;
                let enclosing_sym = match enc_code {
                    0 => ENCLOSING_NONE,
                    1 => ENCLOSING_OVERFLOW,
                    n => u16::try_from(n - 2).ok().filter(|&v| v < ENCLOSING_OVERFLOW)?,
                };
                let flags = *bytes.get(*cursor)?;
                *cursor += 1;
                calls.push(CompactCall { callee: 0, line, col, enclosing_sym, kind: flags & 0x03, recv_flags: (flags >> 2) & 0x07 });
            }
            out.push((name, calls));
        }
        Some(out)
    }
}

pub(super) fn write_varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

pub(super) fn read_varint(bytes: &[u8], cursor: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*cursor)?;
        *cursor += 1;
        result |= u64::from(byte & 0x7F).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

impl From<Vec<SymbolInfo>> for Symbols {
    fn from(symbols: Vec<SymbolInfo>) -> Self {
        Self::pack(symbols.iter().map(Sym::from))
    }
}

pub(super) struct Iter<'a> {
    symbols: &'a Symbols,
    range: std::ops::Range<usize>,
}

impl<'a> Iterator for Iter<'a> {
    type Item = Sym<'a>;

    fn next(&mut self) -> Option<Sym<'a>> {
        self.range.next().map(|i| self.symbols.get(i))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.range.size_hint()
    }
}

impl DoubleEndedIterator for Iter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.range.next_back().map(|i| self.symbols.get(i))
    }
}

impl ExactSizeIterator for Iter<'_> {}

impl<'a> IntoIterator for &'a Symbols {
    type Item = Sym<'a>;
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_symbols_read_back_as_they_were_given() {
        let symbol = |name: &str, kind: &'static str, sig: &str, parent: &str, line: u32| SymbolInfo {
            name: name.into(),
            kind,
            start_line: line,
            end_line: line + 2,
            start_col: 1,
            end_col: 9,
            exported: line % 2 == 0,
            sig: sig.into(),
            parent: parent.into(),
            owner: if parent.is_empty() { String::new() } else { format!("crate::{parent}") },
        };
        let given = vec![
            symbol("Store", "class", "pub struct Store", "", 1),
            symbol("읽기", "method", "pub fn 읽기(&self) -> io::Result<String>", "Store", 2),
            symbol("Store", "function", "", "", 3),
            symbol("x", "variable", "", "읽기", 4),
        ];
        let packed = Symbols::from(given.clone());
        assert_eq!(packed.len(), given.len());
        for (at, (back, want)) in packed.iter().zip(&given).enumerate() {
            let want = Sym::from(want);
            assert_eq!(
                (back.name, back.kind, back.sig, back.parent, back.owner, back.start_line, back.end_line, back.start_col, back.end_col, back.exported),
                (want.name, want.kind, want.sig, want.parent, want.owner, want.start_line, want.end_line, want.start_col, want.end_col, want.exported),
                "symbol {at}"
            );
        }
        assert_eq!(packed.iter().rev().next().map(|s| s.name), Some("x"));
    }
}
