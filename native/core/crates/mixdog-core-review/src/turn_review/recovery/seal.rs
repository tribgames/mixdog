//! Seal-time capture: the turn's start and end snapshots compared into its `TurnRecoveryRecord`.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;

use mixdog_core_api::turn_review::NotCoveredScope;
use mixdog_core_api::turn_review::RecoveryExactness;
use mixdog_core_api::turn_review::RecoveryExcludedReason;
use mixdog_core_api::turn_review::RecoveryPathState;
use mixdog_core_api::turn_review::UndoRootIdentity;
use serde_json::Value;

use super::super::patch::ChangeReasonCode;
use super::super::patch::TURN_CHANGE_FILE_PATCH_MAX_BYTES;
use super::super::patch::change_path_key;
use super::super::patch::change_reason_code;
use super::super::patch::cmp_change_path;
use super::super::patch::obj_str;
use super::super::ports::ExcludedPathEntry;
use super::super::ports::RepositoryRoot;
use super::super::ports::ShadowDiffEntry;
use super::super::ports::WorktreeBase;
use super::super::recovery_fs;
use super::super::recovery_fs::LiveInspectMeta;
use super::super::review_diff::Obj;
use super::super::service::Inner;
use super::super::service::Tracker;
use super::super::shadow::shadow_key;
use super::super::tracker::PatchRoot;
use super::AdmittedRawCopy;
use super::RecoveryBlobPin;
use super::RecoveryPathEntry;
use super::TurnBudgetTracker;
use super::TurnRecoveryRecord;
use super::excluded_lookup;
use super::excluded_path_entry;
use super::is_gitignore_path;
use super::native_path_lookup_key;
use super::not_covered_scopes_for_kind;
use super::parse_git_mode;
use super::recovery_end_state;
use super::shadow_start_candidates;
use super::tool_check_end_state;
use super::tool_end_matches;
use super::tool_segments_fully_explain_path;

/// The sealed turn's root and trees and the scopes recovery leaves uncovered: what every git record names.
struct SealedTrees {
    root: String,
    /// `root` as Git resolves it at this seal; `None` once it is in no checkout.
    repo_root: Option<RepositoryRoot>,
    baseline_tree: String,
    end_tree: String,
    scopes: Vec<NotCoveredScope>,
}

impl SealedTrees {
    fn record(
        self,
        root_identity: Option<UndoRootIdentity>,
        paths: Vec<RecoveryPathEntry>,
        capture_error: Option<RecoveryExcludedReason>,
    ) -> TurnRecoveryRecord {
        TurnRecoveryRecord {
            root: self.root,
            kind: "git".to_owned(),
            root_identity,
            baseline_tree: self.baseline_tree,
            end_tree: self.end_tree,
            paths,
            not_covered_scopes: self.scopes,
            capture_error,
        }
    }
}

enum SealedTurn {
    Compared {
        snapshot: Arc<dyn WorktreeBase>,
        trees: SealedTrees,
        diff_entries: Vec<ShadowDiffEntry>,
        root_id: UndoRootIdentity,
    },
    /// A turn whose snapshots cannot be compared, with the record (if any) it gets instead.
    Settled(Option<TurnRecoveryRecord>),
}

/// Ignore-rule checks for paths still on disk; a path whose check failed counts as ignored.
struct IgnoreChecks {
    now_ignored: HashSet<String>,
    now_unchecked: Vec<String>,
    was_ignored: HashSet<String>,
    was_unchecked: Vec<String>,
}

impl IgnoreChecks {
    fn now_ignored_at(&self, key: &str) -> bool {
        self.now_ignored.contains(key) || self.now_unchecked.iter().any(|p| native_path_lookup_key(p) == key)
    }

    fn was_ignored_at(&self, key: &str) -> bool {
        self.was_ignored.contains(key) || self.was_unchecked.iter().any(|p| native_path_lookup_key(p) == key)
    }
}

/// What the turn's start and end snapshots say, gathered once for every candidate path.
struct SealView<'a> {
    trees: &'a SealedTrees,
    candidate_paths: &'a [String],
    /// Those of `candidate_paths` whose checkout-filtered blob is their raw one, asked for with the first filtered read.
    unconverted: tokio::sync::OnceCell<HashSet<String>>,
    admitted: &'a HashMap<String, AdmittedRawCopy>,
    start_excluded: HashMap<String, ExcludedPathEntry>,
    end_excluded: HashMap<String, ExcludedPathEntry>,
    tracked_keys: HashSet<String>,
    dirty_keys_at_start: HashSet<String>,
    head_oids: HashMap<String, String>,
    start_stat_dirty_keys: HashSet<String>,
    diff_by_key: HashMap<String, ShadowDiffEntry>,
    eol_changed_keys: HashSet<String>,
    tool_index_by_key: HashMap<String, usize>,
    live_map: HashMap<String, LiveInspectMeta>,
    ignores: IgnoreChecks,
    max_file_bytes: u64,
    tool_max_bytes: u64,
}

/// What the snapshots say about one candidate path.
struct SealPath<'v> {
    rel: &'v str,
    key: String,
    diff: Option<&'v ShadowDiffEntry>,
    live: Option<&'v LiveInspectMeta>,
    tool_idx: Option<usize>,
    start_ex: Option<&'v ExcludedPathEntry>,
    end_ex: Option<&'v ExcludedPathEntry>,
    is_eol_cand: bool,
    became_ignored: bool,
    was_ignored_before: bool,
}

impl SealPath<'_> {
    fn has_exclusion(&self) -> bool {
        self.start_ex.is_some() || self.end_ex.is_some() || self.became_ignored || self.was_ignored_before
    }

    /// An exclusion other than a size limit, which the tool's own patch cannot stand in for.
    fn non_size_exclusion(&self) -> bool {
        self.became_ignored
            || self.was_ignored_before
            || self.start_ex.is_some_and(|e| e.reason != RecoveryExcludedReason::OverSizeLimit)
            || self.end_ex.is_some_and(|e| e.reason != RecoveryExcludedReason::OverSizeLimit)
    }
}

impl SealView<'_> {
    fn path<'v>(&'v self, rel: &'v str) -> SealPath<'v> {
        let key = native_path_lookup_key(rel);
        SealPath {
            rel,
            diff: self.diff_by_key.get(&key),
            live: self.live_map.get(&key),
            tool_idx: self.tool_index_by_key.get(&change_path_key(rel)).copied(),
            start_ex: excluded_lookup(&self.start_excluded, rel, &key),
            end_ex: excluded_lookup(&self.end_excluded, rel, &key),
            is_eol_cand: self.eol_changed_keys.contains(&key),
            became_ignored: self.became_ignored(rel, &key),
            was_ignored_before: self.ignores.was_ignored_at(&key),
            key,
        }
    }

    /// Ignored at turn end by rules that do not track it.
    fn became_ignored(&self, rel: &str, key: &str) -> bool {
        self.ignores.now_ignored_at(key) && !self.tracked_keys.contains(&shadow_key(rel))
    }

    /// Tracked and unchanged since `HEAD` when the turn started.
    fn clean_tracked_at_start(&self, path: &SealPath<'_>, shadow_k: &str) -> bool {
        let is_tracked = self.tracked_keys.contains(shadow_k) || self.head_oids.contains_key(shadow_k);
        let was_dirty_at_start = if let Some(h_oid) = self.head_oids.get(shadow_k) {
            match path.diff.and_then(|d| d.old_oid.as_ref()) {
                Some(old_oid) => old_oid != h_oid || self.start_stat_dirty_keys.contains(shadow_k),
                None if path.is_eol_cand => self.start_stat_dirty_keys.contains(shadow_k) || self.admitted.contains_key(&path.key),
                None => self.dirty_keys_at_start.contains(shadow_k) || self.start_stat_dirty_keys.contains(shadow_k),
            }
        } else if !self.head_oids.is_empty() {
            true
        } else {
            self.dirty_keys_at_start.contains(shadow_k) || self.start_stat_dirty_keys.contains(shadow_k)
        };
        is_tracked && !was_dirty_at_start
    }
}

/// The baseline blobs a tool preview already read, kept within `max_file_bytes` for the start capture to reuse.
#[derive(Default)]
struct BaselineBlobs {
    raw: Option<Option<Vec<u8>>>,
    filtered: Option<Option<Vec<u8>>>,
}

/// What is known of a path at turn start once its tool entry has been weighed.
struct StartFacts {
    existed: bool,
    clean_tracked: bool,
    git_mode: u32,
    baseline: BaselineBlobs,
    tool_start_sha: Option<String>,
}

enum ToolPreview {
    /// Pure edit-tool history with no shell intervention: the tool's own entry stays the undo, whatever the size.
    Explained,
    /// The path ends where it started: nothing remains for recovery to restore.
    SameAsStart,
    Undecided(BaselineBlobs),
}

impl AdmittedRawCopy {
    fn start_state(&self, git_oid: Option<String>) -> RecoveryPathState {
        RecoveryPathState::Present { sha256: self.sha256.clone(), size: self.size, mode: Some(self.mode), git_oid, blob_stored: true }
    }
}

fn is_submodule(diff: Option<&ShadowDiffEntry>) -> bool {
    diff.is_some_and(|d| d.old_mode.as_deref() == Some("160000") || d.new_mode.as_deref() == Some("160000"))
}

fn is_symlink(diff: Option<&ShadowDiffEntry>) -> bool {
    diff.is_some_and(|d| d.old_mode.as_deref() == Some("120000") || d.new_mode.as_deref() == Some("120000"))
}

/// The tool-entry state name a Git mode stands for.
fn mode_state(mode: Option<&str>) -> &'static str {
    match mode {
        None | Some("000000") => "absent",
        Some("120000") => "symlink",
        Some(_) => "present",
    }
}

fn is_content_omitted(tool_obj: &Obj) -> bool {
    change_reason_code(tool_obj) == Some(ChangeReasonCode::ContentOmitted)
}

/// Marks the tool entry at `tidx` as restored by recovery as a whole; false when there is no such entry.
fn mark_handled_by_recovery(stored_files: &mut [Value], tidx: usize) -> bool {
    let Some(obj) = stored_files.get_mut(tidx).and_then(Value::as_object_mut) else { return false };
    obj.insert("handledByRecovery".into(), Value::Bool(true));
    true
}

/// The turn's changed paths by lookup key, the changed non-UTF-8 paths, and whether any `.gitignore` changed.
/// A non-UTF-8 path newly observed at seal (not identical at turn start) counts as changed.
fn index_diff(
    diff_entries: Vec<ShadowDiffEntry>,
    start_non_utf8: &HashSet<Vec<u8>>,
    end_non_utf8: &[Vec<u8>],
) -> (HashMap<String, ShadowDiffEntry>, Vec<Vec<u8>>, bool) {
    let mut diff_by_key: HashMap<String, ShadowDiffEntry> = HashMap::new();
    let mut non_utf8_changed: Vec<Vec<u8>> = Vec::new();
    let mut gitignore_changed = false;
    for entry in diff_entries {
        if let Some(ref rel) = entry.rel_path {
            if is_gitignore_path(rel) {
                gitignore_changed = true;
            }
            diff_by_key.insert(native_path_lookup_key(rel), entry);
        } else if !entry.raw_path.is_empty() && !non_utf8_changed.contains(&entry.raw_path) {
            non_utf8_changed.push(entry.raw_path);
        }
    }
    let end_non_utf8_set: HashSet<Vec<u8>> = end_non_utf8.iter().cloned().collect();
    for raw in end_non_utf8.iter().chain(start_non_utf8.iter()) {
        let only_start = start_non_utf8.contains(raw) && !end_non_utf8_set.contains(raw);
        let only_end = end_non_utf8_set.contains(raw) && !start_non_utf8.contains(raw);
        if (only_start || only_end) && !non_utf8_changed.contains(raw) {
            non_utf8_changed.push(raw.clone());
        }
    }
    (diff_by_key, non_utf8_changed, gitignore_changed)
}

/// Tool-edited files in `stored_files` by change key, to detect mixed tool+shell histories.
fn tool_index_by_key(stored_files: &[Value]) -> HashMap<String, usize> {
    let mut index = HashMap::new();
    for (idx, val) in stored_files.iter().enumerate() {
        if let Some(obj) = val.as_object() {
            let path = obj_str(obj, "path");
            if !path.is_empty() {
                index.insert(change_path_key(path), idx);
            }
        }
    }
    index
}

/// Every path whose state may differ between turn start and turn end, in change-path order:
/// 1. every path in `diff_by_key`;
/// 2. every path in `eol_changed_paths` (LF ↔ CRLF changes under `core.autocrlf`);
/// 3. excluded paths ONLY when their excluded state/stamp differs between start and end (untouched pre-existing
///    large files are skipped);
/// 4. every path in `stored_files` (to check for edit->shell->edit or edit->shell mismatches);
/// 5. `untracked_if_rules_changed`: every file untracked at turn start, when a `.gitignore` changed.
fn seal_candidates(
    diff_by_key: &HashMap<String, ShadowDiffEntry>,
    eol_changed_paths: &[String],
    [start_excluded, end_excluded]: [&HashMap<String, ExcludedPathEntry>; 2],
    tool_index_by_key: &HashMap<String, usize>,
    stored_files: &[Value],
    untracked_if_rules_changed: &[String],
) -> Vec<String> {
    let mut candidate_paths: Vec<String> = Vec::new();
    let mut candidate_seen: HashSet<String> = HashSet::new();
    let mut push_cand = |rel: &str| {
        if !rel.is_empty() && candidate_seen.insert(native_path_lookup_key(rel)) {
            candidate_paths.push(rel.to_owned());
        }
    };
    for entry in diff_by_key.values() {
        if let Some(ref rel) = entry.rel_path {
            push_cand(rel);
        }
    }
    for rel in eol_changed_paths {
        push_cand(rel);
    }
    for rel in start_excluded.keys().chain(end_excluded.keys()) {
        let key = native_path_lookup_key(rel);
        let s_ex = excluded_lookup(start_excluded, rel, &key);
        let e_ex = excluded_lookup(end_excluded, rel, &key);
        let untouched_excluded = !diff_by_key.contains_key(&key)
            && !tool_index_by_key.contains_key(&change_path_key(rel))
            && matches!((s_ex, e_ex), (Some(a), Some(b)) if a.reason == b.reason && a.stamp.is_some() && a.stamp == b.stamp);
        if !untouched_excluded {
            push_cand(rel);
        }
    }
    for val in stored_files {
        if let Some(obj) = val.as_object() {
            push_cand(obj_str(obj, "path"));
        }
    }
    for rel in untracked_if_rules_changed {
        push_cand(rel);
    }
    candidate_paths.sort_by(|a, b| cmp_change_path(a, b));
    candidate_paths
}

/// A changed non-UTF-8 path, recorded as not captured (never skipped silently).
fn non_utf8_entry(raw: Vec<u8>) -> RecoveryPathEntry {
    let mut hex = String::with_capacity(raw.len() * 2);
    for b in &raw {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    excluded_path_entry(format!("<non-utf8:{hex}>"), RecoveryExcludedReason::UnsafePath, "non-UTF-8 path cannot be safely restored".to_owned())
}

impl Inner {
    /// Compare turn-start and turn-end snapshots at seal and build the turn's `TurnRecoveryRecord`,
    /// returning GC pins for any newly written recovery blobs so the caller holds them until
    /// after the turn change record is durably persisted.
    /// Also marks mixed edit+shell paths in `stored_files` with `"handledByRecovery": true` so
    /// undo/reapply restores those paths as a whole from turn start rather than half-patch/half-blob.
    pub(in super::super) async fn capture_turn_recovery_at_seal(
        self: &Arc<Self>,
        _owner: &str,
        tracker: &Tracker,
        root: &PatchRoot,
        stored_files: &mut [Value],
    ) -> (Option<TurnRecoveryRecord>, Vec<RecoveryBlobPin>) {
        // Atomically close background start capture admission (seal is the boundary; never delay
        // seal waiting on it) while keeping already-admitted start pins alive until publication.
        let sr = tracker.start_recovery();
        let admitted_map: HashMap<String, AdmittedRawCopy> = sr.as_ref().map(|s| s.close_admission_and_snapshot()).unwrap_or_default();

        #[cfg(test)]
        {
            let hooks = self.recovery_hooks.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(hooks) = hooks {
                if let Some(ref entered) = hooks.seal_recovery_entered {
                    entered.notify_one();
                }
                if let Some(ref barrier) = hooks.before_seal_recovery {
                    barrier.notified().await;
                }
            }
        }

        let mut seal_pins: Vec<RecoveryBlobPin> = Vec::new();
        let (snapshot, trees, diff_entries, root_id) = match self.sealed_turn(tracker, root).await {
            SealedTurn::Compared { snapshot, trees, diff_entries, root_id } => (snapshot, trees, diff_entries, root_id),
            SealedTurn::Settled(record) => return (record, seal_pins),
        };

        let start_excluded = sr.as_ref().map(|s| s.start_excluded.clone()).unwrap_or_default();
        let start_non_utf8: HashSet<Vec<u8>> = sr.as_ref().map(|s| s.start_non_utf8.iter().cloned().collect()).unwrap_or_default();
        let end_excluded = snapshot.capture_excluded();
        let end_non_utf8 = snapshot.non_utf8_excluded();
        let (tracked_keys, dirty_keys_at_start, untracked_at_start) = match sr.as_ref() {
            Some(s) => (
                s.tracked_keys.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                s.dirty_keys_at_start.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                s.untracked_at_start.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            ),
            None => (HashSet::new(), HashSet::new(), Vec::new()),
        };

        // Always read `HEAD` OIDs read-only so `clean_tracked_at_start` is grounded in the
        // synchronous `baseline_tree` vs `HEAD` comparison and cannot be poisoned by a racing
        // background `git status` observing a fast post-`begin_turn` shell write.
        let head_oids = self.read_head_tree_oids_readonly(&trees.root).await;
        let tracked_keys = if tracked_keys.is_empty() && !head_oids.is_empty() { head_oids.keys().cloned().collect() } else { tracked_keys };
        let start_stat_dirty_keys: HashSet<String> = snapshot.start_stat_dirty_tracked().into_iter().map(|p| shadow_key(&p)).collect();

        let (diff_by_key, non_utf8_changed, gitignore_changed) = index_diff(diff_entries, &start_non_utf8, &end_non_utf8);
        let tool_index_by_key = tool_index_by_key(stored_files);

        // LF-only ↔ CRLF-only changes on tracked files leave their normalized Git blobs equal: only `diff-files` saw them,
        // stat-dirty during a turn refresh before `git add` refreshed the shadow index.
        let eol_changed_paths = snapshot.stat_dirty_tracked();
        let eol_changed_keys: HashSet<String> = eol_changed_paths.iter().map(|p| native_path_lookup_key(p)).collect();

        let untracked_if_rules_changed: &[String] = if gitignore_changed { &untracked_at_start } else { &[] };
        let candidate_paths =
            seal_candidates(&diff_by_key, &eol_changed_paths, [&start_excluded, &end_excluded], &tool_index_by_key, stored_files, untracked_if_rules_changed);

        let (max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes) = self.recovery_budgets();
        let tool_max_bytes = max_file_bytes.max(TURN_CHANGE_FILE_PATCH_MAX_BYTES as u64);
        let Ok(live_map) = self.inspect_candidates(&root_id, &candidate_paths, &tool_index_by_key, max_file_bytes, tool_max_bytes).await else {
            return (Some(trees.record(Some(root_id), Vec::new(), Some(RecoveryExcludedReason::ScanFailed))), seal_pins);
        };
        let ignores = self.ignore_checks(&trees, &candidate_paths, &diff_by_key, &live_map, &tracked_keys, gitignore_changed).await;
        let view = SealView {
            trees: &trees,
            candidate_paths: &candidate_paths,
            unconverted: tokio::sync::OnceCell::new(),
            admitted: &admitted_map,
            start_excluded,
            end_excluded,
            tracked_keys,
            dirty_keys_at_start,
            head_oids,
            start_stat_dirty_keys,
            diff_by_key,
            eol_changed_keys,
            tool_index_by_key,
            live_map,
            ignores,
            max_file_bytes,
            tool_max_bytes,
        };

        let mut budget = TurnBudgetTracker::new(max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes);
        let mut out_entries: Vec<RecoveryPathEntry> = non_utf8_changed.into_iter().map(non_utf8_entry).collect();
        let explained_rename_keys = self.explained_tool_renames(&view, stored_files).await;
        for rel in &candidate_paths {
            if explained_rename_keys.contains(&native_path_lookup_key(rel)) {
                continue;
            }
            let path = view.path(rel);
            if let Some(entry) = self.seal_path_entry(&view, &path, stored_files, &mut budget, &mut seal_pins).await {
                out_entries.push(entry);
            }
        }

        if out_entries.is_empty() {
            return (Some(trees.record(Some(root_id), Vec::new(), None)), seal_pins);
        }

        let entry_paths: Vec<String> = out_entries.iter().map(|e| e.rel_path.clone()).collect();
        let start_spellings = self.start_spellings(trees.repo_root.as_ref(), &trees.baseline_tree, &entry_paths).await;
        for entry in &mut out_entries {
            entry.no_start_case_alias = start_spellings.as_ref().is_some_and(|s| !s.contains_key(&entry.rel_path));
        }

        (Some(trees.record(Some(root_id), out_entries, None)), seal_pins)
    }

    /// The sealed turn's trees, changed paths and root identity, or the record (if any) a turn whose snapshots
    /// cannot be compared gets instead.
    async fn sealed_turn(&self, tracker: &Tracker, root: &PatchRoot) -> SealedTurn {
        if !root.git {
            return SealedTurn::Settled(Some(TurnRecoveryRecord {
                root: root.root.clone(),
                kind: "tracked".to_owned(),
                root_identity: None,
                baseline_tree: String::new(),
                end_tree: String::new(),
                paths: Vec::new(),
                not_covered_scopes: not_covered_scopes_for_kind("tracked"),
                capture_error: None,
            }));
        }
        let unsnapshotted = |scopes: Vec<NotCoveredScope>| SealedTrees {
            root: root.root.clone(),
            repo_root: None,
            baseline_tree: String::new(),
            end_tree: String::new(),
            scopes,
        };

        if tracker.contended() {
            let mut scopes = not_covered_scopes_for_kind("git");
            scopes.push(NotCoveredScope::SharedFolderCommandChanges);
            return SealedTurn::Settled(Some(unsnapshotted(scopes).record(None, Vec::new(), None)));
        }

        let scopes = not_covered_scopes_for_kind("git");
        let is_closing = tracker.closing();

        let Some(snapshot) = tracker.snapshot() else {
            return SealedTurn::Settled(is_closing.then(|| unsnapshotted(scopes).record(None, Vec::new(), Some(RecoveryExcludedReason::CaptureInterrupted))));
        };
        let mut trees =
            SealedTrees { root: snapshot.root(), repo_root: None, baseline_tree: snapshot.baseline_tree(), end_tree: snapshot.current_tree(), scopes };
        if trees.root.is_empty() || trees.baseline_tree.is_empty() {
            return SealedTurn::Settled(is_closing.then(|| {
                if trees.root.is_empty() {
                    trees.root = root.root.clone();
                }
                trees.record(None, Vec::new(), Some(RecoveryExcludedReason::CaptureInterrupted))
            }));
        }

        if snapshot.last_capture_error().is_some() {
            let reason =
                if is_closing || snapshot.last_capture_interrupted() { RecoveryExcludedReason::CaptureInterrupted } else { RecoveryExcludedReason::ScanFailed };
            return SealedTurn::Settled(Some(trees.record(None, Vec::new(), Some(reason))));
        }

        trees.repo_root = self.worktrees.repository_root(&trees.root).await;
        let Some(diff_entries) = self.worktrees.diff_trees_raw(trees.repo_root.as_ref(), &trees.baseline_tree, &trees.end_tree).await else {
            return SealedTurn::Settled(Some(trees.record(None, Vec::new(), Some(RecoveryExcludedReason::ScanFailed))));
        };

        let root_for_id = trees.root.clone();
        let Some(root_id) = self.run_recovery_read(move || recovery_fs::capture_root(&root_for_id, "git")).await.ok().and_then(Result::ok) else {
            // A folder recovery cannot work in (a file system it refuses) fails only a turn that changed something.
            let capture_error = (trees.baseline_tree != trees.end_tree).then_some(RecoveryExcludedReason::ScanFailed);
            return SealedTurn::Settled(Some(trees.record(None, Vec::new(), capture_error)));
        };
        SealedTurn::Compared { snapshot, trees, diff_entries, root_id }
    }

    /// Inspect all candidate paths on disk using a streaming SHA-256 reader (holds ZERO file
    /// bytes in memory). Tool-edited candidates allow up to `TURN_CHANGE_FILE_PATCH_MAX_BYTES`
    /// so tool-explained files > 2 MiB keep their own tool undo instead of hitting OverSizeLimit.
    async fn inspect_candidates(
        &self,
        root_id: &UndoRootIdentity,
        candidate_paths: &[String],
        tool_index_by_key: &HashMap<String, usize>,
        max_file_bytes: u64,
        tool_max_bytes: u64,
    ) -> Result<HashMap<String, LiveInspectMeta>, String> {
        let cands_for_inspect: Vec<(String, u64)> = candidate_paths
            .iter()
            .map(|rel| {
                let limit = if tool_index_by_key.contains_key(&change_path_key(rel)) { tool_max_bytes } else { max_file_bytes };
                (rel.clone(), limit)
            })
            .collect();
        let rid_for_inspect = root_id.clone();
        self.run_recovery_read(move || {
            let mut map = HashMap::with_capacity(cands_for_inspect.len());
            for (rel, limit) in cands_for_inspect {
                let inspected = recovery_fs::inspect_live_meta(&rid_for_inspect, &rel, limit);
                map.insert(native_path_lookup_key(&rel), inspected);
            }
            map
        })
        .await
    }

    /// Check ignore-rule changes on any path that still exists on disk when reported `"D"` or
    /// when any `.gitignore` (root or nested) changed during the turn.
    async fn ignore_checks(
        &self,
        trees: &SealedTrees,
        candidate_paths: &[String],
        diff_by_key: &HashMap<String, ShadowDiffEntry>,
        live_map: &HashMap<String, LiveInspectMeta>,
        tracked_keys: &HashSet<String>,
        gitignore_changed: bool,
    ) -> IgnoreChecks {
        let mut check_now_ignored: Vec<String> = Vec::new();
        let mut check_was_ignored: Vec<String> = Vec::new();
        for rel in candidate_paths {
            let key = native_path_lookup_key(rel);
            let diff = diff_by_key.get(&key);
            let exists_live = !matches!(live_map.get(&key), None | Some(LiveInspectMeta::Absent));
            if exists_live {
                if diff.is_some_and(|d| d.status == "D") || (gitignore_changed && !tracked_keys.contains(&shadow_key(rel))) {
                    check_now_ignored.push(rel.clone());
                }
                if gitignore_changed && diff.is_some_and(|d| d.status == "A") {
                    check_was_ignored.push(rel.clone());
                }
            }
        }
        let now_ignored = self.check_ignored_paths_readonly(&trees.root, &check_now_ignored).await;
        let was_ignored = if gitignore_changed && !check_was_ignored.is_empty() {
            self.check_paths_ignored_by_start_gitignore(trees.repo_root.as_ref(), &trees.baseline_tree, &check_was_ignored).await
        } else {
            Some(HashSet::new())
        };
        IgnoreChecks {
            now_unchecked: if now_ignored.is_none() { check_now_ignored } else { Vec::new() },
            now_ignored: now_ignored.unwrap_or_default(),
            was_unchecked: if was_ignored.is_none() { check_was_ignored } else { Vec::new() },
            was_ignored: was_ignored.unwrap_or_default(),
        }
    }

    /// Path keys of pure tool renames (`oldPath -> path` with `status == "R"`, `revertable == true`) the single tool
    /// rename entry already fully explains. `diff_trees_raw` uses `--no-renames`, so a rename shows up as `"D"` at
    /// `oldPath` and `"A"` at `path`; both are explained when `oldPath` goes from the tool's start bytes to `Absent` and
    /// `path` from `Absent` to the tool's end bytes with no shell intervention or exclusion.
    async fn explained_tool_renames(&self, view: &SealView<'_>, stored_files: &[Value]) -> HashSet<String> {
        let mut explained_rename_keys: HashSet<String> = HashSet::new();
        for val in stored_files {
            let Some(tool_obj) = val.as_object() else { continue };
            if obj_str(tool_obj, "status") != "R" {
                continue;
            }
            let old_path = obj_str(tool_obj, "oldPath");
            let new_path = obj_str(tool_obj, "path");
            if old_path.is_empty() || new_path.is_empty() || change_path_key(old_path) == change_path_key(new_path) {
                continue;
            }
            if view.tool_index_by_key.contains_key(&change_path_key(old_path)) {
                continue;
            }
            if recovery_fs::validate_native_rel_path(old_path).is_err() || recovery_fs::validate_native_rel_path(new_path).is_err() {
                continue;
            }
            let old_key = native_path_lookup_key(old_path);
            let new_key = native_path_lookup_key(new_path);
            let diff_old = view.diff_by_key.get(&old_key);
            let diff_new = view.diff_by_key.get(&new_key);
            if is_submodule(diff_old) || is_submodule(diff_new) {
                continue;
            }
            if tool_obj.get("revertable") != Some(&Value::Bool(true)) {
                let old_deleted = diff_old.is_some_and(|d| d.status == "D" && d.new_oid.is_none());
                let new_unreadable = view.end_excluded.contains_key(new_path)
                    || matches!(view.live_map.get(&new_key), Some(LiveInspectMeta::Unreadable { .. } | LiveInspectMeta::SharingViolation { .. }));
                if is_content_omitted(tool_obj) && old_deleted && new_unreadable {
                    explained_rename_keys.insert(old_key);
                    explained_rename_keys.insert(new_key);
                }
                continue;
            }
            let old_is_symlink = diff_old.is_some_and(|d| d.old_mode.as_deref() == Some("120000"));
            let new_is_symlink = diff_new.is_some_and(|d| d.new_mode.as_deref() == Some("120000"));
            let tool_start_is_symlink = tool_obj.get("startState").and_then(Value::as_str) == Some("symlink");
            let tool_end_is_symlink = tool_obj.get("endState").and_then(Value::as_str) == Some("symlink");
            if old_is_symlink != tool_start_is_symlink || new_is_symlink != tool_end_is_symlink {
                continue;
            }
            let has_non_size_ex = view.became_ignored(old_path, &old_key)
                || view.ignores.was_ignored_at(&old_key)
                || view.became_ignored(new_path, &new_key)
                || view.ignores.was_ignored_at(&new_key)
                || excluded_lookup(&view.start_excluded, old_path, &old_key).is_some()
                || excluded_lookup(&view.end_excluded, old_path, &old_key).is_some()
                || excluded_lookup(&view.start_excluded, new_path, &new_key).is_some()
                || excluded_lookup(&view.end_excluded, new_path, &new_key).is_some_and(|e| e.reason != RecoveryExcludedReason::OverSizeLimit);
            if has_non_size_ex {
                continue;
            }
            let old_absent_at_end = diff_old.is_some_and(|d| d.status == "D" && d.new_oid.is_none());
            let new_absent_at_start = diff_new.is_some_and(|d| d.status == "A" && d.new_oid.is_some()) && !view.admitted.contains_key(&new_key);
            if !old_absent_at_end || !new_absent_at_start {
                continue;
            }
            let trees = view.trees;
            let Some(new_end_state) =
                self.sealed_end_state(trees.repo_root.as_ref(), &trees.end_tree, new_path, view.tool_max_bytes, view.live_map.get(&new_key), diff_new).await
            else {
                continue;
            };
            let old_git_mode = parse_git_mode(diff_old.and_then(|d| d.old_mode.as_deref()));
            let mut old_start_candidates: Vec<RecoveryPathState> = Vec::new();
            if let Some(admitted) = view.admitted.get(&old_key) {
                old_start_candidates.push(admitted.start_state(diff_old.and_then(|d| d.old_oid.clone())));
            } else {
                let repo_root = trees.repo_root.as_ref();
                let raw = self.worktrees.read_shadow_blob_raw(repo_root, &trees.baseline_tree, old_path, view.tool_max_bytes).await;
                let filtered = self.worktrees.read_shadow_blob_filtered(repo_root, &trees.baseline_tree, old_path, view.tool_max_bytes).await;
                old_start_candidates.extend(shadow_start_candidates(raw.as_ref(), filtered.as_ref(), old_git_mode, diff_old.and_then(|d| d.old_oid.clone())));
            }
            if old_start_candidates.iter().any(|sp| tool_segments_fully_explain_path(tool_obj, sp, &new_end_state)) {
                explained_rename_keys.insert(old_key);
                explained_rename_keys.insert(new_key);
            }
        }
        explained_rename_keys
    }

    /// The recovery entry one candidate path needs, or None when its tool entry already explains it or nothing
    /// remains to restore. A tool entry recovery takes over is marked `"handledByRecovery"`.
    async fn seal_path_entry(
        self: &Arc<Self>,
        view: &SealView<'_>,
        path: &SealPath<'_>,
        stored_files: &mut [Value],
        budget: &mut TurnBudgetTracker,
        seal_pins: &mut Vec<RecoveryBlobPin>,
    ) -> Option<RecoveryPathEntry> {
        let rel = path.rel;
        let diff = path.diff;
        if diff.is_none() && !path.is_eol_cand && !path.has_exclusion() && path.tool_idx.is_none() {
            return None;
        }

        // Validate native path safety (rejects `.git`, Windows aliases, NUL, etc.).
        if let Err(reason) = recovery_fs::validate_native_rel_path(rel) {
            return (diff.is_some() || path.has_exclusion()).then(|| excluded_path_entry(rel.to_owned(), reason, format!("unsafe path: {rel}")));
        }

        // Special Git modes: symlinks `120000`, submodules/nested repos `160000`.
        let is_submodule = is_submodule(diff);
        let is_symlink_mode = !is_submodule && is_symlink(diff);
        if is_symlink_mode
            && let Some(d) = diff
            && let Some(tool_obj) = path.tool_idx.and_then(|tidx| stored_files.get(tidx)).and_then(Value::as_object)
            && self.tool_explains_symlink(view, path, d, tool_obj).await
        {
            return None;
        }
        if is_submodule || is_symlink_mode {
            let detail = if is_submodule { "nested repository or submodule" } else { "symlink or special file entry" };
            return Some(excluded_path_entry(rel.to_owned(), RecoveryExcludedReason::UnsafePath, detail.to_owned()));
        }

        // Resolve the sealed end state against `end_tree` so post-seal edits or recreations
        // are NEVER adopted as the turn's expected end state.
        let blob_read_limit = if path.tool_idx.is_some() { view.tool_max_bytes } else { view.max_file_bytes };
        let present_in_end_tree = match diff {
            Some(d) => d.status != "D" && d.new_oid.is_some(),
            None => !path.became_ignored && path.end_ex.is_none() && (path.is_eol_cand || !matches!(path.live, None | Some(LiveInspectMeta::Absent))),
        };
        let sealed_end_present: Option<RecoveryPathState> = if present_in_end_tree {
            self.sealed_end_state(view.trees.repo_root.as_ref(), &view.trees.end_tree, rel, blob_read_limit, path.live, diff).await
        } else {
            None
        };

        let end_state_for_tool = tool_check_end_state(sealed_end_present.as_ref(), diff, path.end_ex, path.became_ignored, path.live);

        let shadow_k = shadow_key(rel);
        let clean_tracked_at_start = view.clean_tracked_at_start(path, &shadow_k);
        let existed_at_start = match diff {
            Some(d) => d.status != "A",
            None => path.is_eol_cand || !matches!(end_state_for_tool, RecoveryPathState::Absent) || path.start_ex.is_some() || path.became_ignored,
        };
        let git_mode = parse_git_mode(diff.and_then(|d| d.old_mode.as_deref()));

        // Consult the tool's segments BEFORE rejecting for `OverSizeLimit`, so edit-tool changes to
        // files > 2 MiB keep the tool's own undo whatever their size.
        let mut baseline = BaselineBlobs::default();
        if let Some(tidx) = path.tool_idx
            && !path.non_size_exclusion()
            && let Some(tool_obj) = stored_files.get(tidx).and_then(Value::as_object)
        {
            match self.tool_preview(view, path, tool_obj, existed_at_start, git_mode, &end_state_for_tool).await {
                ToolPreview::Explained => return None,
                ToolPreview::SameAsStart => {
                    mark_handled_by_recovery(stored_files, tidx);
                    return None;
                }
                ToolPreview::Undecided(blobs) => baseline = blobs,
            }
        }

        // Build recovery's turn-end state (enforcing `max_file_bytes` for recovery paths).
        let end_state = recovery_end_state(path.end_ex, path.became_ignored, diff, sealed_end_present, path.live, view.max_file_bytes);

        let tool_start_sha: Option<String> = path
            .tool_idx
            .and_then(|tidx| stored_files.get(tidx))
            .and_then(Value::as_object)
            .and_then(|o| o.get("startSha256"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let start = StartFacts { existed: existed_at_start, clean_tracked: clean_tracked_at_start, git_mode, baseline, tool_start_sha };
        let (start_state, exactness) = self.seal_start_state(view, path, start, budget, seal_pins).await;

        // Determine truthful status (never `"D"` when end is Excluded!).
        let recovery_excluded = matches!(start_state, RecoveryPathState::Excluded { .. }) || matches!(end_state, RecoveryPathState::Excluded { .. });
        let status = if recovery_excluded {
            "X"
        } else {
            match (&start_state, &end_state) {
                (RecoveryPathState::Absent, RecoveryPathState::Present { .. }) => "A",
                (RecoveryPathState::Present { .. }, RecoveryPathState::Absent) => "D",
                (
                    RecoveryPathState::Present { sha256: s_sha, size: s_sz, blob_stored: true, .. },
                    RecoveryPathState::Present { sha256: e_sha, size: e_sz, .. },
                ) if !s_sha.is_empty() && s_sha == e_sha && s_sz == e_sz => {
                    if let Some(tidx) = path.tool_idx {
                        mark_handled_by_recovery(stored_files, tidx);
                    }
                    return None;
                }
                (RecoveryPathState::Present { .. }, RecoveryPathState::Present { .. }) => "M",
                _ => return None,
            }
        };

        // If a merge/tool entry already recorded this path as non-revertable due to
        // uncaptured/unreadable content and recovery cannot revert it either, keep the tool
        // entry's own kind and reason instead of overwriting it with an Excluded recovery row.
        if recovery_excluded
            && let Some(tidx) = path.tool_idx
            && let Some(obj) = stored_files.get(tidx).and_then(Value::as_object)
            && obj.get("revertable") == Some(&Value::Bool(false))
            && is_content_omitted(obj)
        {
            return None;
        }

        let mixed = path.tool_idx.is_some_and(|tidx| mark_handled_by_recovery(stored_files, tidx));

        Some(RecoveryPathEntry {
            rel_path: rel.to_owned(),
            start: start_state,
            end: end_state,
            exactness,
            clean_tracked_at_start,
            mixed_with_tool_edit: mixed,
            created_dirs: Vec::new(),
            reapply_blob: None,
            reapply_absent: false,
            no_start_case_alias: false,
            state: "applied".to_owned(),
            status: status.to_owned(),
        })
    }

    /// Recovery's turn-start state for a path, with its exactness: its bytes are made independent of the shadow repo
    /// within the turn's budgets.
    async fn seal_start_state(
        self: &Arc<Self>,
        view: &SealView<'_>,
        path: &SealPath<'_>,
        start: StartFacts,
        budget: &mut TurnBudgetTracker,
        seal_pins: &mut Vec<RecoveryBlobPin>,
    ) -> (RecoveryPathState, Option<RecoveryExactness>) {
        let StartFacts { existed, clean_tracked, git_mode, baseline, tool_start_sha } = start;
        let within_path_budget = budget.reserve_path();
        if let Some(ex) = path.start_ex {
            return (RecoveryPathState::Excluded { reason: ex.reason, detail: ex.detail.clone() }, None);
        }
        if path.was_ignored_before {
            return (
                RecoveryPathState::Excluded {
                    reason: RecoveryExcludedReason::IgnoredRuleChanged,
                    detail: "file was ignored at turn start before ignore rule changed".to_owned(),
                },
                None,
            );
        }
        let over_budget = || (RecoveryPathState::Excluded { reason: RecoveryExcludedReason::BudgetExceeded, detail: "not captured (budget)".to_owned() }, None);
        if !existed {
            return if within_path_budget { (RecoveryPathState::Absent, Some(RecoveryExactness::ExactRaw)) } else { over_budget() };
        }
        let old_oid = path.diff.and_then(|d| d.old_oid.clone()).or_else(|| view.head_oids.get(&shadow_key(path.rel)).cloned());
        if !within_path_budget {
            if clean_tracked && old_oid.is_some() {
                return (RecoveryPathState::Present { sha256: String::new(), size: 0, mode: Some(git_mode), git_oid: old_oid, blob_stored: false }, None);
            }
            return over_budget();
        }
        if !clean_tracked && let Some(admitted) = view.admitted.get(&path.key) {
            return match budget.reserve_blob(&admitted.sha256, admitted.size) {
                Ok(()) => {
                    seal_pins.push(RecoveryBlobPin::acquire(self, admitted.sha256.clone()));
                    (admitted.start_state(old_oid), Some(RecoveryExactness::ExactRaw))
                }
                Err(reason) => (RecoveryPathState::Excluded { reason, detail: reason.label().to_owned() }, None),
            };
        }
        let trees = view.trees;
        let raw = match baseline.raw {
            Some(v) => v,
            None => self.worktrees.read_shadow_blob_raw(trees.repo_root.as_ref(), &trees.baseline_tree, path.rel, view.max_file_bytes).await,
        };
        let filtered = match baseline.filtered {
            Some(v) => v,
            None => self.start_blob_filtered(view, path.rel, raw.as_ref(), view.max_file_bytes).await,
        };
        match self.resolve_start_bytes(&trees.root, path.rel, (raw, filtered), clean_tracked, tool_start_sha.as_deref(), old_oid.as_deref()).await {
            Some(resolved) => self.store_start_blob(resolved, git_mode, old_oid, clean_tracked, budget, seal_pins).await,
            None => (
                RecoveryPathState::Excluded {
                    reason: RecoveryExcludedReason::OverSizeLimit,
                    detail: "start content exceeded 2 MiB limit or was unavailable".to_owned(),
                },
                None,
            ),
        }
    }

    /// The turn-start blob of `rel` with checkout filters applied, `raw` being the one without them.
    async fn start_blob_filtered(&self, view: &SealView<'_>, rel: &str, raw: Option<&Vec<u8>>, limit: u64) -> Option<Vec<u8>> {
        let repo_root = view.trees.repo_root.as_ref();
        // One process asks for every candidate: with a single one it would only take the place of the read it saves.
        if raw.is_some() && view.candidate_paths.len() > 1 {
            let unconverted = view.unconverted.get_or_init(|| self.worktrees.unconverted_paths(repo_root, view.candidate_paths)).await;
            if unconverted.contains(rel) {
                return raw.cloned();
            }
        }
        self.worktrees.read_shadow_blob_filtered(repo_root, &view.trees.baseline_tree, rel, limit).await
    }

    /// Whether the tool entry of a symlink-mode path already explains its change: its recorded start and end states,
    /// and their digests, match the baseline and end trees.
    async fn tool_explains_symlink(&self, view: &SealView<'_>, path: &SealPath<'_>, d: &ShadowDiffEntry, tool_obj: &Obj) -> bool {
        if path.non_size_exclusion() || tool_obj.get("revertable") != Some(&Value::Bool(true)) {
            return is_content_omitted(tool_obj) && tool_obj.get("revertable") == Some(&Value::Bool(false));
        }
        let expected_start_state = mode_state(d.old_mode.as_deref());
        let expected_end_state = mode_state(d.new_mode.as_deref());
        let tool_start_state = tool_obj.get("startState").and_then(Value::as_str);
        let tool_end_state = tool_obj.get("endState").and_then(Value::as_str);
        let end_state_matches = tool_end_state == Some(expected_end_state)
            || (expected_end_state == "symlink" && tool_end_state == Some("present") && matches!(path.live, Some(LiveInspectMeta::RegularFile { .. })));
        if tool_start_state != Some(expected_start_state) || !end_state_matches {
            return false;
        }
        let start_ok = expected_start_state == "absent"
            || self
                .tree_blob_matches(
                    view,
                    &view.trees.baseline_tree,
                    path.rel,
                    tool_obj.get("startSha256").and_then(Value::as_str),
                    expected_start_state == "present",
                )
                .await;
        let end_ok = expected_end_state == "absent"
            || self
                .tree_blob_matches(
                    view,
                    &view.trees.end_tree,
                    path.rel,
                    tool_obj.get("endSha256").and_then(Value::as_str),
                    expected_end_state == "present" || tool_end_state == Some("present"),
                )
                .await;
        start_ok && end_ok
    }

    /// Whether `rel`'s raw blob in `tree`, or with `read_filtered` its checkout-filtered one, has the digest `exp_sha`.
    async fn tree_blob_matches(&self, view: &SealView<'_>, tree: &str, rel: &str, exp_sha: Option<&str>, read_filtered: bool) -> bool {
        let root = view.trees.repo_root.as_ref();
        let raw = self.worktrees.read_shadow_blob_raw(root, tree, rel, view.tool_max_bytes).await;
        let filt = if read_filtered { self.worktrees.read_shadow_blob_filtered(root, tree, rel, view.tool_max_bytes).await } else { None };
        raw.as_ref().is_some_and(|b| Some(recovery_fs::sha256_hex(b).as_str()) == exp_sha)
            || filt.as_ref().is_some_and(|b| Some(recovery_fs::sha256_hex(b).as_str()) == exp_sha)
    }

    /// Whether the path's tool entry already explains its whole turn, judged against the start states it could have
    /// had. Baseline blobs read here are handed on for the start capture.
    async fn tool_preview(
        &self,
        view: &SealView<'_>,
        path: &SealPath<'_>,
        tool_obj: &Obj,
        existed_at_start: bool,
        git_mode: u32,
        end_state_for_tool: &RecoveryPathState,
    ) -> ToolPreview {
        let mut blobs = BaselineBlobs::default();
        let mut preview_candidates: Vec<RecoveryPathState> = Vec::new();
        if !existed_at_start {
            preview_candidates.push(RecoveryPathState::Absent);
        } else if let Some(admitted) = view.admitted.get(&path.key) {
            preview_candidates.push(admitted.start_state(path.diff.and_then(|d| d.old_oid.clone())));
        } else {
            let trees = view.trees;
            let raw = self.worktrees.read_shadow_blob_raw(trees.repo_root.as_ref(), &trees.baseline_tree, path.rel, view.tool_max_bytes).await;
            let filtered = self.start_blob_filtered(view, path.rel, raw.as_ref(), view.tool_max_bytes).await;
            preview_candidates.extend(shadow_start_candidates(raw.as_ref(), filtered.as_ref(), git_mode, path.diff.and_then(|d| d.old_oid.clone())));
            blobs.raw = Some(raw.filter(|b| b.len() as u64 <= view.max_file_bytes));
            blobs.filtered = Some(filtered.filter(|b| b.len() as u64 <= view.max_file_bytes));
        }

        // Start bytes over the recovery limit were never captured (an untracked file is in no tree either):
        // recovery has nothing to restore from, so the tool's own patch stays the file's undo.
        // Only while the file still ends where the tool left it: a later shell change is recovery's to report.
        let uncaptured_start =
            path.start_ex.is_some() && tool_obj.get("revertable") == Some(&Value::Bool(true)) && tool_end_matches(tool_obj, end_state_for_tool);
        if uncaptured_start || preview_candidates.iter().any(|sp| tool_segments_fully_explain_path(tool_obj, sp, end_state_for_tool)) {
            return ToolPreview::Explained;
        }
        // Start == end (e.g., edit then shell reverted back to exact start bytes).
        let same = preview_candidates.len() == 1
            && match (&preview_candidates[0], end_state_for_tool) {
                (RecoveryPathState::Absent, RecoveryPathState::Absent) => true,
                (RecoveryPathState::Present { sha256: a, size: sa, .. }, RecoveryPathState::Present { sha256: b, size: sb, .. }) => a == b && sa == sb,
                _ => false,
            };
        if same { ToolPreview::SameAsStart } else { ToolPreview::Undecided(blobs) }
    }

    /// The start bytes to store for a path that existed at turn start, chosen between the baseline's raw and
    /// checkout-filtered blobs, with how exactly they match the turn-start file.
    async fn resolve_start_bytes(
        &self,
        snap_root: &str,
        rel: &str,
        (raw, filtered): (Option<Vec<u8>>, Option<Vec<u8>>),
        clean_tracked_at_start: bool,
        tool_start_sha: Option<&str>,
        old_oid: Option<&str>,
    ) -> Option<(Vec<u8>, RecoveryExactness)> {
        if clean_tracked_at_start {
            match (raw, filtered) {
                (Some(r), Some(f)) if r == f => Some((r, RecoveryExactness::GitClean)),
                (Some(r), Some(f)) => {
                    // Checkout filters (e.g., Windows `core.autocrlf=true`) changed line endings:
                    // check tool start fingerprint or `.git/index` stat size to restore exact
                    // on-disk bytes rather than synthesizing CRLF over an LF file.
                    let r_sha = recovery_fs::sha256_hex(&r);
                    let f_sha = recovery_fs::sha256_hex(&f);
                    if tool_start_sha == Some(r_sha.as_str()) && tool_start_sha != Some(f_sha.as_str()) {
                        Some((r, RecoveryExactness::GitClean))
                    } else if tool_start_sha == Some(f_sha.as_str()) && tool_start_sha != Some(r_sha.as_str()) {
                        Some((f, RecoveryExactness::GitClean))
                    } else if let Some(idx_size) = self.read_index_entry_size_readonly(snap_root, rel, old_oid).await {
                        if idx_size == r.len() as u64 && idx_size != f.len() as u64 {
                            Some((r, RecoveryExactness::GitClean))
                        } else if idx_size == f.len() as u64 && idx_size != r.len() as u64 {
                            Some((f, RecoveryExactness::GitClean))
                        } else {
                            Some((f, RecoveryExactness::GitVersionFallback))
                        }
                    } else {
                        Some((f, RecoveryExactness::GitVersionFallback))
                    }
                }
                (Some(r), None) => Some((r, RecoveryExactness::GitClean)),
                (None, Some(f)) => Some((f, RecoveryExactness::GitVersionFallback)),
                (None, None) => None,
            }
        } else {
            // Dirty or untracked fallback when background start raw copy was not admitted:
            // always report `GitVersionFallback` ("Git version, line endings may differ").
            match (raw, filtered) {
                (Some(r), Some(f)) => {
                    if tool_start_sha == Some(recovery_fs::sha256_hex(&r).as_str()) {
                        Some((r, RecoveryExactness::GitVersionFallback))
                    } else {
                        Some((f, RecoveryExactness::GitVersionFallback))
                    }
                }
                (None, Some(f)) => Some((f, RecoveryExactness::GitVersionFallback)),
                (Some(r), None) => Some((r, RecoveryExactness::GitVersionFallback)),
                (None, None) => None,
            }
        }
    }

    /// Store resolved start bytes as a durable recovery blob within the turn's budget; the blob's pin is held until the
    /// caller persists the turn change record.
    async fn store_start_blob(
        self: &Arc<Self>,
        (bytes, ex): (Vec<u8>, RecoveryExactness),
        git_mode: u32,
        old_oid: Option<String>,
        clean_tracked_at_start: bool,
        budget: &mut TurnBudgetTracker,
        seal_pins: &mut Vec<RecoveryBlobPin>,
    ) -> (RecoveryPathState, Option<RecoveryExactness>) {
        let sha256 = recovery_fs::sha256_hex(&bytes);
        let size = bytes.len() as u64;
        match budget.reserve_blob(&sha256, size) {
            Ok(()) => {
                let pin = RecoveryBlobPin::acquire(self, sha256.clone());
                match self.write_recovery_blob_durable(&sha256, &bytes).await {
                    Ok(()) => {
                        seal_pins.push(pin);
                        (RecoveryPathState::Present { sha256, size, mode: Some(git_mode), git_oid: old_oid, blob_stored: true }, Some(ex))
                    }
                    Err(err) => (RecoveryPathState::Excluded { reason: RecoveryExcludedReason::Unreadable, detail: err }, None),
                }
            }
            Err(RecoveryExcludedReason::BudgetExceeded) if clean_tracked_at_start && old_oid.is_some() => {
                (RecoveryPathState::Present { sha256: String::new(), size, mode: Some(git_mode), git_oid: old_oid, blob_stored: false }, None)
            }
            Err(reason) => (RecoveryPathState::Excluded { reason, detail: reason.label().to_owned() }, None),
        }
    }
}
