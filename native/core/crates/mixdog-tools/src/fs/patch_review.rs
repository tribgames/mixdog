//! The turn-review side channel of the edit tools, as Node's `registerEditToolUiDiff` and
//! `registerCommittedPatchUiDiff` run it: after a committed write the call's changes join the
//! session's turn review and the call's own card diff comes back as the result's `uiDiff`. Display
//! only: nothing here fails or alters the call.

use std::sync::Arc;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::CallChangeModes;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_rt::DurabilityIo;
use mixdog_rt::LaneToken;
use tokio_util::sync::CancellationToken;

use super::common::display_path;
use super::patch_guard::Snapshot;
use super::patch_guard::capture;
use super::patch_guard::on_lane;
use super::read::content_hash_of;
use super::read_state::FileVersion;
use super::read_state::ReadState;
use super::read_state::SnapshotMeta;
use super::read_state::covers_full_file;
use super::read_state::hash_text;

/// Pre/post-patch bytes for one syntax-checked file, collected before releasing the patch lock and
/// parsed on the durability lane only after the lock is dropped.
pub(super) struct SyntaxCheckInput {
    pub path: AbsPath,
    pub shown: String,
    pub before: Option<Vec<u8>>,
    pub after: Vec<u8>,
}

/// Appends a single post-edit syntax warning line to a tool's text output.
pub(super) fn append_syntax_warning(output: &mut ToolOutput, warning: &str) {
    for part in output.parts.iter_mut().rev() {
        if let ToolPart::Text(text) = part {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(warning);
            return;
        }
    }
    output.parts.push(ToolPart::Text(warning.to_owned()));
}

/// Runs the post-edit syntax check on the durability blocking lane (never on an RT-W worker thread
/// and only called after the edit lock has been released). Returns `None` when clean, unsupported,
/// oversized, pre-existing, or cancelled.
pub(super) async fn check_edit_syntax(ctx: &ToolContext, path: AbsPath, shown: String, before: Option<String>, after: String) -> Option<String> {
    if !mixdog_graph::syntax::is_supported_path(path.as_path())
        || after.len() > mixdog_graph::syntax::MAX_SYNTAX_CHECK_BYTES
        || before.as_ref().is_some_and(|b| b.len() > mixdog_graph::syntax::MAX_SYNTAX_CHECK_BYTES)
    {
        return None;
    }
    on_lane(ctx, move || {
        let issue = mixdog_graph::syntax::check_edit(path.as_path(), before.as_deref(), &after)?;
        mixdog_graph::syntax::format_warning_line(&[(shown.as_str(), issue)])
    })
    .await
    .ok()
    .flatten()
}

/// Batch-level variant of [`check_edit_syntax`]: judges one file once on its final state against
/// its pre-batch content on `durability` (never on an RT-W worker thread).
pub async fn check_edit_syntax_on_durability(
    durability: DurabilityIo,
    cancel: &CancellationToken,
    path: AbsPath,
    shown: String,
    before: Option<Arc<String>>,
    after: Arc<String>,
) -> Option<String> {
    if !mixdog_graph::syntax::is_supported_path(path.as_path())
        || after.len() > mixdog_graph::syntax::MAX_SYNTAX_CHECK_BYTES
        || before.as_ref().is_some_and(|b| b.len() > mixdog_graph::syntax::MAX_SYNTAX_CHECK_BYTES)
    {
        return None;
    }
    let job = durability
        .submit_wait(cancel, move |_| {
            let issue = mixdog_graph::syntax::check_edit(path.as_path(), before.as_deref().map(String::as_str), after.as_str())?;
            mixdog_graph::syntax::format_warning_line(&[(shown.as_str(), issue)])
        })
        .await
        .ok()?;
    job.await.ok().flatten()
}

/// Runs post-patch syntax checks for all mutated supported files in one durability-lane job (called
/// only after the patch lock has been dropped).
pub(super) async fn check_patch_syntax(ctx: &ToolContext, inputs: Vec<SyntaxCheckInput>) -> Option<String> {
    if inputs.is_empty() {
        return None;
    }
    on_lane(ctx, move || {
        let mut findings: Vec<(String, mixdog_graph::syntax::SyntaxIssue)> = Vec::new();
        for input in inputs {
            if let Some(issue) = mixdog_graph::syntax::check_edit_bytes(input.path.as_path(), input.before.as_deref(), &input.after) {
                findings.push((input.shown, issue));
            }
        }
        let refs: Vec<(&str, mixdog_graph::syntax::SyntaxIssue)> = findings.iter().map(|(s, i)| (s.as_str(), *i)).collect();
        mixdog_graph::syntax::format_warning_line(&refs)
    })
    .await
    .ok()
    .flatten()
}

fn text_of(path: &AbsPath) -> String {
    path.as_path().to_string_lossy().into_owned()
}

async fn record_with_modes(ctx: &ToolContext, changes: Vec<(CallChange, CallChangeModes)>) -> bool {
    let Some(review) = &ctx.review else { return false };
    let (call, session) = (ctx.call_id.as_str(), ctx.thread_id.as_str());
    if call.is_empty() || session.is_empty() || changes.is_empty() {
        return false;
    }
    review.record_call_with_modes(call, session, &text_of(&ctx.cwd), changes).await;
    true
}

/// Captures OS permission bits of a regular file (`mode & 0o777` on Unix, `0o444`/`0o644` on Windows).
pub(super) async fn file_mode(ctx: &ToolContext, abs: &AbsPath) -> Option<u32> {
    use mixdog_rt::LaneToken;
    let path = abs.as_path().to_path_buf();
    let job = ctx.io.durability.submit_wait(&ctx.cancel, move |lane| mixdog_fsio::metadata(lane, &path).ok()).await.ok()?;
    let meta = job.await.ok().flatten()?;
    if !meta.is_file() {
        return None;
    }
    mixdog_core_api::turn_review::file_mode_from_permissions(&meta.permissions())
}

/// Returns ancestor directories of `abs` that do not yet exist on disk, to be called right before
/// `create_dir(..., true)` creates them.
pub(super) async fn missing_ancestor_dirs(ctx: &ToolContext, abs: &AbsPath) -> Vec<String> {
    use mixdog_rt::LaneToken;
    let path = abs.as_path().to_path_buf();
    let Ok(job) = ctx
        .io
        .durability
        .submit_wait(&ctx.cancel, move |lane| {
            let mut missing = Vec::new();
            let mut cur = path.parent();
            while let Some(dir) = cur {
                if mixdog_fsio::exists(lane, dir).unwrap_or(false) {
                    break;
                }
                missing.push(dir.to_string_lossy().into_owned());
                cur = dir.parent();
            }
            missing
        })
        .await
    else {
        return Vec::new();
    };
    job.await.unwrap_or_default()
}

/// The call's card diff as the result's `uiDiff`, once.
pub(super) fn with_card_diff(ctx: &ToolContext, mut output: ToolOutput) -> ToolOutput {
    if let Some(diff) = ctx.review.as_ref().and_then(|r| r.take_call_diff(ctx.call_id.as_str())) {
        output.meta = Some(serde_json::json!({ "uiDiff": diff }));
    }
    output
}

/// A committed `edit`: one file, `before` absent for a created file.
pub(super) async fn committed_edit(
    ctx: &ToolContext,
    abs: &AbsPath,
    before: ReviewContent,
    before_mode: Option<u32>,
    after: Vec<u8>,
    created_dirs: Vec<String>,
    output: ToolOutput,
) -> ToolOutput {
    let after_mode = if ctx.review.is_some() { file_mode(ctx, abs).await } else { None };
    let change = CallChange { path: text_of(abs), new_path: None, before, after: ReviewContent::bytes(after) };
    let modes = CallChangeModes { before_mode, after_mode, created_dirs };
    record_with_modes(ctx, vec![(change, modes)]).await;
    with_card_diff(ctx, output)
}

fn find<'a>(snapshots: &'a [Snapshot], path: &AbsPath) -> Option<&'a Snapshot> {
    let key = mixdog_scm::locks::path_key(path.as_path());
    snapshots.iter().find(|s| mixdog_scm::locks::path_key(s.path.as_path()) == key)
}

fn content(snapshot: Option<&Snapshot>) -> ReviewContent {
    snapshot.map_or(ReviewContent::Absent, Snapshot::review_content)
}

fn syntax_input_for(ctx: &ToolContext, target: &AbsPath, before_snap: Option<&Snapshot>, after_snap: Option<&Snapshot>) -> Option<SyntaxCheckInput> {
    if !mixdog_graph::syntax::is_supported_path(target.as_path()) {
        return None;
    }
    let after_snap = after_snap?;
    if after_snap.omitted().is_some() || before_snap.is_some_and(|s| s.omitted().is_some()) {
        return None;
    }
    let after = after_snap.bytes()?;
    let before = before_snap.and_then(Snapshot::bytes);
    if after.len() > mixdog_graph::syntax::MAX_SYNTAX_CHECK_BYTES || before.is_some_and(|b| b.len() > mixdog_graph::syntax::MAX_SYNTAX_CHECK_BYTES) {
        return None;
    }
    Some(SyntaxCheckInput { path: target.clone(), shown: display_path(target.as_path(), &ctx.cwd), before: before.map(<[u8]>::to_vec), after: after.to_vec() })
}

/// A committed `apply_patch`: `before` are the pre-patch snapshots, `paths` only the targets the
/// apply actually mutated, `renames` the (source, destination) pairs of V4A moves.
///
/// `announce`: the read state's invalidation (which the review follows) happens here, as Node's native apply does it once for
/// the batch. A sequence announces each unit as it commits ([`unit_committed`]), so its end does not announce again.
///
/// Returns pre/post byte pairs for syntax-supported mutated files so the caller can parse them on
/// the durability lane after releasing the patch lock.
pub(super) async fn committed_patch(
    ctx: &ToolContext,
    state: Option<&ReadState>,
    before: &[Snapshot],
    paths: &[AbsPath],
    renames: &[(AbsPath, AbsPath)],
    announce: bool,
) -> Vec<SyntaxCheckInput> {
    let key = |p: &AbsPath| mixdog_scm::locks::path_key(p.as_path());
    let syntax_paths: Vec<AbsPath> = {
        let mut seen = std::collections::HashSet::new();
        paths
            .iter()
            .chain(renames.iter().map(|(_, dest)| dest))
            .filter(|p| mixdog_graph::syntax::is_supported_path(p.as_path()) && seen.insert(key(p)))
            .cloned()
            .collect()
    };
    let need_review_or_state = (ctx.review.is_some() || state.is_some()) && !before.is_empty();
    if !need_review_or_state && syntax_paths.is_empty() {
        return Vec::new();
    }
    let capture_paths: &[AbsPath] = if need_review_or_state { paths } else { &syntax_paths };
    let Ok(Ok(after)) = capture(ctx, capture_paths, &std::collections::HashSet::new()).await else {
        return Vec::new();
    };
    let mut syntax_inputs = Vec::new();
    let mut syntax_seen = std::collections::HashSet::new();
    for (src, dest) in renames {
        if syntax_seen.insert(key(dest))
            && let Some(input) = syntax_input_for(ctx, dest, find(before, src), find(&after, dest))
        {
            syntax_inputs.push(input);
        }
        syntax_seen.insert(key(src));
    }
    for path in paths {
        if syntax_seen.insert(key(path))
            && let Some(input) = syntax_input_for(ctx, path, find(before, path), find(&after, path))
        {
            syntax_inputs.push(input);
        }
    }
    if !need_review_or_state {
        return syntax_inputs;
    }
    if let Some(state) = state {
        note_patch(ctx, state, before, &after, announce);
    }
    if ctx.review.is_none() {
        return syntax_inputs;
    }
    let mut changes = Vec::new();
    let mut renamed = std::collections::HashSet::new();
    for (src, dest) in renames {
        let before_snap = find(before, src);
        let dest_before_snap = find(before, dest);
        let after_snap = find(&after, dest);
        let created_dirs = if after_snap.is_some_and(|s| s.bytes().is_some() || s.omitted().is_some()) {
            dest_before_snap.map(|s| s.missing_parents().to_vec()).unwrap_or_default()
        } else {
            Vec::new()
        };
        changes.push((
            CallChange { path: text_of(src), new_path: Some(text_of(dest)), before: content(before_snap), after: content(after_snap) },
            CallChangeModes { before_mode: before_snap.and_then(Snapshot::mode), after_mode: after_snap.and_then(Snapshot::mode), created_dirs },
        ));
        renamed.insert(key(src));
        renamed.insert(key(dest));
    }
    for path in paths.iter().filter(|p| !renamed.contains(&key(p))) {
        let before_snap = find(before, path);
        let after_snap = find(&after, path);
        let created_dirs = if after_snap.is_some_and(|s| s.bytes().is_some() || s.omitted().is_some()) {
            before_snap.map(|s| s.missing_parents().to_vec()).unwrap_or_default()
        } else {
            Vec::new()
        };
        changes.push((
            CallChange { path: text_of(path), new_path: None, before: content(before_snap), after: content(after_snap) },
            CallChangeModes { before_mode: before_snap.and_then(Snapshot::mode), after_mode: after_snap.and_then(Snapshot::mode), created_dirs },
        ));
    }
    record_with_modes(ctx, changes).await;
    syntax_inputs
}
fn state_key(path: &AbsPath) -> String {
    super::common::fwd(path.as_path())
}

/// One sequence unit reached disk: its paths' cached answers are dropped at once (Node's `invalidateNativeCaches` after each
/// native unit), which is a boundary for the review of their worktrees.
///
/// Node's next `await` lets the delivery queued by that signal run before the next unit signals; an await that is ready does
/// not yield in Rust, so the yield is explicit.
pub(super) async fn unit_committed(state: Option<&ReadState>, paths: &[&AbsPath]) {
    let Some(state) = state else { return };
    let keys: Vec<String> = paths.iter().map(|p| state_key(p)).collect();
    state.invalidate(&keys.iter().map(String::as_str).collect::<Vec<_>>());
    tokio::task::yield_now().await;
}

/// What the read state learns from a committed patch (`recordNativeSnapshots`): a deleted file is
/// forgotten; a written one is recorded as patched. The patch inherits "the session holds the body"
/// only when the session had read exactly the bytes the patch started from.
fn note_patch(ctx: &ToolContext, state: &ReadState, before: &[Snapshot], after: &[Snapshot], announce: bool) {
    let scope = ctx.thread_id.to_string();
    let mut deleted = Vec::new();
    for snap in after {
        let key = state_key(&snap.path);
        if snap.bytes().is_none() && snap.version().is_none() {
            deleted.push(key);
            continue;
        }
        if announce {
            state.invalidate(&[key.as_str()]);
        } else {
            state.drop_cached(&[key.as_str()]);
        }
        let Some(version) = snap.version() else { continue };
        let prior = state.snapshot(Some(&scope), &key);
        let started = find(before, &snap.path);
        let proven = match (prior, started.and_then(Snapshot::bytes)) {
            (Some(prior), Some(bytes)) => {
                prior.content_hash.is_some() && (prior.body_delivered == Some(true) || covers_full_file(&prior)) && content_hash_of(bytes) == prior.content_hash
            }
            _ => false,
        };
        let meta = SnapshotMeta {
            pre_mutation: if proven { started.and_then(Snapshot::version) } else { None },
            content_hash: snap.bytes().and_then(content_hash_of),
            ..SnapshotMeta::new("apply_patch_native")
        };
        state.record(Some(&scope), &key, Some(version), meta);
    }
    if !deleted.is_empty() {
        let refs: Vec<&str> = deleted.iter().map(String::as_str).collect();
        if announce {
            state.forget_paths(&refs);
        } else {
            state.sweep_paths(&refs);
        }
    }
}

/// What the read state learns from a committed `edit` (`recordEditSnapshot`): cached answers about
/// the file are dropped and the session's snapshot becomes the edit, which keeps "the body was
/// delivered" only when the edit started from the file as the session last saw it.
pub(super) async fn note_edit(ctx: &ToolContext, state: &ReadState, abs: &AbsPath, pre: Option<FileVersion>, written: &[u8]) {
    let key = state_key(abs);
    state.invalidate(&[key.as_str()]);
    let Ok(stat) = ctx.files.stat(ctx.io.interactive, abs.clone()).await else { return };
    let meta = SnapshotMeta {
        replace_existing: true,
        pre_mutation: pre,
        content_hash: content_hash_of(written).or_else(|| Some(hash_text(""))),
        ..SnapshotMeta::new("edit")
    };
    state.record(Some(&ctx.thread_id.to_string()), &key, FileVersion::of(&stat), meta);
}
