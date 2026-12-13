//! The rollback state of one batch: snapshots and quarantine taken before it writes, undone or committed after.

use super::rename::remove_folders;
use super::*;

/// The rollback state of one batch (Node `applyCodexBatchWithRollback`); a sequence unit has no
/// snapshots, only the quarantine it commits itself.
#[derive(Default)]
pub(super) struct Tx {
    pub(super) snapshots: Vec<Snapshot>,
    pub(super) quarantine: Quarantine,
    pub(super) owns_commit: bool,
    /// Which of the batch's paths are V4A moves (source, destination), for the turn review.
    pub(super) renames: Vec<(AbsPath, AbsPath)>,
    /// The moves this batch made, in order.
    pub(super) moved: Vec<MovedFile>,
    /// The paths of the renames that rewrite a file where it is rather than move it: undone as any edit.
    pub(super) in_place: HashSet<String>,
    /// What the batch wrote through the file service, by path: the undo takes back only this content.
    pub(super) wrote: std::collections::HashMap<String, Vec<u8>>,
    /// The paths the batch removed through the file service.
    pub(super) removed: HashSet<String>,
    /// The paths handed to the native engine, which writes and removes them itself.
    pub(super) native: HashSet<String>,
    /// The case-only renames the batch made (from, to), in order.
    pub(super) recased: Vec<(AbsPath, AbsPath)>,
    /// The folders the batch made for the files it wrote.
    pub(super) created: Vec<AbsPath>,
    /// The session's read state, told what the batch commits.
    pub(super) state: Option<Arc<ReadState>>,
}

/// A file a batch moved: it is at `dest`, holding `holds` as far as the batch knows; `created` are the folders the move
/// made for it, deepest first.
pub(super) struct MovedFile {
    pub(super) src: AbsPath,
    pub(super) dest: AbsPath,
    pub(super) holds: Vec<u8>,
    pub(super) created: Vec<AbsPath>,
}

impl Tx {
    pub(super) fn unit() -> Self {
        Self { owns_commit: true, ..Self::default() }
    }
}

/// Snapshots every path the batch touches and refuses an edit whose bytes cannot be captured.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn begin_tx(ctx: &ToolContext, entries: &[Entry], renames: &[&Section], base: &AbsPath) -> R<Tx> {
    let mut paths: Vec<AbsPath> = Vec::new();
    let mut seen = HashSet::new();
    let mut rename_sources = HashSet::new();
    let mut extra: Vec<AbsPath> = Vec::new();
    for s in renames {
        let src = resolve_path(base, &s.path)?;
        rename_sources.insert(skey(&src));
        extra.push(src);
        extra.push(resolve_path(base, s.move_path.as_deref().unwrap_or_default())?);
    }
    for abs in entries.iter().map(|e| &e.abs).chain(extra.iter()) {
        if seen.insert(skey(abs)) {
            paths.push(abs.clone());
        }
    }
    let edited: HashSet<String> = entries.iter().filter(|e| e.kind != EKind::Delete).map(|e| skey(&e.abs)).collect();
    let delete_only: HashSet<String> = entries.iter().filter(|e| e.kind == EKind::Delete && !edited.contains(&skey(&e.abs))).map(|e| skey(&e.abs)).collect();
    let snapshots = capture(ctx, &paths, &delete_only).await?.map_err(|m| Stop::Text(format!("Error: {m}")))?;
    let edit_keys: HashSet<String> = entries.iter().filter(|e| e.kind == EKind::Modify).map(|e| skey(&e.abs)).chain(rename_sources).collect();
    if let Some((hit, omitted)) = snapshots.iter().find_map(|s| s.omitted().filter(|_| edit_keys.contains(&skey(&s.path))).map(|o| (s, o))) {
        return text_err(format!("Error: {}", refusal_message(&normalize_output_path(&hit.path.as_path().to_string_lossy()), omitted)));
    }
    let mut quarantine = Quarantine::default();
    quarantine.mark_omitted(&snapshots);
    let moves = renames
        .iter()
        .map(|s| Ok((resolve_path(base, &s.path)?, resolve_path(base, s.move_path.as_deref().unwrap_or_default())?)))
        .collect::<Result<Vec<_>, ToolError>>()?;
    Ok(Tx { snapshots, quarantine, renames: moves, ..Tx::default() })
}

/// Node `withRollback`: undoes the batch and words the outcome, including what could not be undone.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn roll_back(ctx: &ToolContext, tx: &mut Tx, outcome: String) -> R<String> {
    let errors = undo(ctx, tx).await?;
    Ok(if errors.is_empty() { format!("{outcome}\n{ROLLED_BACK}") } else { incomplete(&outcome, &errors) })
}

/// The call's context under a token of its own and no deadline, for the cleanup of what the call already changed (a
/// rollback, a quarantine commit): the call's cancel must not stop it half-way or before it starts.
pub(super) fn detached(ctx: &ToolContext) -> ToolContext {
    ToolContext {
        call_id: ctx.call_id.clone(),
        thread_id: ctx.thread_id.clone(),
        turn_id: ctx.turn_id.clone(),
        tool: ctx.tool.clone(),
        cwd: ctx.cwd.clone(),
        surface: ctx.surface,
        cancel: tokio_util::sync::CancellationToken::new(),
        deadline: None,
        progress: ctx.progress.clone(),
        io: ctx.io,
        approvals: ctx.approvals.clone(),
        files: ctx.files.clone(),
        processes: ctx.processes.clone(),
        options: ctx.options.clone(),
        review: ctx.review.clone(),
    }
}

/// Undoes the batch, whether or not the call was cancelled: only what the batch changed is put back, so a path it never
/// reached, or one another writer has written since, stays as it is. The answer lists what could not be undone,
/// including everything a rollback that could not run at all left in place.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn undo(ctx: &ToolContext, tx: &mut Tx) -> R<Vec<String>> {
    let ctx = &detached(ctx);
    let not_run = |path: &AbsPath| format!("{} — rollback could not run", normalize_output_path(&path.as_path().to_string_lossy()));
    let mut errors = tx.quarantine.rollback(ctx).await.unwrap_or_else(|_| vec!["quarantined deletes — rollback could not run".to_owned()]);
    // A move the batch did not make (or already put back) left both its paths as others left them, whatever they hold
    // now: only a move made is undone. A rename that rewrites its file in place is restored as any edit.
    let mut settled: HashSet<String> =
        tx.renames.iter().filter(|(src, _)| !tx.in_place.contains(&skey(src))).flat_map(|(src, dest)| [skey(src), skey(dest)]).collect();
    // A move is undone by moving the file back as it is (mode, identity), never over a file another writer put at its
    // source, and its bytes are put back only over the bytes the batch gave it. Both its paths are then settled; a step
    // that would destroy another writer's file is not taken, and the answer says where each file is.
    let mut left: HashSet<String> = HashSet::new();
    let mut folders: Vec<AbsPath> = Vec::new();
    for moved in std::mem::take(&mut tx.moved).into_iter().rev() {
        let (src_key, dest_key) = (skey(&moved.src), skey(&moved.dest));
        settled.extend([src_key.clone(), dest_key.clone()]);
        let (shown_src, shown_dest) = (shown(ctx, &moved.src), shown(ctx, &moved.dest));
        if let Err(e) = ctx.files.rename(ctx.io.durability, moved.dest.clone(), moved.src.clone(), false).await {
            errors.push(format!("{shown_src} — {}", not_moved_back(&e, &shown_src, &moved.dest, &shown_dest)));
            left.extend([src_key, dest_key]);
            continue;
        }
        folders.extend(moved.created);
        let Some(before) = tx.snapshots.iter().find(|s| skey(&s.path) == src_key).and_then(Snapshot::bytes) else { continue };
        if before == moved.holds.as_slice() {
            continue;
        }
        let request = WriteRequest { path: moved.src.clone(), content: before.to_vec(), precondition: WritePrecondition::ContentEquals(moved.holds) };
        if let Err(e) = ctx.files.write(ctx.io.durability, request).await {
            let why = if matches!(e.kind, FsErrorKind::PreconditionFailed { .. }) {
                "moved back, but another writer changed it after the move; its content was left as it is".to_owned()
            } else {
                format!("moved back, but its content was not restored ({})", write_message(&e, moved.src.as_path()))
            };
            errors.push(format!("{shown_src} — {why}"));
            left.insert(src_key);
        }
    }
    for (from, to) in std::mem::take(&mut tx.recased).into_iter().rev() {
        if let Err(e) = ctx.files.rename(ctx.io.durability, to.clone(), from.clone(), true).await {
            errors.push(format!("{} — its name was not put back ({})", shown(ctx, &from), fs_message(&e, "rename", to.as_path())));
        }
    }
    let (mut ours, mut kept) = (Vec::new(), Vec::new());
    for s in std::mem::take(&mut tx.snapshots) {
        let key = skey(&s.path);
        if left.contains(&key) {
            kept.push(s);
        } else if !settled.contains(&key) {
            // A path the batch never reached is as another writer left it; one the engine was given, or the batch
            // removed, is put back whole.
            let change = match tx.wrote.remove(&key) {
                Some(content) => Change::Wrote(content),
                None if tx.removed.contains(&key) || tx.native.contains(&key) => Change::Unknown,
                None => Change::None,
            };
            ours.push((s, change));
        }
    }
    let paths: Vec<AbsPath> = ours.iter().map(|(s, _)| s.path.clone()).collect();
    let (restore_errors, mut snapshots) = restore(ctx, ours).await.unwrap_or_else(|_| (paths.iter().map(not_run).collect(), Vec::new()));
    errors.extend(restore_errors);
    snapshots.append(&mut kept);
    // Once nothing the batch put in them is left, deepest first: a folder that holds anything else stays.
    folders.append(&mut tx.created);
    folders.sort_by_key(|dir| std::cmp::Reverse(dir.as_path().components().count()));
    remove_folders(ctx, &folders).await;
    // What could not be undone stays on disk, so the review lists it.
    if !errors.is_empty() && !snapshots.is_empty() {
        let paths: Vec<AbsPath> = snapshots.iter().map(|s| s.path.clone()).collect();
        committed_patch(ctx, tx.state.as_deref(), &snapshots, &paths, &tx.renames, true).await;
    }
    Ok(errors)
}

/// Where a moved file and its source are after moving it back from `dest` failed with `error`.
pub(super) fn not_moved_back(error: &FsError, shown_src: &str, dest: &AbsPath, shown_dest: &str) -> String {
    match error.kind {
        FsErrorKind::AlreadyExists => {
            format!("not moved back (another writer created a file there after the move, left as it is); the moved file stays at {shown_dest}")
        }
        FsErrorKind::NotFound => {
            format!("not moved back: the moved file is no longer at {shown_dest} (another writer moved or removed it), and nothing was put at {shown_src}")
        }
        _ => format!("not moved back ({}); the moved file stays at {shown_dest}", fs_message(error, "rename", dest.as_path())),
    }
}

fn incomplete(outcome: &str, errors: &[String]) -> String {
    format!("{outcome}\n--- rollback incomplete ---\n{}", errors.join("\n"))
}

/// A batch outcome: success commits the quarantine, failure rolls the batch back. `dry` runs
/// change nothing and report as they are.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn finish_batch(
    ctx: &ToolContext,
    tx: &mut Tx,
    outcome: R<String>,
    dry: bool,
    notices: &mut Notices,
    syntax_checks: &mut Vec<SyntaxCheckInput>,
) -> R<String> {
    match outcome {
        Ok(text) => {
            let tail = notices.rejected_tail();
            let text = wrap(&format!("{text}{tail}"), notices);
            if dry {
                return Ok(text);
            }
            let paths: Vec<AbsPath> = tx.snapshots.iter().map(|s| s.path.clone()).collect();
            syntax_checks.extend(committed_patch(ctx, tx.state.as_deref(), &tx.snapshots, &paths, &tx.renames, true).await);
            // The batch is published: removing its quarantine copies is cleanup the call's cancel does not stop.
            let leftovers = tx.quarantine.commit(&detached(ctx)).await?;
            Ok(if leftovers.is_empty() { text } else { format!("{text}\n{}", leftovers.join("\n")) })
        }
        Err(Stop::Text(e)) => {
            let text = wrap(&e, notices);
            if dry { text_err(text) } else { text_err(roll_back(ctx, tx, text).await?) }
        }
        Err(Stop::Tool(mut e)) => {
            if !dry {
                // A cancelled or failed batch is undone; what could not be undone is still on disk, so the answer says so.
                let errors = undo(ctx, tx).await?;
                if !errors.is_empty() {
                    e.message_for_model = incomplete(&e.message_for_model, &errors);
                }
            }
            Err(Stop::Tool(e))
        }
    }
}
