//! The word table: every distinct token in use once, with how many records hold it, and the interning of a
//! record's tokens and call sites into it.

use super::*;

/// Every distinct token in use once, with how many records hold it; a record's tokens are ids into it. A token no record
/// holds any more is removed and its id reused, so the table follows what is live, not what ever was. The texts sit in
/// one string, which is compacted once most of it is texts no longer held; the lookup table holds ids only.
#[derive(Default)]
pub(super) struct Words {
    pub(super) text: String,
    /// Where each id's text sits in `text`; empty for a free id.
    pub(super) spans: Vec<(u32, u32)>,
    refs: Vec<u32>,
    free: Vec<u32>,
    ids: hashbrown::HashTable<u32>,
    hasher: hashbrown::DefaultHashBuilder,
    /// Bytes of `text` no id points at.
    dead: usize,
}

fn word_in<'a>(text: &'a str, spans: &[(u32, u32)], id: u32) -> &'a str {
    let (at, len) = spans[id as usize];
    &text[at as usize..(at + len) as usize]
}

impl Words {
    fn word(&self, id: u32) -> &str {
        word_in(&self.text, &self.spans, id)
    }

    pub(super) fn id_of(&self, token: &str) -> Option<u32> {
        self.ids.find(self.hasher.hash_one(token), |&id| self.word(id) == token).copied()
    }

    pub(super) fn acquire(&mut self, token: &str) -> u32 {
        self.acquire_n(token, 1)
    }

    fn acquire_n(&mut self, token: &str, count: u32) -> u32 {
        let hash = self.hasher.hash_one(token);
        if let Some(&id) = self.ids.find(hash, |&id| word_in(&self.text, &self.spans, id) == token) {
            self.refs[id as usize] += count;
            return id;
        }
        let span = (self.text.len() as u32, token.len() as u32);
        self.text.push_str(token);
        let id = match self.free.pop() {
            Some(id) => {
                self.spans[id as usize] = span;
                self.refs[id as usize] = count;
                id
            }
            None => {
                self.spans.push(span);
                self.refs.push(count);
                (self.spans.len() - 1) as u32
            }
        };
        let Self { text, spans, ids, hasher, .. } = self;
        ids.insert_unique(hash, id, |&id| hasher.hash_one(word_in(text, spans, id)));
        id
    }

    pub(super) fn release(&mut self, id: u32) {
        let refs = &mut self.refs[id as usize];
        if *refs == 0 {
            return;
        }
        *refs -= 1;
        if *refs > 0 {
            return;
        }
        let hash = self.hasher.hash_one(self.word(id));
        if let Ok(entry) = self.ids.find_entry(hash, |&held| held == id) {
            entry.remove();
        }
        self.dead += self.spans[id as usize].1 as usize;
        self.spans[id as usize] = (0, 0);
        self.free.push(id);
        if self.dead > 64 * 1024 && self.dead * 2 > self.text.len() {
            self.compact();
        }
    }

    /// Drops the texts no id holds; ids, and so the lookup table, stay as they are.
    fn compact(&mut self) {
        let mut text = String::with_capacity(self.text.len() - self.dead);
        for span in &mut self.spans {
            if span.1 > 0 {
                let at = text.len() as u32;
                text.push_str(&self.text[span.0 as usize..(span.0 + span.1) as usize]);
                *span = (at, span.1);
            }
        }
        self.text = text;
        self.dead = 0;
    }

    /// Gives back the room the buffers grew into: a generation's records are all interned by now.
    pub(super) fn settle(&mut self) {
        self.text.shrink_to_fit();
        self.spans.shrink_to_fit();
        self.refs.shrink_to_fit();
        self.free.shrink_to_fit();
    }

    /// Heap held: the texts, the per-id spans and counts, and the lookup table's id slots and control bytes.
    pub(super) fn heap_bytes(&self) -> u64 {
        (self.text.capacity() + 8 * self.spans.capacity() + 4 * (self.refs.capacity() + self.free.capacity()) + self.ids.allocation_size()) as u64
    }

    /// Bulk-interns `base_words` with precomputed reference counts in one lock acquisition,
    /// returning `(remap, is_identity)` so streamed cold-load records avoid per-file mutex locking
    /// and per-token hashing.
    pub(super) fn bulk_acquire(&mut self, base_words: &[String], ref_counts: &[u32]) -> (Vec<u32>, bool) {
        let mut remap = vec![u32::MAX; base_words.len()];
        let mut is_identity = true;
        if self.spans.is_empty() {
            let live_count = ref_counts.iter().filter(|&&c| c > 0).count();
            let text_bytes: usize = base_words.iter().zip(ref_counts).filter(|&(_, &c)| c > 0).map(|(w, _)| w.len()).sum();
            self.text.reserve(text_bytes);
            self.spans.reserve(live_count);
            self.refs.reserve(live_count);
            self.ids.reserve(live_count, |_| 0);
            for (old_id, (word, &count)) in base_words.iter().zip(ref_counts).enumerate() {
                if count == 0 {
                    is_identity = false;
                    continue;
                }
                let hash = self.hasher.hash_one(word.as_str());
                let new_id = self.spans.len() as u32;
                let span = (self.text.len() as u32, word.len() as u32);
                self.text.push_str(word);
                self.spans.push(span);
                self.refs.push(count);
                let Self { text, spans, ids, hasher, .. } = self;
                ids.insert_unique(hash, new_id, |&id| hasher.hash_one(word_in(text, spans, id)));
                remap[old_id] = new_id;
                if new_id as usize != old_id {
                    is_identity = false;
                }
            }
            return (remap, is_identity);
        }
        for (old_id, (word, &count)) in base_words.iter().zip(ref_counts).enumerate() {
            if count == 0 {
                is_identity = false;
                continue;
            }
            let new_id = self.acquire(word);
            if count > 1 {
                self.refs[new_id as usize] += count - 1;
            }
            remap[old_id] = new_id;
            if new_id as usize != old_id {
                is_identity = false;
            }
        }
        (remap, is_identity)
    }
}

/// The graph's words as they were when it was taken, by token id: a token no record holds reads as empty.
pub(in crate::code_graph) struct WordTable {
    pub(super) text: String,
    pub(super) spans: Vec<(u32, u32)>,
}

impl WordTable {
    pub fn get(&self, id: u32) -> &str {
        word_in(&self.text, &self.spans, id)
    }

    pub fn slot_count(&self) -> usize {
        self.spans.len()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        (0..self.spans.len() as u32).map(|id| self.get(id))
    }
}

impl Origin {
    /// Interns tokens + parallel `token_counts` under an already-locked `Words` table.
    pub(super) fn intern_tokens_with_counts_locked<'a>(
        words: &mut Words,
        tokens: impl IntoIterator<Item = &'a str>,
        counts: &TokenCounts,
    ) -> (Box<[u32]>, TokenCounts) {
        let mut pairs: Vec<(u32, u32)> = tokens.into_iter().enumerate().map(|(i, tok)| (words.acquire(tok), counts.get(i))).collect();
        pairs.sort_unstable_by_key(|&(id, _)| id);
        let mut ids = Vec::with_capacity(pairs.len());
        let mut raw_counts: Vec<u32> = Vec::with_capacity(pairs.len());
        for (id, cnt) in pairs {
            if ids.last().copied() == Some(id) {
                words.release(id);
                if let Some(last) = raw_counts.last_mut() {
                    *last = (*last).max(cnt);
                }
            } else {
                ids.push(id);
                raw_counts.push(cnt);
            }
        }
        (ids.into_boxed_slice(), TokenCounts::from_counts(&raw_counts))
    }

    /// Interns `.cglog` delta call groups into `CompactCalls` under an already-locked `Words` table.
    pub(super) fn intern_delta_calls_locked(words: &mut Words, groups: Vec<(String, Vec<CompactCall>)>) -> CompactCalls {
        let total: usize = groups.iter().map(|(_, cs)| cs.len()).sum();
        let mut entries = Vec::with_capacity(total);
        for (name, calls) in groups {
            for mut c in calls {
                c.callee = words.acquire(&name);
                entries.push(c);
            }
        }
        CompactCalls::from_entries(entries)
    }

    /// Interns pre-packed `(callee_name, packed_u64)` calls sorted by `callee_name`, performing
    /// one word-table lookup per unique callee in the file.
    pub(super) fn intern_packed_calls_locked(words: &mut Words, calls: &[(String, u64)]) -> CompactCalls {
        let mut entries = Vec::with_capacity(calls.len());
        let mut i = 0usize;
        while i < calls.len() {
            let name = calls[i].0.as_str();
            let mut end = i + 1;
            while end < calls.len() && calls[end].0 == name {
                end += 1;
            }
            let callee = words.acquire_n(name, (end - i) as u32);
            for &(_, packed) in &calls[i..end] {
                entries.push((callee, packed));
            }
            i = end;
        }
        CompactCalls::from_packed_entries(entries)
    }
}

#[cfg(test)]
mod bound_tests {
    use super::*;

    /// Released words leave the table and the text; the words still held keep their ids through a compaction.
    #[test]
    fn the_word_table_keeps_held_words_through_compaction() {
        let mut words = Words::default();
        let ids: Vec<u32> = (0..20_000).map(|n| words.acquire(&format!("token_{n:06}"))).collect();
        assert_eq!(words.acquire("token_000007"), ids[7], "a held word is found, not added");
        for (n, id) in ids.iter().enumerate().filter(|(n, _)| n % 4 != 0) {
            words.release(*id);
            if n == 7 {
                words.release(*id);
            }
        }
        assert!(words.text.len() <= 20_000 * 12 / 2, "compacted: {} bytes", words.text.len());
        for (n, id) in ids.iter().enumerate() {
            let held = n % 4 == 0;
            assert_eq!(words.id_of(&format!("token_{n:06}")), held.then_some(*id));
            assert_eq!(words.word(*id), if held { format!("token_{n:06}") } else { String::new() });
        }
        let again = words.acquire("fresh");
        assert!(ids.contains(&again), "a freed id is reused");
        assert_eq!((words.word(again), words.id_of("fresh")), ("fresh", Some(again)));
    }
}
