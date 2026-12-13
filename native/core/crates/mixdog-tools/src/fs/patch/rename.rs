//! V4A renames: validated and built against the disk, applied as a move or an in-place rewrite, and the
//! delete-or-move other write tools share.

use super::tx::{MovedFile, not_moved_back};
use super::*;

pub(super) struct RenameOp {
    pub(super) src: AbsPath,
    pub(super) dest: AbsPath,
    pub(super) shown_src: String,
    pub(super) shown_dest: String,
    pub(super) content: Vec<u8>,
    /// The source as it was before the rename, to put back if the rename fails.
    pub(super) original: Vec<u8>,
    pub(super) dest_before: Option<Vec<u8>>,
    pub(super) lines_changed: usize,
    /// Source and destination are one file (a case-only rename, or two spellings of it).
    pub(super) same_file: bool,
    /// ...and the two spellings differ only in case: the file is renamed after the rewrite.
    pub(super) recase: bool,
}

impl RenameOp {
    /// The file changes paths ([`move_file`]), rather than being rewritten where both paths name it.
    pub(super) fn moves(&self) -> bool {
        !self.same_file || self.dest_before.is_none()
    }
}

/// Node `renameTargetsSamePhysicalFile`: two different spellings whose real paths agree (a junction
/// alias, or a case-only difference on a case-insensitive disk); both must exist.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn same_physical_file(ctx: &ToolContext, src: &AbsPath, dest: &AbsPath) -> Result<bool, ToolError> {
    if src == dest {
        return Ok(false);
    }
    let (a, b) = (src.as_path().to_path_buf(), dest.as_path().to_path_buf());
    on_lane(ctx, move || matches!((mixdog_workspace::pathguard::canonical(&a), mixdog_workspace::pathguard::canonical(&b)), (Ok(x), Ok(y)) if x == y)).await
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn validate_rename(ctx: &ToolContext, base: &AbsPath, section: &Section, seen_dest: &mut HashSet<String>) -> R<()> {
    let move_path = section.move_path.as_deref().unwrap_or_default();
    let src = resolve_path(base, &section.path)?;
    let dest = resolve_path(base, move_path)?;
    if src == dest {
        return text_err(format!("apply_patch: V4A rename source and destination are the same path ({})", section.path));
    }
    let case_only = path_key(&src) == path_key(&dest) && src != dest || same_physical_file(ctx, &src, &dest).await?;
    if !seen_dest.insert(path_key(&dest)) {
        return text_err(format!("apply_patch: duplicate V4A rename destination {move_path}"));
    }
    match stat_opt(ctx, &src).await? {
        Ok(st) => match st.kind {
            EntryKind::Special => {
                return text_err(format!("apply_patch: cannot patch special file (FIFO / character / block device / socket): {}", section.path));
            }
            EntryKind::File => {}
            _ => return text_err(format!("apply_patch: V4A rename source is not a regular file: {}", section.path)),
        },
        Err(e) => {
            return text_err(format!("apply_patch: V4A rename source missing or unreadable: {} ({})", section.path, errno(&e.kind)));
        }
    }
    match stat_opt(ctx, &dest).await? {
        Ok(st) => match st.kind {
            EntryKind::Special => {
                return text_err(format!("apply_patch: cannot patch special file (FIFO / character / block device / socket): {move_path}"));
            }
            EntryKind::Dir => return text_err(format!("apply_patch: V4A rename destination is a directory: {move_path}")),
            EntryKind::File => {
                if !case_only {
                    return text_err(format!("apply_patch: V4A rename destination already exists: {move_path}; delete it first or choose a new name"));
                }
            }
            _ => return text_err(format!("apply_patch: V4A rename destination is not a regular file: {move_path}")),
        },
        Err(e) if e.kind == FsErrorKind::NotFound => {}
        Err(e) => {
            return text_err(format!("apply_patch: V4A rename destination unreadable: {move_path} ({})", errno(&e.kind)));
        }
    }
    Ok(())
}

/// Checks every rename of the patch against each other and the other sections.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn plan_renames(ctx: &ToolContext, base: &AbsPath, renames: &[&Section], rest: &[&Section]) -> R<()> {
    let mut remaining = HashSet::new();
    for s in rest {
        remaining.insert(path_key(&resolve_path(base, &s.path)?));
    }
    let (mut seen_dest, mut seen_src) = (HashSet::new(), HashSet::new());
    for s in renames {
        let src_key = path_key(&resolve_path(base, &s.path)?);
        let move_path = s.move_path.as_deref().unwrap_or_default();
        let dest_key = path_key(&resolve_path(base, move_path)?);
        if !seen_src.insert(src_key.clone()) {
            return text_err(format!("apply_patch: duplicate V4A rename source {}", s.path));
        }
        if remaining.contains(&src_key) || remaining.contains(&dest_key) {
            return text_err(format!("apply_patch: V4A rename {} → {move_path} touches a path another section edits; split into separate patches.", s.path));
        }
        validate_rename(ctx, base, s, &mut seen_dest).await?;
    }
    Ok(())
}

/// The rename's new file content, computed from the source as it is now.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn build_rename(ctx: &ToolContext, base: &AbsPath, section: &Section, fuzzy: bool) -> R<RenameOp> {
    let move_path = section.move_path.as_deref().unwrap_or_default();
    let src = resolve_path(base, &section.path)?;
    let dest = resolve_path(base, move_path)?;
    let unreadable = |why: String| Stop::Text(format!("apply_patch: V4A rename source unreadable: {} ({why})", section.path));
    let bytes = match read_for_conversion(ctx, &src).await? {
        Ok(Some(b)) => b,
        Ok(None) => return Err(unreadable("ENOENT".to_owned())),
        Err(why) => return Err(unreadable(why)),
    };
    let (text, codec) =
        decode_patch_target(&bytes).map_err(|reason| unreadable(decode_message(&reason, &normalize_output_path(&src.as_path().to_string_lossy()))))?;
    let applied = apply_hunks(&Lines::split(&text), &section.hunks, fuzzy, (None, &section.path), None, "apply_patch", true).map_err(Stop::Text)?;
    let recase = path_key(&src) == path_key(&dest) && src != dest;
    let same_file = recase || same_physical_file(ctx, &src, &dest).await?;
    // Two names of one file: what the destination held is the source as read, not a second read of it.
    let dest_before = if same_file { Some(bytes.clone()) } else { read_opt(ctx, &dest).await? };
    Ok(RenameOp {
        shown_src: normalize_output_path(&section.path),
        shown_dest: normalize_output_path(move_path),
        content: encode_text(&applied.lines.join(), codec),
        original: bytes,
        dest_before,
        lines_changed: section.hunks.iter().map(|h| h.lines.len()).sum(),
        same_file,
        recase,
        src,
        dest,
    })
}

pub(super) fn rename_line(op: &RenameOp, dry: bool) -> String {
    let from = if dry { "undefined" } else { op.shown_src.as_str() };
    format!("OK {} (renamed from {from}, ~{} lines touched, engine=v4a-rename)", op.shown_dest, op.lines_changed)
}

/// What a rename answers when the file is no longer the bytes it was read as.
const RENAME_SOURCE_CHANGED: &str = "the source changed on disk during the rename; re-read it and retry";

/// Node `applyV4ARenameSection` past its dry run, for one ordered unit: the file is moved ([`move_file`]), or rewritten
/// where it is when both paths name it, only while it is still the bytes the rename was read from, and then given its
/// new casing; a failure leaves both paths as they were before the unit reports `V4A rename failed`, or the report says
/// what stayed changed. The writes are not cancellable half-way.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn apply_rename(ctx: &ToolContext, op: &RenameOp) -> R<()> {
    if op.moves() {
        return move_file(ctx, op, &mut Vec::new()).await;
    }
    let failed = |why: &str| text_err(format!("Error: apply_patch: V4A rename failed for {} → {} ({why})", op.shown_src, op.shown_dest));
    let at = if op.recase { &op.src } else { &op.dest };
    let before = op.dest_before.clone().unwrap_or_default();
    let request = WriteRequest { path: at.clone(), content: op.content.clone(), precondition: WritePrecondition::ContentEquals(before.clone()) };
    match ctx.files.write(ctx.io.durability, request).await {
        Ok(_) => {}
        Err(e) if matches!(e.kind, FsErrorKind::PreconditionFailed { .. }) => return failed(RENAME_SOURCE_CHANGED),
        Err(e) => return failed(&write_message(&e, at.as_path())),
    }
    if op.recase
        && let Err(e) = ctx.files.rename(ctx.io.durability, op.src.clone(), op.dest.clone(), true).await
    {
        let back = WriteRequest { path: op.src.clone(), content: before, precondition: WritePrecondition::ContentEquals(op.content.clone()) };
        let why = fs_message(&e, "rename", op.src.as_path());
        return match ctx.files.write(ctx.io.durability, back).await {
            Ok(_) => failed(&why),
            Err(kept) => failed(&format!("{why}; its new content was written and could not be taken back ({})", write_message(&kept, op.src.as_path()))),
        };
    }
    Ok(())
}

/// Moves a rename's source to its destination through the file service as the file it is, its mode and identity kept, and
/// only onto a destination that does not exist (the check and the move are one step); then gives it the rename's content.
/// The file moved must be the one the rename was read from: another version (a save in between) is moved back and the
/// rename fails. `moved` holds the move, recorded as it lands, while the file is at its destination. A move that does not
/// happen leaves no folder it created for the destination.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn move_file(ctx: &ToolContext, op: &RenameOp, moved: &mut Vec<MovedFile>) -> R<()> {
    let failed = |why: &str| text_err(format!("Error: apply_patch: V4A rename failed for {} → {} ({why})", op.shown_src, op.shown_dest));
    let lane = ctx.io.durability;
    let mut created = Vec::new();
    for dir in missing_folders(ctx, &op.dest).await.into_iter().rev() {
        match guarded(ctx, "apply_patch", ctx.files.create_dir(lane, dir.clone(), false)).await {
            Ok(Ok(())) => created.push(dir),
            Ok(Err(e)) if e.kind == FsErrorKind::AlreadyExists => {}
            _ => break,
        }
    }
    created.reverse();
    if let Some(parent) = op.dest.as_path().parent().and_then(|p| AbsPath::new(p.to_path_buf())) {
        let made = guarded(ctx, "apply_patch", ctx.files.create_dir(lane, parent.clone(), true)).await;
        if !matches!(made, Ok(Ok(()))) {
            remove_folders(ctx, &created).await;
        }
        if let Err(e) = made? {
            return text_err(format!("Error: {}", fs_message(&e, "mkdir", parent.as_path())));
        }
    }
    let renamed = publish_guarded(ctx, "apply_patch", ctx.files.rename(lane, op.src.clone(), op.dest.clone(), false)).await;
    if matches!(&renamed, Ok(Err(_))) || matches!(&renamed, Err(e) if matches!(e.code, ToolErrorCode::Cancelled)) {
        remove_folders(ctx, &created).await;
    }
    match renamed? {
        Ok(()) => moved.push(MovedFile { src: op.src.clone(), dest: op.dest.clone(), holds: op.original.clone(), created: created.clone() }),
        Err(e) if e.kind == FsErrorKind::AlreadyExists => return failed("destination appeared during the rename"),
        Err(FsError { kind: FsErrorKind::NoExclusiveMove { other_volume }, .. }) => {
            let why = if other_volume {
                "the source and the destination are on different volumes"
            } else {
                "the filesystem has no move that refuses to replace an existing file"
            };
            return failed(&format!(
                "move refused: {why}, so the move could replace a file created at the destination meanwhile; nothing was changed. Move the file with a shell command (`mv` or `Move-Item`) if that is intended"
            ));
        }
        Err(e) => return failed(&super::super::os_error::rename_message(&e, op.src.as_path(), op.dest.as_path())),
    }
    // Once moved, the step runs to its end: the call's cancel is not raced against it.
    let kept = if op.content == op.original {
        match ctx.files.read(ctx.io.interactive, op.dest.clone(), ReadRange::default()).await {
            Ok(read) if read.bytes == op.original => Ok(()),
            Ok(_) => Err(RENAME_SOURCE_CHANGED.to_owned()),
            Err(e) => Err(read_message(&e, op.dest.as_path())),
        }
    } else {
        let request = WriteRequest { path: op.dest.clone(), content: op.content.clone(), precondition: WritePrecondition::ContentEquals(op.original.clone()) };
        match ctx.files.write(lane, request).await {
            Ok(_) => {
                if let Some(last) = moved.last_mut() {
                    last.holds = op.content.clone();
                }
                Ok(())
            }
            Err(e) if matches!(e.kind, FsErrorKind::PreconditionFailed { .. }) => Err(RENAME_SOURCE_CHANGED.to_owned()),
            Err(e) => Err(write_message(&e, op.dest.as_path())),
        }
    };
    let Err(why) = kept else { return Ok(()) };
    if let Err(e) = ctx.files.rename(lane, op.dest.clone(), op.src.clone(), false).await {
        return failed(&format!("{why}; {}", not_moved_back(&e, &op.shown_src, &op.dest, &op.shown_dest)));
    }
    moved.pop();
    remove_folders(ctx, &created).await;
    failed(&why)
}

/// The folders above `path` that do not exist yet, deepest first.
pub(super) async fn missing_folders(ctx: &ToolContext, path: &AbsPath) -> Vec<AbsPath> {
    let mut missing = Vec::new();
    let mut dir = path.as_path().parent().and_then(|p| AbsPath::new(p.to_path_buf()));
    while let Some(at) = dir {
        match ctx.files.stat(ctx.io.interactive, at.clone()).await {
            Err(e) if e.kind == FsErrorKind::NotFound => {}
            _ => break,
        }
        dir = at.as_path().parent().and_then(|p| AbsPath::new(p.to_path_buf()));
        missing.push(at);
    }
    missing
}

/// Removes `folders` (deepest first) that a step created for nothing; one another writer has put something in, or
/// replaced with a file, stays.
pub(super) async fn remove_folders(ctx: &ToolContext, folders: &[AbsPath]) {
    for dir in folders {
        let _ = ctx.files.remove_empty_dir(ctx.io.durability, dir.clone()).await;
    }
}

/// `edit`'s `op: "delete"` (no `dest`) and `op: "move"` of one file, byte for byte, run as one batch is: validated,
/// snapshotted, rolled back on failure, and recorded for the turn review and the read state. Returns the warning rows the
/// batch adds, each on a line of its own.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(in crate::fs) async fn delete_or_move(
    ctx: &ToolContext,
    state: Option<Arc<ReadState>>,
    src: &AbsPath,
    dest: Option<&AbsPath>,
) -> Result<String, ToolError> {
    let base = &ctx.cwd;
    let opts = Options { fuzzy: false, reject_partial: true, dry: false, state };
    let src_text = src.as_path().to_string_lossy().into_owned();
    let (mut notices, mut syntax_checks) = (Notices::default(), Vec::new());
    let batch = async {
        let Some(dest) = dest else {
            // Removed through the call's file service, as the rest of the op is, never by the patch engine.
            let entries = [Entry { js: true, native: None, ..delete_entry(ctx, base, src.clone(), &src_text).await? }];
            let mut tx = begin_tx(ctx, &entries, &[], base).await?;
            // The turn review restores a delete from the bytes kept here: one it cannot restore exactly is not made.
            if let Some(omitted) = tx.snapshots.iter().find_map(Snapshot::omitted) {
                return text_err(delete_refusal_message(&shown(ctx, src), omitted));
            }
            tx.state = opts.state.clone();
            let outcome = apply_ops(ctx, base, &[], &entries, &opts, &mut tx).await;
            return finish_batch(ctx, &mut tx, outcome, false, &mut notices, &mut syntax_checks).await;
        };
        let section = Section {
            kind: Kind::Update,
            path: src_text.clone(),
            move_path: Some(dest.as_path().to_string_lossy().into_owned()),
            hunks: Vec::new(),
            lines: Vec::new(),
        };
        let recase = path_key(src) == path_key(dest) && src != dest;
        // Another path to the source itself (a linked folder) leaves nothing to move.
        if !recase && same_physical_file(ctx, src, dest).await? {
            return text_err(format!("edit: move destination {} is {} itself, reached by another path; nothing was moved", shown(ctx, dest), shown(ctx, src)));
        }
        validate_rename(ctx, base, &section, &mut HashSet::new()).await?;
        let mut tx = begin_tx(ctx, &[], &[&section], base).await?;
        tx.state = opts.state.clone();
        let Some(original) = read_opt(ctx, src).await? else {
            return text_err(format!("apply_patch: V4A rename source missing or unreadable: {} (ENOENT)", shown(ctx, src)));
        };
        // A case-only rename names one file: what the destination held is the source as read, not a second read of it.
        let dest_before = if recase { Some(original.clone()) } else { read_opt(ctx, dest).await? };
        let op = RenameOp {
            shown_src: shown(ctx, src),
            shown_dest: shown(ctx, dest),
            content: original.clone(),
            original,
            dest_before,
            lines_changed: 0,
            same_file: recase || same_physical_file(ctx, src, dest).await?,
            recase,
            src: src.clone(),
            dest: dest.clone(),
        };
        let outcome = apply_ops(ctx, base, std::slice::from_ref(&op), &[], &opts, &mut tx).await;
        finish_batch(ctx, &mut tx, outcome, false, &mut notices, &mut syntax_checks).await
    };
    match batch.await {
        Ok(text) => Ok(text.lines().filter(|line| line.starts_with("  WARN ")).map(|line| format!("\n{}", line.trim_start())).collect()),
        Err(Stop::Text(text)) => {
            let text = if text.starts_with("Error:") { text } else { format!("Error: {text}") };
            Err(fail(error_code(&text), text))
        }
        Err(Stop::Tool(e)) => Err(e),
    }
}
/// A rename as its own sequence unit, through the atomic rename executor, against the disk the earlier units left behind.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn rename_unit(ctx: &ToolContext, base: &AbsPath, unit: &Section, display: &str, opts: &Options) -> R<String> {
    validate_rename(ctx, base, unit, &mut HashSet::new()).await?;
    let op = build_rename(ctx, base, unit, opts.fuzzy).await?;
    if !opts.dry {
        apply_rename(ctx, &op).await?;
    }
    Ok(if opts.dry { format!("(dry-run) would rename {display} → {} (~{} lines touched)", op.shown_dest, op.lines_changed) } else { rename_line(&op, false) })
}
