//! The graph's CSR indexes: word id to nodes (tokens, callees) and declared symbol name to declaring nodes.

use super::*;

/// CSR inverted index mapping each dense word id to the sorted slice of `node_idx`es carrying it.
pub(super) struct WordPostings {
    offsets: Box<[u32]>,
    postings: NodeIds,
}

enum NodeIds {
    Small(Box<[u16]>),
    Large(Box<[u32]>),
}

impl NodeIds {
    fn new(nodes: usize, total: usize) -> Self {
        if nodes <= usize::from(u16::MAX) + 1 { Self::Small(vec![0; total].into_boxed_slice()) } else { Self::Large(vec![0; total].into_boxed_slice()) }
    }

    fn set(&mut self, at: usize, node: usize) {
        match self {
            Self::Small(ids) => ids[at] = node as u16,
            Self::Large(ids) => ids[at] = node as u32,
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Small(ids) => size_of_val(&**ids),
            Self::Large(ids) => size_of_val(&**ids),
        }
    }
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
        for (i, count) in counts.iter_mut().enumerate() {
            offsets[i + 1] = offsets[i] + *count;
            *count = offsets[i];
        }
        let mut postings = NodeIds::new(nodes.len(), offsets[slot_count] as usize);
        let mut cursor = counts;
        for (node_idx, node) in nodes.iter().enumerate() {
            for id in ids_of(node) {
                let slot = id as usize;
                if slot < slot_count {
                    postings.set(cursor[slot] as usize, node_idx);
                    cursor[slot] += 1;
                }
            }
        }
        Self { offsets: offsets.into_boxed_slice(), postings }
    }

    pub(super) fn postings(&self, id: u32) -> impl ExactSizeIterator<Item = u32> + Clone + '_ {
        let slot = id as usize;
        let range = match self.offsets.get(slot..).and_then(|rest| rest.first_chunk::<2>()) {
            Some(&[start, end]) => start as usize..end as usize,
            None => 0..0,
        };
        range.map(|at| match &self.postings {
            NodeIds::Small(ids) => u32::from(ids[at]),
            NodeIds::Large(ids) => ids[at],
        })
    }

    pub(super) fn count(&self, id: usize) -> u32 {
        if id + 1 >= self.offsets.len() {
            return 0;
        }
        self.offsets[id + 1] - self.offsets[id]
    }

    pub(super) fn slot_count(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    pub(super) fn heap_bytes(&self) -> u64 {
        (size_of_val(&*self.offsets) + self.postings.bytes()) as u64
    }

    #[cfg(test)]
    pub(super) fn payload(&self) -> (usize, usize) {
        (self.offsets.last().copied().unwrap_or_default() as usize, self.postings.bytes())
    }
}

#[test]
fn a_word_past_the_first_65536_postings_still_finds_the_last_file() {
    for files in [65_536, 65_537] {
        let mut postings = NodeIds::new(files, 65_537);
        postings.set(65_536, files - 1);
        let index = WordPostings { offsets: Box::new([0, 65_536, 65_537]), postings };
        assert_eq!(index.postings(1).collect::<Vec<_>>(), [files as u32 - 1]);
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

        let group_count = meta.len();
        let mut groups = Vec::with_capacity(group_count);
        let mut total = 0u32;
        for (rep_node, rep_sym, count, _) in meta {
            groups.push(SymbolGroup { rep_node, rep_sym, start: total, len: count });
            total += count;
        }
        let mut postings = vec![0u32; total as usize];
        let mut cursor: Vec<u32> = groups.iter().map(|g| g.start).collect();
        let mut last_seen = vec![u32::MAX; group_count];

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

/// Compact CSR adjacency table (2 allocations total for all nodes) used for both forward imports
/// and reverse dependents, avoiding per-node `Vec<String>` / `Box<[u32]>` heap allocations.
pub(super) struct EdgePostings {
    offsets: Box<[u32]>,
    targets: Box<[u32]>,
}

impl EdgePostings {
    pub(super) fn empty(node_count: usize) -> Self {
        Self { offsets: vec![0u32; node_count + 1].into_boxed_slice(), targets: Box::new([]) }
    }

    pub(super) fn slice(&self, node_idx: usize) -> &[u32] {
        match self.offsets.get(node_idx..).and_then(|rest| rest.first_chunk::<2>()) {
            Some(&[start, end]) => &self.targets[start as usize..end as usize],
            None => &[],
        }
    }

    pub(super) fn heap_bytes(&self) -> u64 {
        (std::mem::size_of_val(&*self.offsets) + std::mem::size_of_val(&*self.targets)) as u64
    }

    /// Builds forward CSR edges in import order from resolved target rels per node.
    pub(super) fn build_forward_from_rels(node_count: usize, edges: &[Vec<String>], position: impl Fn(&str) -> Option<u32>) -> Self {
        let total_hint: usize = edges.iter().map(Vec::len).sum();
        let mut offsets = Vec::with_capacity(node_count + 1);
        let mut targets = Vec::with_capacity(total_hint);
        for (from, list) in edges.iter().enumerate() {
            offsets.push(targets.len() as u32);
            let start = targets.len();
            for target in list {
                if let Some(to) = position(target)
                    && to as usize != from
                    && !targets[start..].contains(&to)
                {
                    targets.push(to);
                }
            }
        }
        offsets.push(targets.len() as u32);
        Self { offsets: offsets.into_boxed_slice(), targets: targets.into_boxed_slice() }
    }

    /// Builds forward CSR edges directly from decoded snapshot TOC indices or delta rel lists.
    pub(super) fn build_forward_from_decoded(
        node_count: usize,
        decoded: &[Option<super::super::store::DecodedEdges>],
        toc_to_node: &[u32],
        position: impl Fn(&str) -> Option<u32>,
    ) -> Self {
        let mut offsets = Vec::with_capacity(node_count + 1);
        let mut targets = Vec::new();
        for (from, entry) in decoded.iter().enumerate() {
            offsets.push(targets.len() as u32);
            let start = targets.len();
            match entry {
                Some(super::super::store::DecodedEdges::Base(ids)) => {
                    for &tid in ids.iter() {
                        if let Some(&to) = toc_to_node.get(tid as usize)
                            && to != u32::MAX
                            && to as usize != from
                            && !targets[start..].contains(&to)
                        {
                            targets.push(to);
                        }
                    }
                }
                Some(super::super::store::DecodedEdges::Delta(rels)) => {
                    for rel in rels {
                        if let Some(to) = position(rel)
                            && to as usize != from
                            && !targets[start..].contains(&to)
                        {
                            targets.push(to);
                        }
                    }
                }
                None => {}
            }
        }
        offsets.push(targets.len() as u32);
        Self { offsets: offsets.into_boxed_slice(), targets: targets.into_boxed_slice() }
    }

    /// Builds a new forward CSR table reusing unchanged nodes' target indices from `base` and
    /// replacing only the sorted `(node_idx, new_targets)` entries in `overrides`.
    pub(super) fn build_forward_with_overrides(base: &Self, node_count: usize, overrides: &[(usize, Vec<u32>)]) -> Self {
        let mut offsets = Vec::with_capacity(node_count + 1);
        let mut targets = Vec::with_capacity(base.targets.len());
        let mut ov = 0usize;
        for from in 0..node_count {
            offsets.push(targets.len() as u32);
            if ov < overrides.len() && overrides[ov].0 == from {
                targets.extend_from_slice(&overrides[ov].1);
                ov += 1;
            } else {
                targets.extend_from_slice(base.slice(from));
            }
        }
        offsets.push(targets.len() as u32);
        Self { offsets: offsets.into_boxed_slice(), targets: targets.into_boxed_slice() }
    }

    /// Remaps edges to a compacted subset of nodes (`old_to_new[old] == u32::MAX` for omitted nodes).
    pub(super) fn remap(&self, old_to_new: &[u32], new_count: usize) -> Self {
        let mut offsets = Vec::with_capacity(new_count + 1);
        let mut targets = Vec::with_capacity(self.targets.len());
        for (old_from, &new_from) in old_to_new.iter().enumerate() {
            if new_from == u32::MAX {
                continue;
            }
            offsets.push(targets.len() as u32);
            let start = targets.len();
            for &old_to in self.slice(old_from) {
                let new_to = old_to_new[old_to as usize];
                if new_to != u32::MAX && new_to != new_from && !targets[start..].contains(&new_to) {
                    targets.push(new_to);
                }
            }
        }
        offsets.push(targets.len() as u32);
        Self { offsets: offsets.into_boxed_slice(), targets: targets.into_boxed_slice() }
    }

    /// Builds the reverse-importer CSR table from `forward`, sorting each target's importers by
    /// ascending importer `rel` and deduplicating in place.
    pub(super) fn build_reverse(nodes: &[Node], forward: &Self) -> Self {
        let n = nodes.len();
        let mut counts = vec![0u32; n];
        for from in 0..n {
            for &to in forward.slice(from) {
                let to_idx = to as usize;
                if to_idx != from && to_idx < n {
                    counts[to_idx] += 1;
                }
            }
        }
        let mut offsets = vec![0u32; n + 1];
        for i in 0..n {
            offsets[i + 1] = offsets[i] + counts[i];
            counts[i] = offsets[i];
        }
        let mut postings = vec![0u32; offsets[n] as usize];
        let mut cursor = counts;
        for from in 0..n {
            for &to in forward.slice(from) {
                let to_idx = to as usize;
                if to_idx != from && to_idx < n {
                    postings[cursor[to_idx] as usize] = from as u32;
                    cursor[to_idx] += 1;
                }
            }
        }
        let mut write = 0usize;
        for to in 0..n {
            let start = offsets[to] as usize;
            let end = offsets[to + 1] as usize;
            offsets[to] = write as u32;
            if start == end {
                continue;
            }
            postings[start..end].sort_unstable_by(|a, b| nodes[*a as usize].rel.cmp(&nodes[*b as usize].rel));
            let mut prev = u32::MAX;
            for read in start..end {
                let from = postings[read];
                if from != prev {
                    postings[write] = from;
                    write += 1;
                    prev = from;
                }
            }
        }
        offsets[n] = write as u32;
        postings.truncate(write);
        Self { offsets: offsets.into_boxed_slice(), targets: postings.into_boxed_slice() }
    }
}

#[test]
fn csr_edge_postings_preserve_order_dedup_and_override() {
    let rels = ["a.rs", "b.rs", "c.rs"];
    let pos = |r: &str| rels.iter().position(|&x| x == r).map(|i| i as u32);
    let edges = vec![vec!["c.rs".to_owned(), "b.rs".to_owned(), "c.rs".to_owned(), "a.rs".to_owned()], vec!["c.rs".to_owned()], vec![]];
    let fwd = EdgePostings::build_forward_from_rels(3, &edges, pos);
    assert_eq!(fwd.slice(0), &[2, 1]);
    assert_eq!(fwd.slice(1), &[2]);
    assert_eq!(fwd.slice(2), &[] as &[u32]);

    let updated = EdgePostings::build_forward_with_overrides(&fwd, 3, &[(1, vec![0])]);
    assert_eq!(updated.slice(0), &[2, 1]);
    assert_eq!(updated.slice(1), &[0]);
    assert_eq!(updated.slice(2), &[] as &[u32]);

    let remapped = fwd.remap(&[0, u32::MAX, 1], 2);
    assert_eq!(remapped.slice(0), &[1]);
    assert_eq!(remapped.slice(1), &[] as &[u32]);
}
