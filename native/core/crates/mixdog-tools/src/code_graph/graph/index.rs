//! The graph's CSR indexes: word id to nodes (tokens, callees) and declared symbol name to declaring nodes.

use super::*;

/// CSR inverted index mapping each dense word id to the sorted slice of `node_idx`es carrying it.
pub(super) struct WordPostings {
    offsets: Box<[u32]>,
    postings: Box<[u32]>,
}

impl WordPostings {
    /// `ids_of` yields each word id of one node once.
    pub(super) fn build<'a, I: Iterator<Item = u32>>(nodes: &'a [Node], slot_count: usize, ids_of: impl Fn(&'a Node) -> I) -> Self {
        let mut counts = vec![0u32; slot_count];
        for node in nodes {
            for id in ids_of(node) {
                if (id as usize) < slot_count {
                    counts[id as usize] += 1;
                }
            }
        }
        let mut offsets = vec![0u32; slot_count + 1];
        let mut total = 0u32;
        for (i, &c) in counts.iter().enumerate() {
            offsets[i] = total;
            total += c;
        }
        offsets[slot_count] = total;
        let mut postings = vec![0u32; total as usize];
        let mut cursor = offsets[..slot_count].to_vec();
        for (node_idx, node) in nodes.iter().enumerate() {
            for id in ids_of(node) {
                let slot = id as usize;
                if slot < slot_count {
                    postings[cursor[slot] as usize] = node_idx as u32;
                    cursor[slot] += 1;
                }
            }
        }
        Self { offsets: offsets.into_boxed_slice(), postings: postings.into_boxed_slice() }
    }

    pub(super) fn postings(&self, id: u32) -> &[u32] {
        let slot = id as usize;
        if slot + 1 >= self.offsets.len() {
            return &[];
        }
        &self.postings[self.offsets[slot] as usize..self.offsets[slot + 1] as usize]
    }

    pub(super) fn count(&self, id: usize) -> u32 {
        if id + 1 >= self.offsets.len() {
            return 0;
        }
        self.offsets[id + 1] - self.offsets[id]
    }

    pub(super) fn heap_bytes(&self) -> u64 {
        (4 * (self.offsets.len() + self.postings.len())) as u64
    }
}

/// A node's callee word ids, each once (its compact calls are sorted by callee).
pub(super) fn distinct_callees(node: &Node) -> impl Iterator<Item = u32> + '_ {
    let mut prev = u32::MAX;
    node.calls.iter().flat_map(|calls| calls.callees().iter().copied()).filter(move |&id| {
        let first = id != prev;
        prev = id;
        first
    })
}

/// One distinct declared symbol name in the graph, referencing its canonical text zero-copy from
/// `nodes[rep_node].symbols.get(rep_sym).name` and its sorted unique declaring `node_idx` slice.
pub(in crate::code_graph) struct SymbolGroup {
    pub rep_node: u32,
    pub rep_sym: u32,
    pub start: u32,
    pub len: u32,
}

/// Zero-copy CSR index of declared symbol names -> declaring node indices.
pub(super) struct SymbolIndex {
    pub(super) groups: Box<[SymbolGroup]>,
    pub(super) postings: Box<[u32]>,
    by_name: hashbrown::HashTable<u32>,
    hasher: hashbrown::DefaultHashBuilder,
}

impl SymbolIndex {
    pub(super) fn build(nodes: &[Node]) -> Self {
        let hasher = hashbrown::DefaultHashBuilder::default();
        let mut by_name: hashbrown::HashTable<u32> = hashbrown::HashTable::new();
        // (rep_node, rep_sym, count, last_node_seen)
        let mut meta: Vec<(u32, u32, u32, u32)> = Vec::new();

        for (node_idx, node) in nodes.iter().enumerate() {
            let n_idx = node_idx as u32;
            for (sym_idx, sym) in node.symbols.iter().enumerate() {
                if sym.name.is_empty() {
                    continue;
                }
                let hash = hasher.hash_one(sym.name);
                if let Some(&gid) = by_name.find(hash, |&g| {
                    let (rn, rs, _, _) = meta[g as usize];
                    nodes[rn as usize].symbols.get(rs as usize).name == sym.name
                }) {
                    let entry = &mut meta[gid as usize];
                    if entry.3 != n_idx {
                        entry.2 += 1;
                        entry.3 = n_idx;
                    }
                } else {
                    let gid = meta.len() as u32;
                    meta.push((n_idx, sym_idx as u32, 1, n_idx));
                    by_name.insert_unique(hash, gid, |&g| {
                        let (rn, rs, _, _) = meta[g as usize];
                        hasher.hash_one(nodes[rn as usize].symbols.get(rs as usize).name)
                    });
                }
            }
        }

        let mut groups = Vec::with_capacity(meta.len());
        let mut total = 0u32;
        for &(rep_node, rep_sym, count, _) in &meta {
            groups.push(SymbolGroup { rep_node, rep_sym, start: total, len: count });
            total += count;
        }
        let mut postings = vec![0u32; total as usize];
        let mut cursor: Vec<u32> = groups.iter().map(|g| g.start).collect();
        let mut last_seen = vec![u32::MAX; meta.len()];

        for (node_idx, node) in nodes.iter().enumerate() {
            let n_idx = node_idx as u32;
            for sym in node.symbols.iter() {
                if sym.name.is_empty() {
                    continue;
                }
                let hash = hasher.hash_one(sym.name);
                if let Some(&gid) = by_name.find(hash, |&g| {
                    let grp = &groups[g as usize];
                    nodes[grp.rep_node as usize].symbols.get(grp.rep_sym as usize).name == sym.name
                }) {
                    let gi = gid as usize;
                    if last_seen[gi] != n_idx {
                        last_seen[gi] = n_idx;
                        postings[cursor[gi] as usize] = n_idx;
                        cursor[gi] += 1;
                    }
                }
            }
        }

        Self { groups: groups.into_boxed_slice(), postings: postings.into_boxed_slice(), by_name, hasher }
    }

    pub(super) fn postings(&self, nodes: &[Node], name: &str) -> &[u32] {
        let hash = self.hasher.hash_one(name);
        let Some(&gid) = self.by_name.find(hash, |&g| {
            let grp = &self.groups[g as usize];
            nodes[grp.rep_node as usize].symbols.get(grp.rep_sym as usize).name == name
        }) else {
            return &[];
        };
        let grp = &self.groups[gid as usize];
        &self.postings[grp.start as usize..(grp.start + grp.len) as usize]
    }

    pub(super) fn heap_bytes(&self) -> u64 {
        (std::mem::size_of_val(&*self.groups) + 4 * self.postings.len() + self.by_name.allocation_size()) as u64
    }
}
