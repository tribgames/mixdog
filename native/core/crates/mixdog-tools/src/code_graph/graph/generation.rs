//! Building a graph generation: the first one, a refresh carrying unchanged records, explicit file sets and
//! reparsed subsets, and assembling the result.

use super::decoded::{base_word_refs, links_alike, node_from_snapshot, settled_stamp, verified_from_decoded};
use super::index::distinct_callees;
use super::link::link_stable;
use super::parse::{parse_entries, parse_record};
use super::*;

/// What one file became in a generation.
pub(super) enum Slot {
    Node(Node),
    /// Its bytes changed while they were read: it is not in the graph this time.
    Unverified(String),
}

struct Reparsed {
    origin: Arc<Origin>,
    nodes: Vec<Node>,
    unverified: Vec<String>,
    raw_imports_changed: bool,
    meta_changed: bool,
    upserted_rels: Vec<String>,
    removed_rels: Vec<String>,
    reparsed_indices: Vec<usize>,
}

/// What a generation processed of the hints: a file with a node was parsed now or vouched for by its artifact's
/// receipt; a file with no entry in the inventory contributes no record; an unverified one earns nothing.
fn processed_hints(hints: &Receipts, nodes: &[Node], entries: &[Entry]) -> Receipts {
    if hints.is_empty() {
        return Receipts::new();
    }
    let mut hinted_in_inventory: HashSet<&str> = HashSet::new();
    let mut rel_to_hinted_id: HashMap<&str, &str> = HashMap::new();
    for entry in entries {
        if hints.contains_key(entry.identity.as_str()) {
            hinted_in_inventory.insert(entry.identity.as_str());
            rel_to_hinted_id.insert(entry.rel.as_str(), entry.identity.as_str());
        }
    }
    let mut hinted_with_node: HashSet<&str> = HashSet::new();
    if !rel_to_hinted_id.is_empty() {
        for node in nodes {
            if let Some(&id) = rel_to_hinted_id.get(node.rel.as_str()) {
                hinted_with_node.insert(id);
            }
        }
    }
    hints
        .iter()
        .filter(|(id, _)| hinted_with_node.contains(id.as_str()) || !hinted_in_inventory.contains(id.as_str()))
        .map(|(id, revision)| (id.clone(), *revision))
        .collect()
}

fn build_node_index(nodes: &[Node]) -> (hashbrown::HashTable<u32>, hashbrown::DefaultHashBuilder) {
    let hasher = hashbrown::DefaultHashBuilder::default();
    let mut index = hashbrown::HashTable::with_capacity(nodes.len());
    for (at, node) in nodes.iter().enumerate() {
        index.insert_unique(hasher.hash_one(node.rel.as_str()), at as u32, |&at| hasher.hash_one(nodes[at as usize].rel.as_str()));
    }
    (index, hasher)
}

fn position_in(nodes: &[Node], index: &hashbrown::HashTable<u32>, hasher: &hashbrown::DefaultHashBuilder, rel: &str) -> Option<u32> {
    index.find(hasher.hash_one(rel), |&at| nodes[at as usize].rel == rel).copied()
}

/// Whether anything but its own imports changed that the resolver reads of a file: every file's edges may differ then.
fn resolves_differently(was: &Record, now: &Record) -> bool {
    was.lang != now.lang || was.package_name != now.package_name || was.namespace_name != now.namespace_name || was.top_level_types != now.top_level_types
}

/// The links the disk's copy of a graph holds, its edges by node.
struct StoredLinks {
    toc_rels: Vec<String>,
    live_rels: Vec<String>,
    /// `None`: what the resolver reads of the file is not what those edges were made from.
    edges: Vec<Option<DecodedEdges>>,
    inputs: Option<Vec<ObservedInput>>,
    at: Option<StoredAt>,
}

/// The files of a first generation, by entry, as they are found on the disk or parsed.
struct FirstFiles {
    slots: Vec<Option<(Slot, Option<DecodedEdges>)>>,
    /// The root's disk copy does not hold the entry's file as it is.
    touched: Vec<bool>,
    reused: usize,
    parsed: usize,
    verified: usize,
}

impl FirstFiles {
    /// Fewer files than this without a record are parsed in less than another root's snapshot is read (some 150 ms).
    const WORTH_ADOPTING: usize = 100;

    fn new(entries: usize) -> Self {
        Self { slots: (0..entries).map(|_| None).collect(), touched: vec![false; entries], reused: 0, parsed: 0, verified: 0 }
    }

    /// Takes in cached records whose digest is to be checked; one that is not of the file's bytes is parsed from them.
    fn verify(
        &mut self,
        root: &Path,
        entries: &[Entry],
        records: Vec<(usize, DecodedRecord)>,
        base_words: &PackedWords,
        origin: &Arc<Origin>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), String> {
        type Checked = (usize, Option<(Record, Option<DecodedEdges>, bool)>);
        let one = |(idx, rec): (usize, DecodedRecord)| -> Result<Checked, String> {
            check_cancelled(cancel)?;
            Ok((idx, verified_from_decoded(root, &entries[idx], rec, base_words, origin)?))
        };
        self.verified += records.len();
        let checked: Vec<Checked> = if records.len() > 32 {
            records.into_par_iter().map(one).collect::<Result<_, _>>()?
        } else {
            records.into_iter().map(one).collect::<Result<_, _>>()?
        };
        for (idx, found) in checked {
            let rel = entries[idx].rel.clone();
            self.slots[idx] = Some(match found {
                Some((record, edges, reused)) => {
                    if reused {
                        self.reused += 1;
                    } else {
                        self.parsed += 1;
                        self.touched[idx] = true;
                    }
                    (Slot::Node(Node::of(rel, Arc::new(record), origin)), edges)
                }
                None => (Slot::Unverified(rel), None),
            });
        }
        Ok(())
    }

    /// Takes the records of the entries `missing` from the graphs of the same repository's other folders and worktrees,
    /// for the files that hold the same bytes there. What is still missing.
    fn adopt(
        &mut self,
        root: &Path,
        entries: &[Entry],
        mut missing: Vec<usize>,
        cache: &GraphCache,
        origin: &Arc<Origin>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<usize>, String> {
        if missing.len() < Self::WORTH_ADOPTING {
            return Ok(missing);
        }
        for donor in cache.donors(root) {
            check_cancelled(cancel)?;
            let wanted: HashMap<String, usize> = missing.iter().filter_map(|&idx| Some((donor.rel_of(&entries[idx].rel)?, idx))).collect();
            if wanted.is_empty() {
                continue;
            }
            let size_is = |idx: usize, size: u64| entries[idx].stamp.is_some_and(|(now, _)| now == size);
            let loading = std::time::Instant::now();
            let snap = cache
                .stream_donor(&donor, &|rel: &str, size: u64, _: u64, has_digest: bool| has_digest && wanted.get(rel).is_some_and(|&idx| size_is(idx, size)));
            super::super::cache::note(|t| t.cache_load_ms += super::super::cache::elapsed_ms(loading));
            let Some(snap) = snap else { continue };
            let records: Vec<(usize, DecodedRecord)> = snap.records.into_iter().map(|(rel, rec)| (wanted[&rel], rec)).collect();
            let adopted: Vec<usize> = records.iter().map(|(idx, _)| *idx).collect();
            self.verify(root, entries, records, &snap.base_words, origin, cancel)?;
            for idx in adopted {
                self.touched[idx] = true;
                // Its links were made over the other root's files.
                if let Some((_, edges)) = &mut self.slots[idx] {
                    *edges = None;
                }
            }
            missing.retain(|&idx| self.slots[idx].is_none());
            if missing.len() < Self::WORTH_ADOPTING {
                break;
            }
        }
        Ok(missing)
    }
}

impl Graph {
    /// The whole project under `root`, minus the nested project roots in `excluded` (a federated
    /// child never re-indexes a sibling that owns its own graph).
    ///
    /// Files whose size and modification time match the cache's copy are not parsed again; a
    /// whole-tree build that changed anything is staged for the cache's next flush.
    #[cfg(test)]
    pub fn build(root: &Path, excluded: &[PathBuf], cache: &GraphCache) -> Result<Arc<Graph>, String> {
        // The hints before the inventory, as a refresh takes them (`GraphCache::reconcile`).
        let key = identity_key(root)?;
        let hints = if excluded.is_empty() { cache.ledger().snapshot(&key) } else { Receipts::new() };
        let (entries, dir_snapshot) = Self::inventory_with_snapshot(root, &key, excluded, None)?;
        let (graph, _) = Self::generation(root, &key, &entries, None, &hints, excluded.is_empty().then_some(cache), dir_snapshot, None)?;
        if excluded.is_empty() && !graph.unchanged {
            cache.stage_graph(root, key, graph.clone(), graph.receipts.clone());
        }
        Ok(graph)
    }

    /// The first generation of a scoped build of `root` over `entries`, every file parsed (as [`build`](Self::build) of a scope):
    /// the scope has no disk copy to start from.
    pub(in crate::code_graph) fn scoped(
        root: &Path,
        key: &str,
        entries: &[Entry],
        dir_snapshot: Option<Arc<DirSnapshot>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Arc<Graph>, String> {
        Self::generation(root, key, entries, None, &Receipts::new(), None, dir_snapshot, cancel).map(|(g, _)| g)
    }

    /// The first generation of `root`'s graph over `entries`, streamed from the disk store where
    /// records still match and are vouched for by `hints`.
    pub(in crate::code_graph) fn first(
        root: &Path,
        key: &str,
        entries: &[Entry],
        hints: &Receipts,
        cache: &GraphCache,
        dir_snapshot: Option<Arc<DirSnapshot>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Arc<Graph>, Option<PersistDelta>), String> {
        Self::generation(root, key, entries, None, hints, Some(cache), dir_snapshot, cancel)
    }

    /// The next generation over `entries`: carries unchanged records, re-parses only modified or
    /// hinted files, incrementally re-links when possible, and returns a [`PersistDelta`] for
    /// append-only delta persistence.
    pub(in crate::code_graph) fn refreshed(
        &self,
        key: &str,
        entries: &[Entry],
        hints: &Receipts,
        cache: &GraphCache,
        dir_snapshot: Option<Arc<DirSnapshot>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Arc<Graph>, Option<PersistDelta>), String> {
        Self::generation(&self.origin.root, key, entries, Some(self), hints, Some(cache), dir_snapshot, cancel)
    }

    #[allow(clippy::too_many_arguments, reason = "central generation builder")]
    fn generation(
        root: &Path,
        key: &str,
        entries: &[Entry],
        base: Option<&Graph>,
        hints: &Receipts,
        cache: Option<&GraphCache>,
        dir_snapshot: Option<Arc<DirSnapshot>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Arc<Graph>, Option<PersistDelta>), String> {
        check_cancelled(cancel)?;
        let origin = match (base, cache) {
            (Some(base), _) => base.origin.successor(),
            (None, Some(cache)) => Origin::new(root, Some(cache.ledger())),
            (None, None) => Origin::new(root, None),
        };
        let vouched = |entry: &Entry, receipts: &Receipts| {
            [entry.identity.as_str(), Ledger::UNKNOWN].iter().all(|id| hints.get(*id).is_none_or(|revision| receipts.get(*id) == Some(revision)))
        };

        let mut nodes: Vec<Node> = Vec::with_capacity(entries.len());
        let mut unverified: Vec<String> = Vec::new();
        let mut stored: Option<StoredLinks> = None;

        let mut upserted_rels: Vec<String> = Vec::new();
        let mut removed_rels: Vec<String> = Vec::new();
        let mut reparsed_indices: Vec<usize> = Vec::new();
        let mut added_or_removed = false;
        let mut meta_changed = false;
        let mut raw_imports_changed = false;

        if let Some(base) = base {
            let mut seen_old = vec![false; base.nodes.len()];
            let mut carried_files_count = 0usize;
            let started = std::time::Instant::now();
            let mut to_parse: Vec<usize> = Vec::new();
            let mut slots: Vec<Option<Slot>> = (0..entries.len()).map(|_| None).collect();
            for (idx, entry) in entries.iter().enumerate() {
                if let Some(old_idx) = base.node_index(entry.rel.as_str()) {
                    seen_old[old_idx] = true;
                    let node = &base.nodes[old_idx];
                    if entry.stamp.is_some() && node.lang == entry.lang && node.fingerprint == entry.stamp && vouched(entry, &base.receipts) {
                        carried_files_count += 1;
                        slots[idx] = Some(Slot::Node(node.carried(&origin)));
                        continue;
                    }
                } else {
                    added_or_removed = true;
                }
                to_parse.push(idx);
            }
            for (old_idx, &seen) in seen_old.iter().enumerate() {
                if !seen {
                    removed_rels.push(base.nodes[old_idx].rel.clone());
                    added_or_removed = true;
                }
            }
            let parsed_slots = parse_entries(root, entries, &to_parse, &origin, cancel)?;
            check_cancelled(cancel)?;
            let parsed_count = to_parse.len();
            for (idx, slot) in parsed_slots {
                slots[idx] = Some(slot);
            }
            for slot in slots.into_iter().flatten() {
                match slot {
                    Slot::Node(node) => {
                        if let Some(prev) = base.node(node.rel.as_str()) {
                            if !Arc::ptr_eq(&node.record, &prev.record) {
                                upserted_rels.push(node.rel.clone());
                                if resolves_differently(&prev.record, &node.record) {
                                    meta_changed = true;
                                }
                                if node.raw_imports != prev.raw_imports {
                                    raw_imports_changed = true;
                                    reparsed_indices.push(nodes.len());
                                }
                            }
                        } else {
                            upserted_rels.push(node.rel.clone());
                            added_or_removed = true;
                        }
                        nodes.push(node);
                    }
                    Slot::Unverified(rel) => {
                        if base.node_index(rel.as_str()).is_some() {
                            removed_rels.push(rel.clone());
                        }
                        added_or_removed = true;
                        unverified.push(rel);
                    }
                }
            }
            super::super::cache::note(|t| {
                t.parse_ms += super::super::cache::elapsed_ms(started);
                t.reused += carried_files_count;
                t.parsed += parsed_count;
                t.omitted += unverified.len();
            });
        } else {
            let started = std::time::Instant::now();
            let mut first = FirstFiles::new(entries.len());
            let mut streamed = None;
            if let Some(cache) = cache {
                let wanted: HashSet<&str> = entries.iter().map(|e| e.rel.as_str()).collect();
                let loading = std::time::Instant::now();
                streamed = cache.stream_snapshot(root, Some(&|rel: &str, _: u64, _: u64, has_digest: bool| has_digest && wanted.contains(rel)));
                super::super::cache::note(|t| t.cache_load_ms += super::super::cache::elapsed_ms(loading));
            }
            let mut missing: Vec<usize> = (0..entries.len()).collect();
            if let Some(mut snap) = streamed {
                missing.clear();
                // As the cache has them: by their stamp, by their digest, and the ones to parse all the same.
                let mut fast: Vec<(usize, DecodedRecord)> = Vec::with_capacity(snap.records.len());
                let mut verify: Vec<(usize, DecodedRecord)> = Vec::new();
                let mut rewritten: Vec<(usize, DecodedRecord)> = Vec::new();
                for (idx, entry) in entries.iter().enumerate() {
                    let Some(rec) = snap.records.remove(&entry.rel) else {
                        missing.push(idx);
                        continue;
                    };
                    let same_stamp = Some((rec.size, rec.mtime_ns)) == entry.stamp;
                    if !vouched(entry, &snap.receipts) || entry.stamp.is_none_or(|(size, _)| size != rec.size) {
                        rewritten.push((idx, rec));
                    } else if same_stamp && (!snap.foreign || settled_stamp(rec.read_at_ms, rec.mtime_ns)) {
                        fast.push((idx, rec));
                    } else {
                        first.touched[idx] = !same_stamp;
                        verify.push((idx, rec));
                    }
                }
                snap.records = HashMap::new();

                let ref_counts = base_word_refs(&fast, snap.base_words.len());
                let (remap, is_identity) = origin.words_write().bulk_acquire(&snap.base_words, &ref_counts);
                drop(ref_counts);
                first.reused += fast.len();
                for (idx, rec) in fast {
                    let (node, edges) = node_from_snapshot(rec, &entries[idx], &remap, is_identity, &origin);
                    first.slots[idx] = Some((Slot::Node(node), Some(edges)));
                }
                drop(remap);
                first.verify(root, entries, verify, &snap.base_words, &origin, cancel)?;

                let indices: Vec<usize> = rewritten.iter().map(|(idx, _)| *idx).collect();
                let mut parsed: HashMap<usize, Slot> = parse_entries(root, entries, &indices, &origin, cancel)?.into_iter().collect();
                first.parsed += indices.len();
                for (idx, rec) in rewritten {
                    let Some(slot) = parsed.remove(&idx) else { continue };
                    let edges = matches!(&slot, Slot::Node(node) if links_alike(&rec, &node.record)).then_some(rec.resolved_imports);
                    first.touched[idx] = true;
                    first.slots[idx] = Some((slot, edges));
                }
                stored = Some(StoredLinks {
                    toc_rels: snap.toc_rels,
                    live_rels: snap.live_rels,
                    edges: Vec::with_capacity(entries.len()),
                    inputs: snap.persisted_inputs,
                    at: snap.at,
                });
            }
            if let Some(cache) = cache {
                missing = first.adopt(root, entries, missing, cache, &origin, cancel)?;
            }
            check_cancelled(cancel)?;
            first.parsed += missing.len();
            for (idx, slot) in parse_entries(root, entries, &missing, &origin, cancel)? {
                first.touched[idx] = true;
                first.slots[idx] = Some((slot, None));
            }

            for ((slot, edges), touched) in first.slots.into_iter().zip(first.touched).filter_map(|(slot, touched)| Some((slot?, touched))) {
                match slot {
                    Slot::Node(node) => {
                        if touched {
                            upserted_rels.push(node.rel.clone());
                        }
                        if let Some(stored) = &mut stored {
                            stored.edges.push(edges);
                        }
                        nodes.push(node);
                    }
                    Slot::Unverified(rel) => unverified.push(rel),
                }
            }
            super::super::cache::note(|t| {
                t.parse_ms += super::super::cache::elapsed_ms(started);
                t.reused += first.reused;
                t.parsed += first.parsed;
                t.omitted += unverified.len();
                t.verified += first.verified;
            });
        }

        check_cancelled(cancel)?;
        origin.words_write().settle();
        let receipts = processed_hints(hints, &nodes, entries);

        let (index, hasher) = build_node_index(&nodes);
        let position = |rel: &str| position_in(&nodes, &index, &hasher, rel);
        let mut carried_resolver = ResolverCache::default();
        // The files whose edges alone changed, when the links were made again over what `base` or the disk holds.
        let mut relinked_rels: Option<Vec<String>> = None;
        let mut from: Option<StoredCell> = base.map(|base| base.stored.clone());
        let mut stored_edges: Option<EdgePostings> = None;
        let mut stored_inputs: Option<Vec<ObservedInput>> = None;
        // By node, whether the disk holds an edge of it to a file that is gone.
        let mut lost: Vec<bool> = Vec::new();
        if let Some(StoredLinks { toc_rels, live_rels, edges, inputs, at }) = stored {
            from = at.map(|at| Arc::new(at.into()));
            removed_rels = live_rels.into_iter().filter(|rel| position(rel).is_none()).collect();
            added_or_removed |= !removed_rels.is_empty() || !unverified.is_empty();
            let stands = !added_or_removed && edges.iter().all(Option::is_some);
            let toc_to_node: Vec<u32> = toc_rels.iter().map(|rel| position(rel).unwrap_or(u32::MAX)).collect();
            if inputs.is_some() {
                lost = edges
                    .iter()
                    .map(|edges| match edges {
                        Some(DecodedEdges::Base(ids)) => ids.iter().any(|&id| toc_to_node[id as usize] == u32::MAX),
                        Some(DecodedEdges::Delta(rels)) => rels.iter().any(|rel| position(rel).is_none()),
                        None => true,
                    })
                    .collect();
                stored_edges = Some(EdgePostings::build_forward_from_decoded(nodes.len(), &edges, &toc_to_node, position));
                stored_inputs = inputs.filter(|inputs| stands && inputs.iter().all(ObservedInput::is_current));
            }
        }
        let (forward, reverse, inputs): (Arc<EdgePostings>, Arc<EdgePostings>, Arc<Vec<ObservedInput>>) = if let Some(base) = base
            && !added_or_removed
            && !meta_changed
            && unverified.is_empty()
            && nodes.len() == base.nodes.len()
            && nodes.iter().zip(&base.nodes).all(|(a, b)| a.rel == b.rel)
            && base.resolver_inputs_current()
        {
            let (fwd, rev, resolver) = base.relink_reparsed_edges(&nodes, &reparsed_indices, raw_imports_changed, cancel)?;
            carried_resolver = resolver;
            (fwd, rev, base.inputs.clone())
        } else if let Some(inputs) = stored_inputs
            && let Some(edges) = stored_edges.take()
        {
            let forward = Arc::new(edges);
            let reverse = Arc::new(EdgePostings::build_reverse(&nodes, &forward));
            (forward, reverse, Arc::new(inputs))
        } else {
            let started = std::time::Instant::now();
            let (rel_edges, linked_inputs) = link_stable(root, &nodes, cancel)?;
            super::super::cache::note(|t| t.link_ms += super::super::cache::elapsed_ms(started));
            let forward = Arc::new(EdgePostings::build_forward_from_rels(nodes.len(), &rel_edges, position));
            drop(rel_edges);
            relinked_rels = Some(match (base, &stored_edges) {
                (Some(base), _) => base.relinked_in(&nodes, position, &forward, &upserted_rels),
                (None, stored) => {
                    let upserted: HashSet<&str> = upserted_rels.iter().map(String::as_str).collect();
                    let differs = |at: usize| lost.get(at) != Some(&false) || stored.as_ref().is_none_or(|was| was.slice(at) != forward.slice(at));
                    (0..nodes.len()).filter(|&at| !upserted.contains(nodes[at].rel.as_str()) && differs(at)).map(|at| nodes[at].rel.clone()).collect()
                }
            });
            let reverse = Arc::new(EdgePostings::build_reverse(&nodes, &forward));
            (forward, reverse, Arc::new(linked_inputs))
        };

        check_cancelled(cancel)?;
        let delta = from.map(|from| PersistDelta { from, upserted_rels, removed_rels, relinked_rels });
        let unchanged = base.is_none() && delta.as_ref().is_some_and(PersistDelta::is_empty);

        let started = std::time::Instant::now();
        let mut graph = Self::assemble_with(nodes, index, hasher, forward, reverse, origin);
        graph.unverified = unverified;
        graph.unchanged = unchanged;
        if unchanged && let Some(delta) = &delta {
            graph.stored = delta.from.clone();
        }
        graph.inputs_bytes = observed_inputs_heap_bytes(&inputs);
        graph.inputs = inputs;
        graph.dir_snapshot = Mutex::new(if graph.unverified.is_empty() { dir_snapshot } else { None });
        graph.resolver = Mutex::new(carried_resolver);
        graph.signature = inventory_signature(entries);
        graph.receipts = receipts;
        if let Some(base) = base {
            graph.views = Mutex::new(base.views().clone());
        }
        if let Some(cache) = cache {
            graph.attach_lookups(key, base, cache);
        }
        super::super::cache::note(|t| t.assemble_ms += super::super::cache::elapsed_ms(started));
        Ok((Arc::new(graph), delta))
    }

    fn attach_lookups(&mut self, key: &str, base: Option<&Graph>, cache: &GraphCache) {
        let carried_lookups = base.and_then(|b| cache.carry_lookups(key, b.signature, self.signature));
        let lookups = match carried_lookups {
            Some(lookups) => lookups,
            None => {
                let measured = || self.resident_bytes(key, self.unchanged);
                let lookups = cache.lookups_for(key, self.signature, measured);
                // The query starts: it awaits the graph's token index (symbol-index.mjs `_ensureTokenIndex`), which a
                // prune from here on counts.
                lookups.lock().unwrap_or_else(std::sync::PoisonError::into_inner).queried = true;
                lookups
            }
        };
        for node in &self.nodes {
            let _ = node.runtime.set(lookups.clone());
        }
        self.lookups = lookups;
    }

    /// A small explicit set of files on their own, rooted at `root`, without walking the project
    /// or linking edges. Returns `Ok(None)` when any file is outside `root`, unsupported, or over
    /// `MAX_FILE_BYTES`, so the caller can fall back to the full graph.
    pub(in crate::code_graph) fn build_files(root: &Path, files: &[PathBuf], cancel: Option<&AtomicBool>) -> Result<Option<Graph>, String> {
        check_cancelled(cancel)?;
        if files.is_empty() {
            return Ok(None);
        }
        let mut targets: Vec<(PathBuf, String, &'static str)> = Vec::with_capacity(files.len());
        let mut seen = HashSet::new();
        for file in files {
            check_cancelled(cancel)?;
            let Some(lang) = file.extension().and_then(|s| s.to_str()).and_then(lang_for).map(lang_static) else {
                return Ok(None);
            };
            let Ok(meta) = std::fs::metadata(file) else { return Ok(None) };
            if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
                return Ok(None);
            }
            let (path, rel) = match file.strip_prefix(root) {
                Ok(relative) => (file.clone(), relative.to_string_lossy().replace('\\', "/")),
                Err(_) => {
                    let rel = super::super::dispatch::display_rel(file, root);
                    if rel.is_empty() || Path::new(&rel).is_absolute() {
                        return Ok(None);
                    }
                    (root.join(&rel), rel)
                }
            };
            if seen.insert(rel.clone()) {
                targets.push((path, rel, lang));
            }
        }
        let origin = Origin::new(root, None);
        let started = std::time::Instant::now();
        let parse_one = |(path, rel, lang): &(PathBuf, String, &'static str)| -> Result<Slot, String> {
            check_cancelled(cancel)?;
            match parse_record(root, path, lang, &origin)? {
                Some(record) => Ok(Slot::Node(Node::of(rel.clone(), Arc::new(record), &origin))),
                None => Ok(Slot::Unverified(rel.clone())),
            }
        };
        let made: Vec<Slot> = if targets.len() > 4 {
            targets.par_iter().map(parse_one).collect::<Result<Vec<_>, _>>()?
        } else {
            targets.iter().map(parse_one).collect::<Result<Vec<_>, _>>()?
        };
        check_cancelled(cancel)?;
        let mut nodes = Vec::with_capacity(made.len());
        let mut unverified = Vec::new();
        for slot in made {
            match slot {
                Slot::Node(node) => nodes.push(node),
                Slot::Unverified(rel) => unverified.push(rel),
            }
        }
        super::super::cache::note(|t| {
            t.parse_ms += super::super::cache::elapsed_ms(started);
            t.parsed += nodes.len();
            t.omitted += unverified.len();
        });
        origin.words_write().settle();
        let mut graph = Self::assemble_unlinked(nodes, origin);
        graph.unverified = unverified;
        Ok(Some(graph))
    }

    fn reparse_nodes(&self, target_set: &HashSet<&str>, carry_imports: bool, cancel: Option<&AtomicBool>) -> Result<Reparsed, String> {
        check_cancelled(cancel)?;
        let origin = self.origin.successor();
        let started = std::time::Instant::now();
        let mut nodes = Vec::with_capacity(self.nodes.len());
        let mut unverified: Vec<String> = self.unverified.iter().filter(|rel| !target_set.contains(rel.as_str())).cloned().collect();
        let mut raw_imports_changed = false;
        let mut meta_changed = false;
        let mut upserted_rels = Vec::new();
        let mut removed_rels = Vec::new();
        let mut reparsed_indices = Vec::new();
        let (mut reused, mut parsed, mut omitted) = (0usize, 0usize, 0usize);

        for node in &self.nodes {
            if !target_set.contains(node.rel.as_str()) {
                nodes.push(node.carried(&origin));
                reused += 1;
                continue;
            }
            check_cancelled(cancel)?;
            let path = self.origin.root.join(&node.rel);
            let eligible = std::fs::symlink_metadata(&path).ok().is_some_and(|m| m.is_file() && m.len() <= MAX_FILE_BYTES);
            if !eligible {
                meta_changed = true;
                removed_rels.push(node.rel.clone());
                continue;
            }
            parsed += 1;
            match parse_record(&self.origin.root, &path, node.lang, &origin)? {
                Some(record) => {
                    if carry_imports {
                        if resolves_differently(&node.record, &record) {
                            meta_changed = true;
                        }
                        if record.raw_imports != node.raw_imports {
                            raw_imports_changed = true;
                            reparsed_indices.push(nodes.len());
                        }
                    }
                    upserted_rels.push(node.rel.clone());
                    nodes.push(Node::of(node.rel.clone(), Arc::new(record), &origin));
                }
                None => {
                    unverified.push(node.rel.clone());
                    removed_rels.push(node.rel.clone());
                    meta_changed = true;
                    omitted += 1;
                }
            }
        }
        check_cancelled(cancel)?;
        super::super::cache::note(|t| {
            t.parse_ms += super::super::cache::elapsed_ms(started);
            t.reused += reused;
            t.parsed += parsed;
            t.omitted += omitted;
        });
        origin.words_write().settle();
        Ok(Reparsed { origin, nodes, unverified, raw_imports_changed, meta_changed, upserted_rels, removed_rels, reparsed_indices })
    }

    /// Re-parses only `rels` against the current generation, carrying over every other node's
    /// record and edges without walking the tree. Incrementally re-links only `rels` when only
    /// `raw_imports` changed, and re-links everything only when package/namespace/types/membership
    /// or manifests changed.
    pub(in crate::code_graph) fn reparse_subset(
        &self,
        key: &str,
        rels: &[String],
        hints: &Receipts,
        force_relink: bool,
        cache: Option<&GraphCache>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Arc<Graph>, PersistDelta), String> {
        let target_set: HashSet<&str> = rels.iter().map(String::as_str).collect();
        let Reparsed { origin, nodes, unverified, raw_imports_changed, meta_changed, upserted_rels, removed_rels, reparsed_indices } =
            self.reparse_nodes(&target_set, true, cancel)?;

        let (index, hasher) = build_node_index(&nodes);
        let mut carried_resolver = ResolverCache::default();
        let mut relinked_rels = None;
        let (forward, reverse, inputs) = if meta_changed || force_relink || !self.resolver_inputs_current() {
            let linking = std::time::Instant::now();
            let (rel_edges, linked) = link_stable(&self.origin.root, &nodes, cancel)?;
            super::super::cache::note(|t| t.link_ms += super::super::cache::elapsed_ms(linking));
            let forward = Arc::new(EdgePostings::build_forward_from_rels(nodes.len(), &rel_edges, |rel| position_in(&nodes, &index, &hasher, rel)));
            drop(rel_edges);
            relinked_rels = Some(self.relinked_in(&nodes, |rel| position_in(&nodes, &index, &hasher, rel), &forward, &upserted_rels));
            let reverse = Arc::new(EdgePostings::build_reverse(&nodes, &forward));
            (forward, reverse, Arc::new(linked))
        } else {
            let (fwd, rev, resolver) = self.relink_reparsed_edges(&nodes, &reparsed_indices, raw_imports_changed, cancel)?;
            carried_resolver = resolver;
            (fwd, rev, self.inputs.clone())
        };

        check_cancelled(cancel)?;
        let base_key = key.trim_end_matches('/');
        let mut receipts = self.receipts.clone();
        for rel in &target_set {
            let id = format!("{base_key}/{}", fold(rel));
            if unverified.iter().any(|u| u == rel) {
                receipts.remove(&id);
            } else if let Some(&rev) = hints.get(&id) {
                receipts.insert(id, rev);
            }
        }
        let signature = signature_of(nodes.iter().map(|n| (n.rel.as_str(), n.fingerprint)));

        let assembling = std::time::Instant::now();
        let keep_snapshot = removed_rels.is_empty() && unverified.is_empty();
        let mut graph = Self::assemble_with(nodes, index, hasher, forward, reverse, origin);
        if relinked_rels.is_none() && !self.omitted_import_sources.is_empty() {
            graph.omitted_import_sources =
                self.omitted_import_sources.iter().copied().filter(|idx| reparsed_indices.binary_search(&(*idx as usize)).is_err()).collect();
        }
        graph.unverified = unverified;
        graph.unchanged = false;
        graph.inputs_bytes = observed_inputs_heap_bytes(&inputs);
        graph.inputs = inputs;
        graph.dir_snapshot = Mutex::new(if keep_snapshot { self.current_dir_snapshot() } else { None });
        graph.resolver = Mutex::new(carried_resolver);
        graph.signature = signature;
        graph.receipts = receipts;
        graph.views = Mutex::new(self.views().clone());
        if let Some(cache) = cache {
            graph.attach_lookups(key, Some(self), cache);
        }
        super::super::cache::note(|t| t.assemble_ms += super::super::cache::elapsed_ms(assembling));
        Ok((Arc::new(graph), PersistDelta { from: self.stored.clone(), upserted_rels, removed_rels, relinked_rels }))
    }

    /// The files, not in `upserted`, whose imports resolve in `forward` (over `nodes`) to others than they did in this
    /// generation; one that is gone counts, as the disk holds that edge still and a file of its name may come again.
    fn relinked_in(&self, nodes: &[Node], position: impl Fn(&str) -> Option<u32>, forward: &EdgePostings, upserted: &[String]) -> Vec<String> {
        let upserted: HashSet<&str> = upserted.iter().map(String::as_str).collect();
        let to_new: Vec<u32> = self.nodes.iter().map(|node| position(&node.rel).unwrap_or(u32::MAX)).collect();
        let was = |from: usize| self.forward.slice(from).iter().map(|&to| to_new[to as usize]);
        (0..self.nodes.len())
            .filter(|&from| to_new[from] != u32::MAX && !upserted.contains(self.nodes[from].rel.as_str()))
            .filter(|&from| !was(from).eq(forward.slice(to_new[from] as usize).iter().copied()))
            .map(|from| nodes[to_new[from] as usize].rel.clone())
            .collect()
    }

    /// This graph's files under its folder `prefix`, as the graph of a call whose cwd is that folder, `root`: the same
    /// records under the folder's own rels, linked over its files alone as an index of the folder is. Kept with this graph
    /// and answered from while the folder's files stand; `relink`: a file its resolver looked at changed.
    pub(in crate::code_graph) fn within(
        &self,
        root: &Path,
        key: &str,
        prefix: &str,
        relink: bool,
        cache: &GraphCache,
        cancel: Option<&AtomicBool>,
    ) -> Result<Arc<Graph>, String> {
        check_cancelled(cancel)?;
        let under = format!("{prefix}/");
        let members: Vec<(&str, &Node)> = self.nodes.iter().filter_map(|node| Some((node.rel.strip_prefix(&under)?, node))).collect();
        let unverified: Vec<String> = self.unverified.iter().filter_map(|rel| Some(rel.strip_prefix(&under)?.to_owned())).collect();
        let previous = self.views().iter().find(|(at, _)| at == prefix).map(|(_, view)| view.clone());
        // The view before, when it holds the same files and only what is in some of them may have changed.
        let previous = previous.filter(|view| {
            !view.source_stale()
                && view.unverified.is_empty()
                && unverified.is_empty()
                && view.nodes.len() == members.len()
                && view.nodes.iter().zip(&members).all(|(node, (rel, _))| node.rel == *rel)
        });
        let mut reparsed = Vec::new();
        let (mut links_alike, mut raw_imports_changed) = (!relink, false);
        if let Some(view) = &previous {
            for (at, (was, (_, now))) in view.nodes.iter().zip(&members).enumerate() {
                if Arc::ptr_eq(&was.record, &now.record) {
                    continue;
                }
                links_alike &= !resolves_differently(&was.record, &now.record);
                raw_imports_changed |= was.raw_imports != now.raw_imports;
                reparsed.push(at);
            }
            if reparsed.is_empty() && !relink {
                return Ok(view.clone());
            }
        }
        let origin = self.origin.folder(root);
        let nodes: Vec<Node> = members.iter().map(|(rel, node)| Node::of((*rel).to_owned(), node.record.clone(), &origin)).collect();
        let (index, hasher) = build_node_index(&nodes);
        let mut carried_resolver = ResolverCache::default();
        let (forward, reverse, inputs) = match &previous {
            Some(view) if links_alike && view.resolver_inputs_current() => {
                let (forward, reverse, resolver) = view.relink_reparsed_edges(&nodes, &reparsed, raw_imports_changed, cancel)?;
                carried_resolver = resolver;
                (forward, reverse, view.inputs.clone())
            }
            _ => {
                let linking = std::time::Instant::now();
                let (rel_edges, linked) = link_stable(root, &nodes, cancel)?;
                super::super::cache::note(|t| t.link_ms += super::super::cache::elapsed_ms(linking));
                let forward = Arc::new(EdgePostings::build_forward_from_rels(nodes.len(), &rel_edges, |rel| position_in(&nodes, &index, &hasher, rel)));
                let reverse = Arc::new(EdgePostings::build_reverse(&nodes, &forward));
                (forward, reverse, Arc::new(linked))
            }
        };
        check_cancelled(cancel)?;
        let assembling = std::time::Instant::now();
        let signature = signature_of(nodes.iter().map(|n| (n.rel.as_str(), n.fingerprint)));
        let mut graph = Self::assemble_with(nodes, index, hasher, forward, reverse, origin);
        graph.unverified = unverified;
        graph.inputs_bytes = observed_inputs_heap_bytes(&inputs);
        graph.inputs = inputs;
        graph.resolver = Mutex::new(carried_resolver);
        graph.signature = signature;
        graph.attach_lookups(key, previous.as_deref(), cache);
        super::super::cache::note(|t| t.assemble_ms += super::super::cache::elapsed_ms(assembling));
        let view = Arc::new(graph);
        let mut views = self.views();
        views.retain(|(at, _)| at != prefix);
        views.push((prefix.to_owned(), view.clone()));
        Ok(view)
    }

    /// Re-parses only `rels` on a standalone (`build_files`) graph without linking or caching.
    pub(in crate::code_graph) fn reparse_subset_standalone(&self, rels: &[String], cancel: Option<&AtomicBool>) -> Result<Arc<Graph>, String> {
        let target_set: HashSet<&str> = rels.iter().map(String::as_str).collect();
        let Reparsed { origin, nodes, unverified, .. } = self.reparse_nodes(&target_set, false, cancel)?;
        let mut graph = Self::assemble_unlinked(nodes, origin);
        graph.unverified = unverified;
        Ok(Arc::new(graph))
    }

    /// A view of this graph with persistently unstable files omitted into `unverified`, so the
    /// query can still answer for the rest of the project with a completeness warning.
    pub(in crate::code_graph) fn without_unverified(&self, drop_rels: &HashSet<String>) -> Arc<Graph> {
        let origin = self.origin.successor();
        let mut nodes = Vec::with_capacity(self.nodes.len().saturating_sub(drop_rels.len()));
        let mut old_to_new = vec![u32::MAX; self.nodes.len()];
        for (old_idx, node) in self.nodes.iter().enumerate() {
            if drop_rels.contains(&node.rel) {
                continue;
            }
            old_to_new[old_idx] = nodes.len() as u32;
            let carried = node.carried(&origin);
            let _ = carried.runtime.set(self.lookups.clone());
            nodes.push(carried);
        }
        let mut unverified = self.unverified.clone();
        let mut added: Vec<String> = drop_rels.iter().filter(|rel| !unverified.contains(*rel)).cloned().collect();
        added.sort();
        unverified.extend(added);
        let (index, hasher) = build_node_index(&nodes);
        let forward = Arc::new(self.forward.remap(&old_to_new, nodes.len()));
        let mut omitted_import_sources = Vec::new();
        for (old_idx, &new_idx) in old_to_new.iter().enumerate() {
            if new_idx != u32::MAX && self.has_resolved_imports(old_idx) && forward.slice(new_idx as usize).is_empty() {
                omitted_import_sources.push(new_idx);
            }
        }
        let reverse = Arc::new(EdgePostings::build_reverse(&nodes, &forward));
        let mut graph = Self::assemble_with(nodes, index, hasher, forward, reverse, origin);
        graph.omitted_import_sources = omitted_import_sources.into_boxed_slice();
        graph.unverified = unverified;
        graph.inputs = self.inputs.clone();
        graph.inputs_bytes = self.inputs_bytes;
        graph.signature = self.signature;
        graph.receipts = self.receipts.clone();
        graph.lookups = self.lookups.clone();
        Arc::new(graph)
    }

    fn assemble_unlinked(nodes: Vec<Node>, origin: Arc<Origin>) -> Graph {
        let (index, hasher) = build_node_index(&nodes);
        let empty = Arc::new(EdgePostings::empty(nodes.len()));
        Self::assemble_with(nodes, index, hasher, empty.clone(), empty, origin)
    }

    fn assemble_with(
        mut nodes: Vec<Node>,
        index: hashbrown::HashTable<u32>,
        hasher: hashbrown::DefaultHashBuilder,
        forward: Arc<EdgePostings>,
        reverse: Arc<EdgePostings>,
        origin: Arc<Origin>,
    ) -> Graph {
        nodes.shrink_to_fit();
        let slot_count = origin.words_read().slot_count();
        let token_index = WordPostings::build(&nodes, slot_count, |node| node.tokens.iter().copied());
        let call_index = WordPostings::build(&nodes, slot_count, distinct_callees);
        let symbol_index = SymbolIndex::build(&nodes);
        Graph {
            nodes,
            index,
            hasher,
            forward,
            omitted_import_sources: Box::new([]),
            reverse,
            token_index,
            call_index,
            symbol_index,
            unverified: Vec::new(),
            receipts: Receipts::new(),
            unchanged: false,
            stored: StoredCell::default(),
            lookups: Lookups::default(),
            signature: 0,
            inputs: Arc::default(),
            inputs_bytes: 0,
            dir_snapshot: Mutex::new(None),
            resolver: Mutex::default(),
            exposing: super::super::exports::ExposingCache::default(),
            views: Mutex::default(),
            considered: std::sync::atomic::AtomicU64::new(0),
            origin,
        }
    }
}
