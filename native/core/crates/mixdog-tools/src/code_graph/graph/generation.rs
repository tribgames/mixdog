//! Building a graph generation: the first one, a refresh carrying unchanged records, explicit file sets and
//! reparsed subsets, and assembling the result.

use super::decoded::{base_word_refs, node_from_snapshot, settled_stamp, verified_from_decoded};
use super::index::distinct_callees;
use super::link::link_stable_with_index;
use super::parse::{parse_all, parse_entries, parse_record};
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
    let in_graph: HashSet<&str> = nodes.iter().map(|node| node.rel.as_str()).collect();
    let in_inventory: HashSet<&str> = entries.iter().map(|entry| entry.identity.as_str()).collect();
    let with_node: HashSet<&str> = entries.iter().filter(|entry| in_graph.contains(entry.rel.as_str())).map(|entry| entry.identity.as_str()).collect();
    hints
        .iter()
        .filter(|(id, _)| with_node.contains(id.as_str()) || !in_inventory.contains(id.as_str()))
        .map(|(id, revision)| (id.clone(), *revision))
        .collect()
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
        use std::sync::atomic::AtomicUsize;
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
        let mut persisted_inputs: Option<Vec<ObservedInput>> = None;
        let mut carried_files_count = 0usize;
        let mut from_disk_count = 0usize;
        let mut parsed_count = 0usize;
        let mut verified_count = 0usize;
        let mut whole_set_cached = false;
        let mut previous_total = 0usize;

        let mut upserted_rels: Vec<String> = Vec::new();
        let mut removed_rels: Vec<String> = Vec::new();
        let mut reparsed_indices: Vec<usize> = Vec::new();
        let mut added_or_removed = false;
        let mut meta_changed = false;
        let mut raw_imports_changed = false;

        if let Some(base) = base {
            let old: HashMap<&str, &Node> = base.nodes.iter().map(|n| (n.rel.as_str(), n)).collect();
            let new_rels: HashSet<&str> = entries.iter().map(|e| e.rel.as_str()).collect();
            for node in &base.nodes {
                if !new_rels.contains(node.rel.as_str()) {
                    removed_rels.push(node.rel.clone());
                    added_or_removed = true;
                }
            }
            let started = std::time::Instant::now();
            let mut to_parse: Vec<usize> = Vec::new();
            let mut slots: Vec<Option<Slot>> = (0..entries.len()).map(|_| None).collect();
            for (idx, entry) in entries.iter().enumerate() {
                if let Some(&node) = old.get(entry.rel.as_str())
                    && entry.stamp.is_some()
                    && node.lang == entry.lang
                    && node.fingerprint == entry.stamp
                    && vouched(entry, &base.receipts)
                {
                    carried_files_count += 1;
                    let mut carried = Node::of(node.record.clone(), &origin);
                    carried.resolved_imports = node.resolved_imports.clone();
                    slots[idx] = Some(Slot::Node(carried));
                } else {
                    if !old.contains_key(entry.rel.as_str()) {
                        added_or_removed = true;
                    }
                    to_parse.push(idx);
                }
            }
            let parsed_slots = parse_entries(root, entries, &to_parse, &origin, cancel)?;
            check_cancelled(cancel)?;
            parsed_count = to_parse.len();
            for (idx, slot) in parsed_slots {
                slots[idx] = Some(slot);
            }
            for slot in slots.into_iter().flatten() {
                match slot {
                    Slot::Node(mut node) => {
                        if let Some(prev) = old.get(node.rel.as_str()) {
                            if !Arc::ptr_eq(&node.record, &prev.record) {
                                upserted_rels.push(node.rel.clone());
                                if node.lang != prev.lang
                                    || node.package_name != prev.package_name
                                    || node.namespace_name != prev.namespace_name
                                    || node.top_level_types != prev.top_level_types
                                {
                                    meta_changed = true;
                                }
                                if node.raw_imports != prev.raw_imports {
                                    raw_imports_changed = true;
                                } else {
                                    node.resolved_imports = prev.resolved_imports.clone();
                                }
                                reparsed_indices.push(nodes.len());
                            }
                        } else {
                            upserted_rels.push(node.rel.clone());
                            added_or_removed = true;
                            reparsed_indices.push(nodes.len());
                        }
                        nodes.push(node);
                    }
                    Slot::Unverified(rel) => {
                        if old.contains_key(rel.as_str()) {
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
            let streamed = match cache {
                Some(cache) => {
                    let started = std::time::Instant::now();
                    let stamps: HashMap<&str, (u64, u64)> = entries.iter().filter_map(|e| e.stamp.map(|st| (e.rel.as_str(), st))).collect();
                    let snap = cache.stream_snapshot(
                        root,
                        Some(&|rel: &str, size: u64, mtime_ns: u64, has_digest: bool| {
                            has_digest && stamps.get(rel).is_some_and(|&(es, em)| es == size && em == mtime_ns)
                        }),
                    );
                    super::super::cache::note(|t| t.cache_load_ms += super::super::cache::elapsed_ms(started));
                    snap
                }
                None => None,
            };

            let started = std::time::Instant::now();
            if let Some(mut snap) = streamed {
                whole_set_cached = snap.total_files > 0;
                previous_total = snap.total_files;
                persisted_inputs = snap.persisted_inputs.take();

                let mut fast_disk: Vec<(usize, DecodedRecord)> = Vec::with_capacity(snap.records.len());
                let mut verify_disk: Vec<(usize, DecodedRecord)> = Vec::new();
                let mut to_parse: Vec<usize> = Vec::new();

                for (idx, entry) in entries.iter().enumerate() {
                    let hit = if vouched(entry, &snap.receipts) {
                        snap.records.remove(&entry.rel).filter(|rec| Some((rec.size, rec.mtime_ns)) == entry.stamp && rec.has_digest)
                    } else {
                        None
                    };
                    match hit {
                        Some(rec) if snap.foreign && !settled_stamp(rec.read_at_ms, rec.mtime_ns) => verify_disk.push((idx, rec)),
                        Some(rec) => fast_disk.push((idx, rec)),
                        None => to_parse.push(idx),
                    }
                }

                let ref_counts = base_word_refs(&fast_disk, snap.base_words.len());
                let (remap, is_identity) = origin.words().bulk_acquire(&snap.base_words, &ref_counts);

                let mut slots: Vec<Option<Slot>> = (0..entries.len()).map(|_| None).collect();
                for (idx, rec) in fast_disk {
                    slots[idx] = Some(Slot::Node(node_from_snapshot(rec, &entries[idx], &remap, is_identity, &origin)));
                    from_disk_count += 1;
                }

                let base_words = &snap.base_words;
                let (v_reused, v_parsed, v_checked) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
                let verify_one = |(idx, rec): (usize, DecodedRecord)| -> Result<(usize, Slot), String> {
                    check_cancelled(cancel)?;
                    let entry = &entries[idx];
                    v_checked.fetch_add(1, Ordering::Relaxed);
                    match verified_from_decoded(root, entry, rec, base_words, &origin)? {
                        Some((record, resolved_imports, true)) => {
                            v_reused.fetch_add(1, Ordering::Relaxed);
                            let mut node = Node::of(Arc::new(record), &origin);
                            node.resolved_imports = resolved_imports;
                            Ok((idx, Slot::Node(node)))
                        }
                        Some((record, _, false)) => {
                            v_parsed.fetch_add(1, Ordering::Relaxed);
                            Ok((idx, Slot::Node(Node::of(Arc::new(record), &origin))))
                        }
                        None => Ok((idx, Slot::Unverified(entry.rel.clone()))),
                    }
                };
                let verified_slots: Vec<(usize, Slot)> = if verify_disk.len() > 32 {
                    verify_disk.into_par_iter().map(verify_one).collect::<Result<Vec<_>, _>>()?
                } else {
                    verify_disk.into_iter().map(verify_one).collect::<Result<Vec<_>, _>>()?
                };
                check_cancelled(cancel)?;
                for (idx, slot) in verified_slots {
                    slots[idx] = Some(slot);
                }
                from_disk_count += v_reused.load(Ordering::Relaxed);
                parsed_count += v_parsed.load(Ordering::Relaxed);
                verified_count += v_checked.load(Ordering::Relaxed);

                let parsed_slots = parse_entries(root, entries, &to_parse, &origin, cancel)?;
                check_cancelled(cancel)?;
                parsed_count += to_parse.len();
                for (idx, slot) in parsed_slots {
                    slots[idx] = Some(slot);
                }

                for slot in slots.into_iter().flatten() {
                    match slot {
                        Slot::Node(node) => nodes.push(node),
                        Slot::Unverified(rel) => unverified.push(rel),
                    }
                }
            } else {
                (nodes, unverified) = parse_all(root, entries, &origin, cancel)?;
                parsed_count = entries.len();
            }

            super::super::cache::note(|t| {
                t.parse_ms += super::super::cache::elapsed_ms(started);
                t.reused += from_disk_count;
                t.parsed += parsed_count;
                t.omitted += unverified.len();
                t.verified += verified_count;
            });
        }

        check_cancelled(cancel)?;
        origin.words().settle();
        let kept = nodes.len();
        let receipts = processed_hints(hints, &nodes, entries);
        let unchanged = whole_set_cached && from_disk_count == kept && previous_total == kept && unverified.is_empty();

        let mut carried_file_set: Option<Arc<HashSet<String>>> = None;
        let mut carried_graph_index: Option<Arc<GraphIndex>> = None;
        let mut links_valid = false;
        let inputs: Arc<Vec<ObservedInput>> = if let Some(base) = base
            && !added_or_removed
            && !meta_changed
            && unverified.is_empty()
            && base.resolver_inputs_current()
        {
            (carried_file_set, carried_graph_index) = base.relink_reparsed(&mut nodes, &reparsed_indices, raw_imports_changed, cancel)?;
            links_valid = true;
            base.inputs.clone()
        } else if unchanged
            && let Some(disk_inputs) = persisted_inputs
            && disk_inputs.iter().all(ObservedInput::is_current)
        {
            // Cold disk hit with coherent persisted edges and verified manifest observations:
            // skip full linking completely (GraphIndex is built lazily only if needed).
            links_valid = true;
            Arc::new(disk_inputs)
        } else {
            let started = std::time::Instant::now();
            let (fs, gi, linked_inputs) = link_stable_with_index(root, &mut nodes, cancel)?;
            super::super::cache::note(|t| t.link_ms += super::super::cache::elapsed_ms(started));
            carried_file_set = Some(fs);
            carried_graph_index = Some(gi);
            Arc::new(linked_inputs)
        };

        check_cancelled(cancel)?;

        let started = std::time::Instant::now();
        let mut graph = Self::assemble(nodes, origin);
        graph.unverified = unverified;
        graph.unchanged = unchanged;
        graph.inputs = inputs;
        graph.dir_snapshot = Mutex::new(if graph.unverified.is_empty() { dir_snapshot } else { None });
        if let Some(fs) = carried_file_set {
            let _ = graph.file_set.set(fs);
        }
        if let Some(gi) = carried_graph_index {
            let _ = graph.graph_index.set(gi);
        }
        graph.signature = inventory_signature(entries);
        graph.receipts = receipts;
        if let Some(cache) = cache {
            graph.attach_lookups(key, base, cache);
        }
        super::super::cache::note(|t| t.assemble_ms += super::super::cache::elapsed_ms(started));
        let delta = base.map(|_| PersistDelta { upserted_rels, removed_rels, links_valid });
        Ok((Arc::new(graph), delta))
    }

    fn attach_lookups(&mut self, key: &str, base: Option<&Graph>, cache: &GraphCache) {
        let carried_lookups = base.and_then(|b| cache.carry_lookups(key, b.signature, self.signature));
        let lookups = match carried_lookups {
            Some(lookups) => lookups,
            None => {
                let measured = || (self.base_bytes(key, self.unchanged), self.token_index_bytes());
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
                Some(record) => Ok(Slot::Node(Node::of(Arc::new(record), &origin))),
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
        origin.words().settle();
        let mut graph = Self::assemble(nodes, origin);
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
                let mut carried = Node::of(node.record.clone(), &origin);
                if carry_imports {
                    carried.resolved_imports = node.resolved_imports.clone();
                }
                nodes.push(carried);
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
                        if record.package_name != node.package_name
                            || record.namespace_name != node.namespace_name
                            || record.top_level_types != node.top_level_types
                        {
                            meta_changed = true;
                        }
                        if record.raw_imports != node.raw_imports {
                            raw_imports_changed = true;
                        }
                    }
                    let mut updated = Node::of(Arc::new(record), &origin);
                    if carry_imports {
                        updated.resolved_imports = node.resolved_imports.clone();
                    }
                    upserted_rels.push(node.rel.clone());
                    reparsed_indices.push(nodes.len());
                    nodes.push(updated);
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
        origin.words().settle();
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
        let Reparsed { origin, mut nodes, unverified, raw_imports_changed, meta_changed, upserted_rels, removed_rels, reparsed_indices } =
            self.reparse_nodes(&target_set, true, cancel)?;

        let mut links_valid = false;
        let (carried_file_set, carried_graph_index, inputs) = if meta_changed || force_relink || !self.resolver_inputs_current() {
            let linking = std::time::Instant::now();
            let (fs, gi, linked) = link_stable_with_index(&self.origin.root, &mut nodes, cancel)?;
            super::super::cache::note(|t| t.link_ms += super::super::cache::elapsed_ms(linking));
            (Some(fs), Some(gi), Arc::new(linked))
        } else {
            let (fs, gi) = self.relink_reparsed(&mut nodes, &reparsed_indices, raw_imports_changed, cancel)?;
            links_valid = true;
            (fs, gi, self.inputs.clone())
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
        let mut graph = Self::assemble(nodes, origin);
        graph.unverified = unverified;
        graph.unchanged = false;
        graph.inputs = inputs;
        graph.dir_snapshot = Mutex::new(if keep_snapshot { self.current_dir_snapshot() } else { None });
        if let Some(fs) = carried_file_set {
            let _ = graph.file_set.set(fs);
        }
        if let Some(gi) = carried_graph_index {
            let _ = graph.graph_index.set(gi);
        }
        graph.signature = signature;
        graph.receipts = receipts;
        if let Some(cache) = cache {
            graph.attach_lookups(key, Some(self), cache);
        }
        super::super::cache::note(|t| t.assemble_ms += super::super::cache::elapsed_ms(assembling));
        Ok((Arc::new(graph), PersistDelta { upserted_rels, removed_rels, links_valid }))
    }

    /// Re-parses only `rels` on a standalone (`build_files`) graph without linking or caching.
    pub(in crate::code_graph) fn reparse_subset_standalone(&self, rels: &[String], cancel: Option<&AtomicBool>) -> Result<Arc<Graph>, String> {
        let target_set: HashSet<&str> = rels.iter().map(String::as_str).collect();
        let Reparsed { origin, nodes, unverified, .. } = self.reparse_nodes(&target_set, false, cancel)?;
        let mut graph = Self::assemble(nodes, origin);
        graph.unverified = unverified;
        Ok(Arc::new(graph))
    }

    /// A view of this graph with persistently unstable files omitted into `unverified`, so the
    /// query can still answer for the rest of the project with a completeness warning.
    pub(in crate::code_graph) fn without_unverified(&self, drop_rels: &HashSet<String>) -> Arc<Graph> {
        let origin = self.origin.successor();
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for node in &self.nodes {
            if drop_rels.contains(&node.rel) {
                continue;
            }
            let mut carried = Node::of(node.record.clone(), &origin);
            carried.resolved_imports = node.resolved_imports.clone();
            let _ = carried.runtime.set(self.lookups.clone());
            nodes.push(carried);
        }
        let mut unverified = self.unverified.clone();
        let mut added: Vec<String> = drop_rels.iter().filter(|rel| !unverified.contains(*rel)).cloned().collect();
        added.sort();
        unverified.extend(added);
        let mut graph = Self::assemble(nodes, origin);
        graph.unverified = unverified;
        graph.inputs = self.inputs.clone();
        graph.signature = self.signature;
        graph.receipts = self.receipts.clone();
        graph.lookups = self.lookups.clone();
        Arc::new(graph)
    }

    fn assemble(nodes: Vec<Node>, origin: Arc<Origin>) -> Graph {
        let hasher = hashbrown::DefaultHashBuilder::default();
        let mut index = hashbrown::HashTable::with_capacity(nodes.len());
        for (at, node) in nodes.iter().enumerate() {
            index.insert_unique(hasher.hash_one(node.rel.as_str()), at as u32, |&at| hasher.hash_one(nodes[at as usize].rel.as_str()));
        }
        let position = |rel: &str| index.find(hasher.hash_one(rel), |&at| nodes[at as usize].rel == rel).copied();
        let mut importers: Vec<Vec<u32>> = vec![Vec::new(); nodes.len()];
        for (from, node) in nodes.iter().enumerate() {
            for target in &node.resolved_imports {
                if *target != node.rel
                    && let Some(to) = position(target)
                {
                    importers[to as usize].push(from as u32);
                }
            }
        }
        let reverse = importers
            .into_iter()
            .map(|mut from| {
                from.sort_unstable_by(|a, b| nodes[*a as usize].rel.cmp(&nodes[*b as usize].rel));
                from.dedup();
                from.into_boxed_slice()
            })
            .collect();
        let slot_count = origin.words().spans.len();
        let token_index = WordPostings::build(&nodes, slot_count, |node| node.tokens.iter().copied());
        let call_index = WordPostings::build(&nodes, slot_count, distinct_callees);
        let symbol_index = SymbolIndex::build(&nodes);
        Graph {
            nodes,
            index,
            hasher,
            reverse,
            token_index,
            call_index,
            symbol_index,
            unverified: Vec::new(),
            receipts: Receipts::new(),
            unchanged: false,
            lookups: Lookups::default(),
            signature: 0,
            inputs: Arc::default(),
            dir_snapshot: Mutex::new(None),
            file_set: OnceLock::new(),
            graph_index: OnceLock::new(),
            exposing: super::super::exports::ExposingCache::default(),
            origin,
        }
    }
}
