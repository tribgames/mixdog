//! A tracker's chains as record files (Node `turn-snapshot.mjs`, `editChangeFile` and the record
//! freeze): one replayable patch section per own segment, oldest first, or a view-only entry when
//! the edit lies outside the root or its bytes were never captured.

use serde_json::Value;

use super::line_diff::LineDiffBudget;
use super::line_diff::LineDiffer;
use super::named::named_change_patch;
use super::patch::OUTSIDE_ROOT_REASON;
use super::patch::RawFile;
use super::patch::TrackedFileInput;
use super::patch::tracked_change_file;
use super::review_diff::Obj;
use super::tracker::Edit;
use super::tracker::OwnStat;
use super::tracker::TrackerState;
use super::tracker::chain_edit;
use super::tracker::owned_paths_under;
use super::tracker::tracked_relative_path;
use super::tracker::view_path;

fn collect_extra_step_paths(steps: &[super::tracker::Step], path: &str, old_path: &str) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    if !path.is_empty() {
        seen.insert(super::patch::exact_path_key(path));
    }
    if !old_path.is_empty() {
        seen.insert(super::patch::exact_path_key(old_path));
    }
    let mut out = Vec::new();
    for step in steps {
        for p in [step.old_path.as_str(), step.new_path.as_str()] {
            if !p.is_empty() && seen.insert(super::patch::exact_path_key(p)) {
                out.push(Value::String(p.to_owned()));
            }
        }
    }
    out
}

/// A record file for an edit the worktree root cannot replay: outside it, or too large/binary to
/// capture. Display-only (`viewPatch`), never undone.
fn untrackable_record_file(differ: &LineDiffer, edit: &Edit, root: &str, budget: &mut LineDiffBudget) -> RawFile {
    let path = view_path(root, &edit.end);
    let old_path = view_path(root, &edit.start);
    let named: Vec<_> = if edit.omitted {
        Vec::new()
    } else {
        edit.steps.iter().map(|step| named_change_patch(differ, &step.before.content, &step.after.content, &path, &path, budget)).collect()
    };
    let view_patch: String = named.iter().map(|n| n.patch.as_str()).collect();
    let mut meta = Obj::new();
    meta.insert("path".into(), Value::String(path.clone()));
    if old_path != path {
        meta.insert("oldPath".into(), Value::String(old_path.clone()));
    }
    let step_paths = collect_extra_step_paths(&edit.steps, &path, &old_path);
    if !step_paths.is_empty() {
        meta.insert("stepPaths".into(), Value::Array(step_paths));
    }
    meta.insert("status".into(), Value::String(edit.status.to_string()));
    meta.insert("additions".into(), Value::from(named.iter().map(|n| n.additions).sum::<u64>()));
    meta.insert("deletions".into(), Value::from(named.iter().map(|n| n.deletions).sum::<u64>()));
    if !view_patch.is_empty() {
        meta.insert("viewPatch".into(), Value::String(view_patch));
    }
    if !edit.inside {
        meta.insert("outside".into(), Value::Bool(true));
    }
    let omitted_reason = edit.omitted_marker().and_then(|marker| match marker {
        mixdog_core_api::turn_review::ReviewContent::Omitted { reason, .. } => reason.as_deref(),
        _ => None,
    });
    if edit.omitted && super::content::omitted_is_binary_or_large(omitted_reason) {
        meta.insert("binary".into(), Value::Bool(true));
    }
    meta.insert("revertable".into(), Value::Bool(false));
    meta.insert(
        "reasonCode".into(),
        Value::String(if edit.omitted { super::patch::ChangeReasonCode::ContentOmitted } else { super::patch::ChangeReasonCode::OutsideRoot }.as_str().into()),
    );
    meta.insert(
        "reason".into(),
        Value::String(if edit.omitted { super::content::omitted_reason_text(omitted_reason) } else { OUTSIDE_ROOT_REASON.to_owned() }),
    );
    RawFile { meta, patch: None }
}

fn relative_created_dirs(root: &str, dirs: &[String]) -> Vec<Value> {
    if super::patch::clean(root).is_empty() || dirs.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for raw in dirs {
        let dir = super::patch::clean(raw);
        if dir.is_empty() {
            continue;
        }
        let target = if super::nodepath::is_absolute_host(dir) { super::nodepath::resolve_host(&[dir]) } else { super::nodepath::resolve_host(&[root, dir]) };
        let rel = super::nodepath::relative_host(root, &target);
        let norm = super::patch::normalize_sep(&rel);
        if norm.is_empty() || norm == "." || super::nodepath::is_absolute_host(&rel) || norm.split('/').any(|s| s == "..") {
            continue;
        }
        let norm = norm.trim_matches('/').to_owned();
        if !norm.is_empty() && !out.iter().any(|e| super::patch::change_path_key(e) == super::patch::change_path_key(&norm)) {
            out.push(norm);
        }
    }
    out.into_iter().map(Value::String).collect()
}

/// One chain's edit as a record file: one replayable patch section per own segment, oldest first,
/// or a view-only entry when it lies outside the root or its bytes were never captured.
pub fn edit_change_file(differ: &LineDiffer, edit: &Edit, root: &str, object_format: &str, budget: &mut LineDiffBudget) -> RawFile {
    if edit.omitted || !edit.inside {
        return untrackable_record_file(differ, edit, root, budget);
    }
    let created_dirs = relative_created_dirs(root, &edit.created_dirs);
    let mut sections: Vec<RawFile> = edit
        .steps
        .iter()
        .map(|step| {
            tracked_change_file(
                differ,
                &TrackedFileInput {
                    old_path: &step.old_path,
                    new_path: &step.new_path,
                    before: &step.before.content,
                    after: &step.after.content,
                    before_mode: step.before.mode,
                    after_mode: step.after.mode,
                    object_format,
                },
                budget,
            )
        })
        .collect();
    if sections.len() == 1 {
        let mut single = sections.remove(0);
        if !created_dirs.is_empty() {
            single.meta.insert("createdDirs".into(), Value::Array(created_dirs));
        }
        return single;
    }
    let path = tracked_relative_path(root, &edit.end);
    let old_path = tracked_relative_path(root, &edit.start);
    let count = |sections: &[RawFile], key: &str| sections.iter().map(|s| s.meta.get(key).and_then(Value::as_u64).unwrap_or(0)).sum::<u64>();
    let mut meta = Obj::new();
    meta.insert("path".into(), Value::String(path.clone()));
    if old_path != path {
        meta.insert("oldPath".into(), Value::String(old_path.clone()));
    }
    let step_paths = collect_extra_step_paths(&edit.steps, &path, &old_path);
    if !step_paths.is_empty() {
        meta.insert("stepPaths".into(), Value::Array(step_paths));
    }
    meta.insert("status".into(), Value::String(edit.status.to_string()));
    meta.insert("additions".into(), Value::from(count(&sections, "additions")));
    meta.insert("deletions".into(), Value::from(count(&sections, "deletions")));
    if let Some(blocked) = sections.iter().find(|s| s.meta.get("revertable") != Some(&Value::Bool(true))) {
        meta.insert("revertable".into(), Value::Bool(false));
        if let Some(code) = blocked.meta.get("reasonCode") {
            meta.insert("reasonCode".into(), code.clone());
        }
        meta.insert("reason".into(), blocked.meta.get("reason").cloned().unwrap_or(Value::Null));
        return RawFile { meta, patch: None };
    }
    meta.insert("revertable".into(), Value::Bool(true));
    if let (Some(first), Some(last)) = (edit.steps.first(), edit.steps.last()) {
        super::patch::insert_content_fingerprints(&mut meta, &first.before.content, &last.after.content, first.before.mode, last.after.mode);
        let step_fps: Vec<Value> = edit
            .steps
            .iter()
            .map(|step| {
                let mut entry = Obj::new();
                super::patch::insert_content_fingerprints(&mut entry, &step.before.content, &step.after.content, step.before.mode, step.after.mode);
                Value::Object(entry)
            })
            .collect();
        meta.insert("stepFingerprints".into(), Value::Array(step_fps));
    }
    if !created_dirs.is_empty() {
        meta.insert("createdDirs".into(), Value::Array(created_dirs));
    }
    let patch: Vec<u8> = sections.into_iter().flat_map(|s| s.patch.unwrap_or_default()).collect();
    RawFile { meta, patch: Some(patch) }
}

/// Files counted by the summed per-call deltas of their own writes.
pub fn with_own_counts_raw(files: Vec<RawFile>, find: impl Fn(&str) -> Option<OwnStat>) -> Vec<RawFile> {
    files
        .into_iter()
        .map(|mut file| {
            let path = file.meta.get("path").and_then(Value::as_str).unwrap_or("").to_owned();
            let old = file.meta.get("oldPath").and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_owned);
            let hits: Vec<OwnStat> = [find(&path), old.and_then(|p| find(&p))].into_iter().flatten().collect();
            if !hits.is_empty() {
                file.meta.insert("additions".into(), Value::from(hits.iter().map(|h| h.additions).sum::<u64>()));
                file.meta.insert("deletions".into(), Value::from(hits.iter().map(|h| h.deletions).sum::<u64>()));
            }
            file
        })
        .collect()
}

/// The edits of a tracker's chains under `root` (those that change something).
pub fn tracker_edits(state: &TrackerState, root: &str) -> Vec<Edit> {
    state.chains.values().filter_map(|chain| chain_edit(chain, root)).collect()
}

/// A tracker whose content is gone: the files it owns, listed unrevertable.
pub fn invalid_tracker_files(state: &TrackerState, root: &str) -> Vec<RawFile> {
    owned_paths_under(root, &state.owned_paths)
        .into_iter()
        .map(|path| {
            let mut meta = Obj::new();
            meta.insert("path".into(), Value::String(path));
            meta.insert("status".into(), Value::String("M".into()));
            meta.insert("additions".into(), Value::from(0));
            meta.insert("deletions".into(), Value::from(0));
            meta.insert("revertable".into(), Value::Bool(false));
            meta.insert("reasonCode".into(), Value::String(super::patch::ChangeReasonCode::ContentOmitted.as_str().into()));
            meta.insert("reason".into(), Value::String("file content exceeded the undo tracking limit".into()));
            RawFile { meta, patch: None }
        })
        .collect()
}

/// Does any of `edits` replay binary content (so the repository's object format is needed)?
pub fn needs_object_format(edits: &[Edit]) -> bool {
    edits.iter().any(|edit| edit.binary && edit.inside && !edit.omitted)
}
