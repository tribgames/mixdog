//! Import edges: linking a generation's nodes over the indexed file set and relinking reparsed nodes.

use super::*;

impl ImportRecord for Node {
    fn rel(&self) -> &str {
        &self.rel
    }

    fn lang(&self) -> &str {
        self.lang
    }

    fn raw_imports(&self) -> &[String] {
        &self.raw_imports
    }

    fn package_name(&self) -> &str {
        &self.package_name
    }

    fn namespace_name(&self) -> &str {
        &self.namespace_name
    }

    fn top_level_types(&self) -> &[String] {
        &self.top_level_types
    }

    /// The graph's reverse edges come from `resolved_imports` (`Graph::assemble`), so `importedBy` is not kept.
    fn set_edges(&mut self, resolved_imports: Vec<String>, _imported_by: Vec<String>) {
        self.resolved_imports = resolved_imports;
    }
}

/// The import edges Node's graph takes from the `mixdog-graph` binary's records: forward-only
/// resolution (the graph builds its own compact reverse index in `Graph::assemble`), returning
/// the reusable `(file_set, GraphIndex, ObservedInput)` triple.
fn link_with_index(root: &Path, nodes: &mut [Node]) -> (Arc<HashSet<String>>, Arc<GraphIndex>, Vec<ObservedInput>) {
    let files = Arc::new(nodes.iter().map(|n| n.rel.clone()).collect::<HashSet<String>>());
    let (index, inputs) = resolve_forward_with_index(nodes, root, &files);
    (files, Arc::new(index), inputs)
}

type RelinkedIndex = (Option<Arc<HashSet<String>>>, Option<Arc<GraphIndex>>);

impl Graph {
    /// The next generation's file set and resolver index, carried from this one when membership and import metadata are
    /// unchanged; when raw imports changed, the reparsed nodes' imports are resolved again against them.
    pub(super) fn relink_reparsed(
        &self,
        nodes: &mut [Node],
        reparsed: &[usize],
        raw_imports_changed: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<RelinkedIndex, String> {
        if !raw_imports_changed {
            return Ok((self.file_set.get().cloned(), self.graph_index.get().cloned()));
        }
        let started = std::time::Instant::now();
        let fs = self.file_set().clone();
        let gi = self.graph_index().clone();
        for &idx in reparsed {
            check_cancelled(cancel)?;
            nodes[idx].resolved_imports = resolve_record_imports(&nodes[idx], &fs, &gi);
        }
        super::super::cache::note(|t| t.link_ms += super::super::cache::elapsed_ms(started));
        Ok((Some(fs), Some(gi)))
    }
}

type LinkedIndex = (Arc<HashSet<String>>, Arc<GraphIndex>, Vec<ObservedInput>);

/// Links, and links again while a file the resolver looked at changed after (or while) it was looked at: the edges
/// are only kept with inputs whose stamps are the ones they were made from.
pub(super) fn link_stable_with_index(root: &Path, nodes: &mut [Node], cancel: Option<&AtomicBool>) -> Result<LinkedIndex, String> {
    for _ in 0..3 {
        check_cancelled(cancel)?;
        let (files, index, mut inputs) = link_with_index(root, nodes);
        check_cancelled(cancel)?;
        #[cfg(test)]
        AFTER_LINK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().as_mut() {
                hook();
            }
        });
        inputs.sort();
        inputs.dedup();
        inputs.shrink_to_fit();
        if inputs.iter().all(ObservedInput::is_current) {
            return Ok((files, index, inputs));
        }
    }
    Err("code_graph: the project's manifests kept changing while its imports were linked".to_owned())
}
