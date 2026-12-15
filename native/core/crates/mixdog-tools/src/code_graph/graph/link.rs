//! Import edges: linking a generation's nodes over the indexed file set and relinking reparsed nodes.

use super::index::EdgePostings;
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

    /// Forward edges are stored in compact CSR form on [`Graph`].
    fn set_edges(&mut self, _resolved_imports: Vec<String>, _imported_by: Vec<String>) {}
}

struct LinkSlot<'a> {
    node: &'a Node,
    resolved: Vec<String>,
}

impl ImportRecord for LinkSlot<'_> {
    fn rel(&self) -> &str {
        &self.node.rel
    }

    fn lang(&self) -> &str {
        self.node.lang
    }

    fn raw_imports(&self) -> &[String] {
        &self.node.raw_imports
    }

    fn package_name(&self) -> &str {
        &self.node.package_name
    }

    fn namespace_name(&self) -> &str {
        &self.node.namespace_name
    }

    fn top_level_types(&self) -> &[String] {
        &self.node.top_level_types
    }

    fn set_edges(&mut self, resolved_imports: Vec<String>, _imported_by: Vec<String>) {
        self.resolved = resolved_imports;
    }
}

/// Forward-only resolution over `nodes`: drops the temporary `file_set` and [`GraphIndex`]
/// immediately after linking so cold builds retain zero resolver memory until a barrel query or
/// incremental import edit demands it.
fn link_forward(root: &Path, nodes: &[Node]) -> (Vec<Vec<String>>, Vec<ObservedInput>) {
    let mut files = HashSet::with_capacity(nodes.len());
    for node in nodes {
        files.insert(node.rel.clone());
    }
    let mut slots: Vec<LinkSlot<'_>> = nodes.iter().map(|node| LinkSlot { node, resolved: Vec::new() }).collect();
    let (_index, inputs) = resolve_forward_with_index(&mut slots, root, &files);
    let edges = slots.into_iter().map(|slot| slot.resolved).collect();
    (edges, inputs)
}

pub(super) type RelinkedEdges = (Arc<EdgePostings>, Arc<EdgePostings>, ResolverCache);

impl Graph {
    /// Carries forward and reverse CSR edge tables when membership and metadata are unchanged
    /// (`nodes` in identical order to `self.nodes`). Re-resolves only `reparsed` nodes when their
    /// `raw_imports` changed; otherwise shares both CSR tables via `Arc::clone` with zero copies.
    pub(super) fn relink_reparsed_edges(
        &self,
        nodes: &[Node],
        reparsed: &[usize],
        raw_imports_changed: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<RelinkedEdges, String> {
        if !raw_imports_changed {
            return Ok((self.forward.clone(), self.reverse.clone(), self.cached_resolver()));
        }
        let started = std::time::Instant::now();
        let fs = self.file_set();
        let gi = self.graph_index();
        let mut overrides: Vec<(usize, Vec<u32>)> = Vec::with_capacity(reparsed.len());
        for &idx in reparsed {
            check_cancelled(cancel)?;
            let rels = resolve_record_imports(&nodes[idx], &fs, &gi);
            let mut targets = Vec::with_capacity(rels.len());
            for target in rels {
                if let Some(to) = self.node_index(&target) {
                    let to = to as u32;
                    if to as usize != idx && !targets.contains(&to) {
                        targets.push(to);
                    }
                }
            }
            overrides.push((idx, targets));
        }
        overrides.sort_unstable_by_key(|&(idx, _)| idx);
        let forward = Arc::new(EdgePostings::build_forward_with_overrides(&self.forward, nodes.len(), &overrides));
        let reverse = Arc::new(EdgePostings::build_reverse(nodes, &forward));
        super::super::cache::note(|t| t.link_ms += super::super::cache::elapsed_ms(started));
        Ok((forward, reverse, self.cached_resolver()))
    }
}

/// Links, and links again while a file the resolver looked at changed after (or while) it was looked at: the edges
/// are only kept with inputs whose stamps are the ones they were made from.
pub(super) fn link_stable(root: &Path, nodes: &[Node], cancel: Option<&AtomicBool>) -> Result<(Vec<Vec<String>>, Vec<ObservedInput>), String> {
    for _ in 0..3 {
        check_cancelled(cancel)?;
        let (edges, mut inputs) = link_forward(root, nodes);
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
            return Ok((edges, inputs));
        }
    }
    Err("code_graph: the project's manifests kept changing while its imports were linked".to_owned())
}
