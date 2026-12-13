//! `apply_patch`: V4A patches (`*** Begin Patch` … `*** End Patch`) over one or more files.
//!
//! Two routes, chosen as Node chooses them. A patch over one file, or one holding a rename, is a
//! batch: it is validated in full, then written as one unit, and a failure reports that every
//! touched path was left as it was. A patch over several files is a sequence: each file's section
//! is converted against the disk the earlier sections left behind, and a section that fails is
//! reported while the others stay committed. The text engine is `patch_hunk`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::fs::EntryKind;
use mixdog_core_api::domain::fs::FsError;
use mixdog_core_api::domain::fs::FsErrorKind;
use mixdog_core_api::domain::fs::ReadRange;
use mixdog_core_api::domain::fs::WritePrecondition;
use mixdog_core_api::domain::fs::WriteRequest;
use mixdog_core_api::domain::tool::Freeform;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_js::js_trim;
use mixdog_protocol::JsonValue;

use super::common::*;
use super::os_error::fs_message;
use super::os_error::read_message;
use super::os_error::write_message;
use super::patch_guard::Change;
use super::patch_guard::EDIT_MAX_BYTES;
use super::patch_guard::Quarantine;
use super::patch_guard::SNAPSHOT_MAX_BYTES;
use super::patch_guard::Snapshot;
use super::patch_guard::capture;
use super::patch_guard::content_edit_refusal;
use super::patch_guard::decode_patch_target;
use super::patch_guard::delete_refusal_message;
use super::patch_guard::normalize_output_path;
use super::patch_guard::on_lane;
use super::patch_guard::read_for_conversion;
use super::patch_guard::read_present;
use super::patch_guard::refusal_message;
use super::patch_guard::restore;
use super::patch_hunk::Kind;
use super::patch_hunk::Lines;
use super::patch_hunk::Notices;
use super::patch_hunk::Section;
use super::patch_hunk::UHunk;
use super::patch_hunk::apply_hunks;
use super::patch_hunk::apply_unified_hunks;
use super::patch_hunk::unified_update_hunks;
use super::patch_hunk::unnumbered_uhunks;
use super::patch_native::NativeEntry;
use super::patch_native::failure_context;
use super::patch_native::failure_path;
use super::patch_native::render;
use super::patch_native::run_engine;
use super::patch_native::uses_js_writer;
use super::patch_parse::UnifiedAnchors;
use super::patch_parse::has_bare_hunk;
use super::patch_parse::is_counted_header;
use super::patch_parse::is_v4a;
use super::patch_parse::parse_unified_as_v4a;
use super::patch_parse::parse_v4a;
use super::patch_parse::salvage_opening;
use super::patch_parse::strip_diff_prefix;
use super::patch_redirect::redirect_sections;
use super::patch_redirect::relative_inside;
use super::patch_redirect::relocated_header;
use super::patch_review::SyntaxCheckInput;
use super::patch_review::check_patch_syntax;
use super::patch_review::committed_patch;
use super::patch_review::unit_committed;
use super::patch_review::with_card_diff;
use super::patch_unified::UFile;
use super::patch_unified::parse_patch;
use super::read_state::ReadState;
use crate::orch::util::spec_from_def;
use std::sync::Arc;

const PATCH_SPEC: &str = include_str!("specs/apply_patch.json");
const ROLLED_BACK: &str = "--- rolled back: every touched path was restored to its pre-patch state ---";
/// What a patch that names no file gets, V4A or unified.
const NO_HEADER: &str = "Error: apply_patch: a file section header could not be parsed (no target path). Each section must start with a valid header: `*** Update File: <path>` / `*** Add File: <path>` / `*** Delete File: <path>` (V4A), or a `--- a/<path>` + `+++ b/<path>` pair (unified). Wrap multi-hunk V4A edits in a `*** Begin Patch` / `*** End Patch` envelope and pass format:\"v4a\".";
const DRY_SEQUENCE_NOTE: &str =
    "\n(dry_run: each section validated against unchanged disk; a section depending on an earlier section's edits may report a false failure)";
const EXCERPT_MAX_FILES: usize = 3;
const EXCERPT_MAX_LINES: usize = 6;
const EXCERPT_MAX_CHARS: usize = 700;
const SEEN_SCOPES_CAP: usize = 64;
const SEEN_FILES_CAP: usize = 300;

pub struct ApplyPatchTool {
    spec: ToolSpec,
    /// The raw-text form of the definition (`freeformDescription`, `freeform`).
    freeform: Freeform,
    /// Files each thread has patched, for the repeat-gated post-patch excerpt.
    seen: Mutex<Vec<(String, Vec<String>)>>,
    /// What the session remembers of its files; a patch tells it what it wrote.
    state: Option<Arc<ReadState>>,
}

impl ApplyPatchTool {
    pub fn new() -> Self {
        let entry: JsonValue = serde_json::from_str(PATCH_SPEC).expect("embedded tool spec is valid JSON");
        Self {
            spec: spec_from_def(PATCH_SPEC, false, &["fs-write"]),
            freeform: Freeform::from_definition(&entry).expect("the spec's freeform"),
            seen: Mutex::new(Vec::new()),
            state: None,
        }
    }

    /// The read state shared with `read`, keyed by the call's thread.
    #[must_use]
    pub fn with_state(mut self, state: Arc<ReadState>) -> Self {
        self.state = Some(state);
        self
    }
}

impl Default for ApplyPatchTool {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a step stopped: a model-facing failure text, or a cancellation/deadline.
#[allow(clippy::large_enum_variant, reason = "private stop retains canonical ToolError by value; preserve its existing allocation and error payload contract")]
enum Stop {
    Text(String),
    Tool(ToolError),
}

impl From<ToolError> for Stop {
    fn from(e: ToolError) -> Self {
        Stop::Tool(e)
    }
}

type R<T> = Result<T, Stop>;

/// The entry of a patch path: `raw`, against `base`, is admitted for a write before the OS sees it.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn admit_write(ctx: &ToolContext, base: &AbsPath, raw: &str) -> Result<AbsPath, ToolError> {
    let refuse = |text: String| crate::orch::util::refused("write-path-guard", text);
    if url_as_path(raw) {
        return Err(refuse(URL_AS_PATH.to_owned()));
    }
    admit(ctx, base, raw, Access::Write).await?.map_err(refuse)
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn text_err<T>(message: impl Into<String>) -> R<T> {
    Err(Stop::Text(message.into()))
}

fn errno(kind: &FsErrorKind) -> &'static str {
    match kind {
        FsErrorKind::NotFound => "ENOENT",
        FsErrorKind::IsADirectory => "EISDIR",
        FsErrorKind::NotADirectory => "ENOTDIR",
        FsErrorKind::PermissionDenied => "EACCES",
        _ => "EIO",
    }
}

fn path_key(abs: &AbsPath) -> String {
    let s = abs.as_path().to_string_lossy().into_owned();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

fn shown(ctx: &ToolContext, abs: &AbsPath) -> String {
    display_path(abs.as_path(), &ctx.cwd)
}

fn decode_message(reason: &str, display: &str) -> String {
    if reason == "nul_without_utf16_bom" {
        format!(
            "apply_patch: {display} has NUL bytes without a decidable text encoding — refusing to rewrite it, because any codec choice would corrupt the file."
        )
    } else if reason.starts_with("utf16 body") {
        format!("apply_patch: {display} is malformed UTF-16 (odd payload length) — refusing to rewrite it, because the dangling byte cannot be preserved.")
    } else {
        format!("apply_patch: {display} is neither valid UTF-8 nor BOM-marked UTF-16 — refusing to rewrite it, because the edit would transcode every byte.")
    }
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn read_opt(ctx: &ToolContext, abs: &AbsPath) -> R<Option<Vec<u8>>> {
    let read = guarded(ctx, "apply_patch", ctx.files.read(ctx.io.interactive, abs.clone(), ReadRange::default())).await?;
    match read {
        Ok(b) => Ok(Some(b.bytes)),
        Err(e) if e.kind == FsErrorKind::NotFound => Ok(None),
        Err(e) => Err(Stop::Tool(fs_failure(&e, &shown(ctx, abs)))),
    }
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn stat_opt(ctx: &ToolContext, abs: &AbsPath) -> R<Result<mixdog_core_api::domain::fs::FileStat, FsError>> {
    Ok(guarded(ctx, "apply_patch", ctx.files.stat(ctx.io.interactive, abs.clone())).await?)
}

// ---- section coalescing ----

/// Repeated plain Update sections on one file merge; a Delete then Add of one path collapses into
/// the single end state it describes. Anything else on one path is a conflict.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn coalesce(ctx: &ToolContext, base: &AbsPath, sections: Vec<Section>) -> R<Vec<Section>> {
    let mut out: Vec<Section> = Vec::new();
    let mut index: Vec<(String, usize)> = Vec::new();
    for section in sections {
        let abs = resolve_path(base, &section.path)?;
        let key = path_key(&abs);
        let Some(&(_, at)) = index.iter().find(|(k, _)| *k == key) else {
            index.push((key, out.len()));
            out.push(section);
            continue;
        };
        let prior = &out[at];
        if prior.kind == Kind::Delete && section.kind == Kind::Add && prior.move_path.is_none() && section.move_path.is_none() {
            let added = section.lines.clone();
            match read_opt(ctx, &abs).await? {
                None => {
                    out[at] = Section { hunks: Vec::new(), ..section };
                    continue;
                }
                Some(raw) if !raw.contains(&0) => {
                    let current = Lines::split(&String::from_utf8_lossy(&raw)).text;
                    let hunk = super::patch_hunk::Hunk {
                        anchors: Vec::new(),
                        lines: current.iter().map(|l| format!("-{l}")).chain(added.iter().map(|l| format!("+{l}"))).collect(),
                        eof: false,
                    };
                    out[at] = Section { kind: Kind::Update, path: section.path, move_path: None, hunks: vec![hunk], lines: Vec::new() };
                    continue;
                }
                Some(_) => {}
            }
        }
        let prior = &out[at];
        if !(prior.kind == Kind::Update && section.kind == Kind::Update && prior.move_path.is_none() && section.move_path.is_none()) {
            return text_err(format!("apply_patch: conflicting operations target {}; only repeated plain Update File sections can be merged", section.path));
        }
        out[at].hunks.extend(section.hunks);
    }
    Ok(out)
}

// ---- planned changes ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum EKind {
    Create,
    Delete,
    Modify,
}

impl EKind {
    fn label(self) -> &'static str {
        match self {
            EKind::Create => "Create",
            EKind::Delete => "Delete",
            EKind::Modify => "Modify",
        }
    }
}

struct Entry {
    kind: EKind,
    abs: AbsPath,
    shown: String,
    added: usize,
    removed: usize,
    content: Vec<u8>,
    before: Option<Vec<u8>>,
    /// Written by the codec-preserving writer: new files, UTF-16 files, paths outside the base.
    js: bool,
    /// Applied by the engine: in-base updates and deletes.
    native: Option<NativeEntry>,
    /// Why the codec-preserving writer cannot apply this entry; reported once the engine ran.
    error: Option<String>,
    /// Why the engine must not be given this target (the file would not round-trip as UTF-8).
    gate: Option<String>,
}

impl Entry {
    fn created(abs: AbsPath, shown: String, added: usize, content: Vec<u8>) -> Self {
        Self { kind: EKind::Create, abs, shown, added, removed: 0, content, before: None, js: true, native: None, error: None, gate: None }
    }

    fn deleted(abs: AbsPath, shown: String, removed: usize, before: Option<Vec<u8>>, js: bool, native: Option<NativeEntry>) -> Self {
        Self { kind: EKind::Delete, abs, shown, added: 0, removed, content: Vec::new(), before, js, native, error: None, gate: None }
    }

    fn modified_native(
        abs: AbsPath,
        shown: String,
        (added, removed): (usize, usize),
        before: Option<Vec<u8>>,
        native: NativeEntry,
        gate: Option<String>,
    ) -> Self {
        Self { kind: EKind::Modify, abs, shown, added, removed, content: Vec::new(), before, js: false, native: Some(native), error: None, gate }
    }

    fn modified_js(abs: AbsPath, shown: String, (added, removed): (usize, usize), before: Option<Vec<u8>>, content: Vec<u8>, error: Option<String>) -> Self {
        Self { kind: EKind::Modify, abs, shown, added, removed, content, before, js: true, native: None, error, gate: None }
    }
}

struct RenameOp {
    src: AbsPath,
    dest: AbsPath,
    shown_src: String,
    shown_dest: String,
    content: Vec<u8>,
    /// The source as it was before the rename, to put back if the rename fails.
    original: Vec<u8>,
    dest_before: Option<Vec<u8>>,
    lines_changed: usize,
    /// Source and destination are one file (a case-only rename, or two spellings of it).
    same_file: bool,
    /// ...and the two spellings differ only in case: the file is renamed after the rewrite.
    recase: bool,
}

impl RenameOp {
    /// The file changes paths ([`move_file`]), rather than being rewritten where both paths name it.
    fn moves(&self) -> bool {
        !self.same_file || self.dest_before.is_none()
    }
}

/// One section as the change it makes to the disk as it is now; `None` when none of its hunks
/// does anything. Errors are the bare messages Node's conversion throws.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn convert(ctx: &ToolContext, base: &AbsPath, section: &Section, fuzzy: bool, reject_partial: bool, notices: &mut Notices) -> R<Option<Entry>> {
    let abs = resolve_path(base, &section.path)?;
    let display = section.path.replace('\\', "/");
    match section.kind {
        Kind::Add => Ok(Some(add_entry(section, abs, &display))),
        Kind::Delete => delete_entry(ctx, base, abs, &display).await.map(Some),
        Kind::Update => update_entry(ctx, base, section, abs, &display, (fuzzy, reject_partial), notices).await,
    }
}

fn add_entry(section: &Section, abs: AbsPath, display: &str) -> Entry {
    let mut content = section.lines.join("\n");
    content.push('\n');
    Entry::created(abs, normalize_output_path(display), section.lines.len(), content.into_bytes())
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn delete_entry(ctx: &ToolContext, base: &AbsPath, abs: AbsPath, display: &str) -> R<Entry> {
    // Only a file that reads as valid UTF-8 text within the snapshot limit has lines to show.
    let bytes = read_present(ctx, &abs, SNAPSHOT_MAX_BYTES, true).await?;
    let deleted_lines: Vec<String> = bytes
        .as_deref()
        .filter(|b| std::str::from_utf8(b).is_ok())
        .and_then(|b| decode_patch_target(b).ok())
        .map(|(text, _)| Lines::split(&text).text)
        .unwrap_or_default();
    let removed = deleted_lines.len();
    let js = uses_js_writer(ctx, base, &abs, true).await?;
    let native = (!js).then(|| NativeEntry::v4a(true, header_of(base, &abs, display), abs.clone(), Vec::new(), deleted_lines));
    Ok(Entry::deleted(abs, normalize_output_path(display), removed, bytes, js, native))
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn update_entry(
    ctx: &ToolContext,
    base: &AbsPath,
    section: &Section,
    abs: AbsPath,
    display: &str,
    (fuzzy, reject_partial): (bool, bool),
    notices: &mut Notices,
) -> R<Option<Entry>> {
    let out_of_base = !abs.as_path().starts_with(base.as_path());
    let shown_path = normalize_output_path(display);
    let full_text = normalize_output_path(&abs.as_path().to_string_lossy());
    let bytes = match read_for_conversion(ctx, &abs).await? {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return text_err(format!("V4A update target unreadable: {} (ENOENT).", section.path)),
        Err(why) => return text_err(format!("V4A update target unreadable: {} ({why}).", section.path)),
    };
    let (text, codec) = decode_patch_target(&bytes)
        .map_err(|reason| Stop::Text(format!("V4A update target unreadable: {} ({}).", section.path, decode_message(&reason, &full_text))))?;
    let js = out_of_base || codec.encoding != Encoding::Utf8 || uses_js_writer(ctx, base, &abs, false).await?;
    // The hunks are resolved the same way for both writers; only who applies them differs.
    let hunks = unified_update_hunks(&Lines::split(&text), &section.hunks, fuzzy, &section.path, display, notices, reject_partial).map_err(Stop::Text)?;
    if hunks.is_empty() {
        return Ok(None);
    }
    let count = |tag: char| hunks.iter().flat_map(|h| &h.lines).filter(|l| l.starts_with(tag)).count();
    let changed = (count('+'), count('-'));
    if !js {
        let native = NativeEntry::v4a(false, header_of(base, &abs, display), abs.clone(), hunks, Vec::new());
        return Ok(Some(Entry::modified_native(abs, shown_path, changed, Some(bytes), native, None)));
    }
    let (content, error) = match apply_unified_hunks(&Lines::split(&text), &hunks, if fuzzy { 2 } else { 0 }, &shown_path) {
        Ok(applied) => (encode_text(&applied.join(), codec), None),
        Err(message) => (Vec::new(), Some(message)),
    };
    Ok(Some(Entry::modified_js(abs, shown_path, changed, Some(bytes), content, error)))
}
// ---- renames ----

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
async fn plan_renames(ctx: &ToolContext, base: &AbsPath, renames: &[&Section], rest: &[&Section]) -> R<()> {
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
async fn build_rename(ctx: &ToolContext, base: &AbsPath, section: &Section, fuzzy: bool) -> R<RenameOp> {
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

fn rename_line(op: &RenameOp, dry: bool) -> String {
    let from = if dry { "undefined" } else { op.shown_src.as_str() };
    format!("OK {} (renamed from {from}, ~{} lines touched, engine=v4a-rename)", op.shown_dest, op.lines_changed)
}

// ---- applying ----

fn count_label(count: usize, singular: &str) -> String {
    format!("{count} {singular}{}", if count == 1 { "" } else { "s" })
}

/// What an apply reports for `entries`: a header, then one row per entry.
fn summary(entries: &[&Entry], js: bool, dry: bool) -> String {
    let verb = if dry { "Checked" } else { "Applied" };
    let engine = if js { "JS" } else { "Native" };
    let mut lines = vec![format!("{verb} {} ({engine}){}", count_label(entries.len(), "File"), if dry { " Dry Run" } else { "" })];
    for e in entries {
        let detail = if js {
            let mut parts = Vec::new();
            if e.added > 0 {
                parts.push(format!("+{}", count_label(e.added, "Line")));
            }
            if e.removed > 0 {
                parts.push(format!("-{}", count_label(e.removed, "Line")));
            }
            parts.join(" · ")
        } else {
            let mut parts = Vec::new();
            if e.added > 0 {
                parts.push(format!("+{}", e.added));
            }
            if e.removed > 0 {
                parts.push(format!("-{}", e.removed));
            }
            parts.join("/")
        };
        lines.push(if detail.is_empty() {
            format!("  OK {} {}", e.kind.label(), e.shown)
        } else {
            format!("  OK {} {} — {detail}", e.kind.label(), e.shown)
        });
    }
    lines.join("\n")
}

/// The path a section writes as its patch header: relative to the base when the patch named it
/// absolutely and it lies inside.
fn header_of(base: &AbsPath, abs: &AbsPath, display: &str) -> String {
    if std::path::Path::new(display).is_absolute()
        && let Some(rel) = relative_inside(base.as_path(), abs.as_path()).filter(|r| !r.as_os_str().is_empty())
    {
        return fwd(&rel);
    }
    display.to_owned()
}

/// Node `deleteOnlyPaths`: the targets a patch only deletes, which keep the smaller snapshot limit.
fn delete_only_keys(targets: &[(AbsPath, bool)]) -> HashSet<String> {
    let others: HashSet<String> = targets.iter().filter(|(_, delete)| !delete).map(|(p, _)| skey(p)).collect();
    targets.iter().filter(|(p, delete)| *delete && !others.contains(&skey(p))).map(|(p, _)| skey(p)).collect()
}

/// The pre-patch state the review and post-patch syntax check see of a sequence's targets; nothing on dry runs.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn snapshot_units(ctx: &ToolContext, opts: &Options, paths: &[AbsPath], targets: &[(AbsPath, bool)]) -> R<Vec<Snapshot>> {
    if opts.dry {
        return Ok(Vec::new());
    }
    let delete_only = delete_only_keys(targets);
    if ctx.review.is_none() && opts.state.is_none() {
        let syntax_paths: Vec<AbsPath> =
            paths.iter().filter(|p| !delete_only.contains(&skey(p)) && mixdog_graph::syntax::is_supported_path(p.as_path())).cloned().collect();
        if syntax_paths.is_empty() {
            return Ok(Vec::new());
        }
        return Ok(capture(ctx, &syntax_paths, &HashSet::new()).await?.unwrap_or_default());
    }
    Ok(capture(ctx, paths, &delete_only).await?.unwrap_or_default())
}

fn skey(abs: &AbsPath) -> String {
    mixdog_scm::locks::path_key(abs.as_path())
}

/// The rollback state of one batch (Node `applyCodexBatchWithRollback`); a sequence unit has no
/// snapshots, only the quarantine it commits itself.
#[derive(Default)]
struct Tx {
    snapshots: Vec<Snapshot>,
    quarantine: Quarantine,
    owns_commit: bool,
    /// Which of the batch's paths are V4A moves (source, destination), for the turn review.
    renames: Vec<(AbsPath, AbsPath)>,
    /// The moves this batch made, in order.
    moved: Vec<MovedFile>,
    /// The paths of the renames that rewrite a file where it is rather than move it: undone as any edit.
    in_place: HashSet<String>,
    /// What the batch wrote through the file service, by path: the undo takes back only this content.
    wrote: std::collections::HashMap<String, Vec<u8>>,
    /// The paths the batch removed through the file service.
    removed: HashSet<String>,
    /// The paths handed to the native engine, which writes and removes them itself.
    native: HashSet<String>,
    /// The case-only renames the batch made (from, to), in order.
    recased: Vec<(AbsPath, AbsPath)>,
    /// The folders the batch made for the files it wrote.
    created: Vec<AbsPath>,
    /// The session's read state, told what the batch commits.
    state: Option<Arc<ReadState>>,
}

/// A file a batch moved: it is at `dest`, holding `holds` as far as the batch knows; `created` are the folders the move
/// made for it, deepest first.
struct MovedFile {
    src: AbsPath,
    dest: AbsPath,
    holds: Vec<u8>,
    created: Vec<AbsPath>,
}

impl Tx {
    fn unit() -> Self {
        Self { owns_commit: true, ..Self::default() }
    }
}

/// Snapshots every path the batch touches and refuses an edit whose bytes cannot be captured.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn begin_tx(ctx: &ToolContext, entries: &[Entry], renames: &[&Section], base: &AbsPath) -> R<Tx> {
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
async fn roll_back(ctx: &ToolContext, tx: &mut Tx, outcome: String) -> R<String> {
    let errors = undo(ctx, tx).await?;
    Ok(if errors.is_empty() { format!("{outcome}\n{ROLLED_BACK}") } else { incomplete(&outcome, &errors) })
}

/// The call's context under a token of its own and no deadline, for the cleanup of what the call already changed (a
/// rollback, a quarantine commit): the call's cancel must not stop it half-way or before it starts.
fn detached(ctx: &ToolContext) -> ToolContext {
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
fn not_moved_back(error: &FsError, shown_src: &str, dest: &AbsPath, shown_dest: &str) -> String {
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
async fn finish_batch(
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

/// Refuses, before anything is written, a binary or oversized edit target, an Add over an existing file and a JS-written
/// delete of a missing one.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn check_targets(ctx: &ToolContext, entries: &[Entry]) -> R<()> {
    for e in entries.iter().filter(|e| e.kind == EKind::Modify) {
        if let Some(refusal) = content_edit_refusal(ctx, &e.abs, &e.shown).await? {
            return text_err(format!("Error: {refusal}"));
        }
    }
    for e in entries {
        match e.kind {
            EKind::Create => {
                if stat_opt(ctx, &e.abs).await?.is_ok() {
                    return text_err(format!("Error: apply_patch: Add File target already exists: {}; read it and use Update File instead", e.shown));
                }
            }
            // A native delete of a missing file is reported by the engine in its own words.
            EKind::Delete if e.native.is_none() => {
                if let Err(err) = stat_opt(ctx, &e.abs).await? {
                    if err.kind == FsErrorKind::NotFound {
                        return text_err(format!("Error: ENOENT: no such file or directory, lstat '{}'", e.abs.as_path().display()));
                    }
                    return Err(Stop::Tool(fs_failure(&err, &e.shown)));
                }
            }
            EKind::Delete | EKind::Modify => {}
        }
    }
    Ok(())
}

/// The error report of a native apply that skipped some files: the written ones summarised, each skipped one with the
/// engine's reason and context.
async fn native_partial_report(ctx: &ToolContext, units: &[NativeEntry], native: &[&Entry], skipped: &[(String, String)], fuzz: usize, dry: bool) -> String {
    let skipped_names: Vec<String> = skipped.iter().flat_map(|(path, _)| [path.replace('\\', "/"), strip_diff_prefix(path).replace('\\', "/")]).collect();
    let written: Vec<&Entry> =
        native.iter().copied().filter(|e| !skipped_names.contains(&e.native.as_ref().map_or_else(String::new, |n| n.header.clone()))).collect();
    let (verb, verb_label) = if dry { ("checked", "Checked") } else { ("applied", "Applied") };
    let mut lines = vec![format!(
        "Error: Patch Partially {verb_label} ({} {verb} · {} Skipped) (Native)",
        count_label(written.len(), "File"),
        count_label(skipped.len(), "File")
    )];
    lines.extend(summary(&written, false, dry).split('\n').skip(1).map(str::to_owned));
    for (path, reason) in skipped {
        let context = failure_context(ctx, units, path, fuzz).await;
        lines.push(format!("  SKIP {} — {reason}{context}", if path.is_empty() { "(unknown)" } else { path.as_str() }));
    }
    lines.join("\n")
}

/// Writes the renames and entries as one unit, or only checks them when `dry`. The error text is
/// complete, including its `Error: ` prefix.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn apply_ops(ctx: &ToolContext, base: &AbsPath, renames: &[RenameOp], entries: &[Entry], opts: &Options, tx: &mut Tx) -> R<String> {
    let (fuzzy, dry) = (opts.fuzzy, opts.dry);
    tx.in_place.extend(renames.iter().filter(|op| !op.moves()).flat_map(|op| [skey(&op.src), skey(&op.dest)]));
    check_targets(ctx, entries).await?;
    // Deletes of files that are never snapshotted run last, as quarantine moves.
    let mut protected: Vec<&Entry> = Vec::new();
    if !dry {
        for e in entries.iter().filter(|e| e.kind == EKind::Delete) {
            if tx.quarantine.needs(ctx, &e.abs).await? {
                protected.push(e);
            }
        }
    }
    let is_protected = |e: &Entry| protected.iter().any(|p| std::ptr::eq(*p, e));
    let native: Vec<&Entry> = entries.iter().filter(|e| e.native.is_some() && !is_protected(e)).collect();
    let js: Vec<&Entry> = entries.iter().filter(|e| (e.kind == EKind::Create || e.js) && !is_protected(e)).collect();
    let mut parts = Vec::new();
    if !native.is_empty() {
        parts.push(summary(&native, false, dry));
    }
    if !js.is_empty() {
        parts.push(summary(&js, true, dry));
    }
    let fuzz = if fuzzy { 2 } else { 0 };
    if !native.is_empty() {
        // The native engine rewrites files as UTF-8: a target it cannot round-trip is refused.
        if let Some(gate) = native.iter().find_map(|e| e.gate.clone()) {
            return text_err(format!("Error: {gate}"));
        }
        let units: Vec<NativeEntry> = native.iter().filter_map(|e| e.native.clone()).collect();
        if !dry {
            tx.native.extend(native.iter().map(|e| skey(&e.abs)));
        }
        match run_engine(ctx, base, render(&units), fuzz, opts.reject_partial, dry).await.map_err(Stop::Tool)? {
            Err(message) => {
                let context = failure_context(ctx, &units, &failure_path(&message, &units), fuzz).await;
                return text_err(format!("Error: native patch failed — {message}{context}"));
            }
            Ok(stats) if !stats.failed.is_empty() => {
                // Some files were skipped (`reject_partial: false`); the report is an error.
                let skipped: Vec<(String, String)> = stats.failed.iter().map(|f| (f.descriptor.clone(), f.reason.clone())).collect();
                return Err(Stop::Text(native_partial_report(ctx, &units, &native, &skipped, fuzz, dry).await));
            }
            Ok(_) => {
                #[cfg(test)]
                cancel_tests::native_committed();
                // What the engine left at each of its paths is what the batch wrote there: the undo takes back that and
                // no later save. The read is not raced against the call's cancel: a path it cannot read stays the engine's.
                for e in &native {
                    let key = skey(&e.abs);
                    match ctx.files.read(ctx.io.interactive, e.abs.clone(), ReadRange::default()).await {
                        Ok(read) => {
                            tx.native.remove(&key);
                            tx.wrote.insert(key, read.bytes);
                        }
                        Err(err) if err.kind == FsErrorKind::NotFound => {
                            tx.native.remove(&key);
                            tx.removed.insert(key);
                        }
                        Err(_) => {}
                    }
                }
            }
        }
    }
    if let Some(message) = js.iter().find_map(|e| e.error.clone()) {
        return text_err(format!("Error: {message}"));
    }
    if dry {
        return Ok(parts.join("\n"));
    }
    write_rest(ctx, renames, &js, tx).await?;
    if !protected.is_empty() {
        let targets: Vec<(AbsPath, String)> = protected.iter().map(|e| (e.abs.clone(), e.shown.clone())).collect();
        tx.quarantine.move_aside(ctx, targets).await?.map_err(|m| Stop::Text(format!("Error: {m}")))?;
        // The deletes are moved aside, so the unit is applied: committing them is cleanup the call's cancel does not stop.
        let leftovers = if tx.owns_commit { tx.quarantine.commit(&detached(ctx)).await? } else { Vec::new() };
        let mut lines = vec![format!("Applied {} (JS)", count_label(protected.len(), "File"))];
        lines.extend(protected.iter().map(|e| format!("  OK Delete {}", normalize_output_path(&e.shown))));
        lines.extend(leftovers);
        parts.push(lines.join("\n"));
    }
    Ok(parts.join("\n"))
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
async fn move_file(ctx: &ToolContext, op: &RenameOp, moved: &mut Vec<MovedFile>) -> R<()> {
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
        Err(e) => {
            let text = fs_message(&e, "rename", op.src.as_path());
            return failed(&match text.strip_suffix('\'') {
                Some(head) => format!("{head}' -> '{}'", op.dest.as_path().display()),
                None => text,
            });
        }
    }
    // Once moved, the step runs to its end: the call's cancel is not raced against it.
    const CHANGED: &str = RENAME_SOURCE_CHANGED;
    let kept = if op.content == op.original {
        match ctx.files.read(ctx.io.interactive, op.dest.clone(), ReadRange::default()).await {
            Ok(read) if read.bytes == op.original => Ok(()),
            Ok(_) => Err(CHANGED.to_owned()),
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
            Err(e) if matches!(e.kind, FsErrorKind::PreconditionFailed { .. }) => Err(CHANGED.to_owned()),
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
async fn missing_folders(ctx: &ToolContext, path: &AbsPath) -> Vec<AbsPath> {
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
async fn remove_folders(ctx: &ToolContext, folders: &[AbsPath]) {
    for dir in folders {
        let _ = ctx.files.remove_empty_dir(ctx.io.durability, dir.clone()).await;
    }
}

/// `edit`'s `op: "delete"` (no `dest`) and `op: "move"` of one file, byte for byte, run as one batch is: validated,
/// snapshotted, rolled back on failure, and recorded for the turn review and the read state. Returns the warning rows the
/// batch adds, each on a line of its own.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn delete_or_move(ctx: &ToolContext, state: Option<Arc<ReadState>>, src: &AbsPath, dest: Option<&AbsPath>) -> Result<String, ToolError> {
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

struct WritePlan {
    writes: Vec<WriteRequest>,
    /// Each with the bytes it was read as, when it was read whole.
    removes: Vec<(AbsPath, Option<Vec<u8>>)>,
    /// A case-only rename names one file twice: it is rewritten where it is, then renamed.
    recased: Vec<(AbsPath, AbsPath)>,
}

fn plan_writes(renames: &[RenameOp], entries: &[&Entry]) -> WritePlan {
    let mut plan = WritePlan { writes: Vec::new(), removes: Vec::new(), recased: Vec::new() };
    for op in renames.iter().filter(|op| !op.moves()) {
        let path = if op.recase { op.src.clone() } else { op.dest.clone() };
        let before = op.dest_before.clone().unwrap_or_default();
        plan.writes.push(WriteRequest { path, content: op.content.clone(), precondition: WritePrecondition::ContentEquals(before) });
        if op.recase {
            plan.recased.push((op.src.clone(), op.dest.clone()));
        }
    }
    for e in entries.iter().filter(|e| e.native.is_none()) {
        match e.kind {
            EKind::Create => plan.writes.push(WriteRequest { path: e.abs.clone(), content: e.content.clone(), precondition: WritePrecondition::Absent }),
            EKind::Modify => plan.writes.push(WriteRequest {
                path: e.abs.clone(),
                content: e.content.clone(),
                precondition: WritePrecondition::ContentEquals(e.before.clone().unwrap_or_default()),
            }),
            EKind::Delete => plan.removes.push((e.abs.clone(), e.before.clone())),
        }
    }
    plan
}

/// Writes the renames and the codec-preserving entries as one unit: the moves first, each recorded in `tx` for the
/// batch's undo, then the rest as one batch; `tx` is told what was written, renamed and removed.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn write_rest(ctx: &ToolContext, renames: &[RenameOp], entries: &[&Entry], tx: &mut Tx) -> R<()> {
    for op in renames.iter().filter(|op| op.moves()) {
        move_file(ctx, op, &mut tx.moved).await?;
    }
    let WritePlan { writes, removes, recased } = plan_writes(renames, entries);
    // Nothing left to publish (the native engine wrote everything): no cancel check can call committed work aborted.
    if writes.is_empty() && removes.is_empty() {
        return Ok(());
    }
    for w in &writes {
        if let Some(parent) = w.path.as_path().parent().and_then(|p| AbsPath::new(p.to_path_buf())) {
            // Noted before they are made: a cancel while they are being made leaves what was made to undo.
            tx.created.extend(missing_folders(ctx, &w.path).await);
            if let Err(e) = guarded(ctx, "apply_patch", ctx.files.create_dir(ctx.io.durability, parent.clone(), true)).await? {
                return text_err(format!("Error: {}", fs_message(&e, "mkdir", parent.as_path())));
            }
        }
    }
    // The batch is awaited to its end, never raced against the cancel: it checks the token before each file and just
    // before each rename itself, so what it answers is what the disk holds. A refused condition or a cancel leaves
    // nothing of it (it puts back what it wrote first); after any other failure what it wrote may be there.
    let published = publish_guarded(ctx, "apply_patch", ctx.files.write_batch_cancellable(ctx.io.durability, writes.clone(), ctx.cancel.clone())).await?;
    if !matches!(&published, Err(e) if matches!(e.kind, FsErrorKind::PreconditionFailed { .. } | FsErrorKind::Cancelled { .. })) {
        tx.wrote.extend(writes.iter().map(|w| (skey(&w.path), w.content.clone())));
    }
    if let Err(e) = published {
        if let FsErrorKind::Cancelled { left } = &e.kind {
            return Err(Stop::Tool(cancelled_write(left)));
        }
        let at = e.path.clone().unwrap_or_else(|| writes[0].path.clone());
        let name = shown(ctx, &at);
        if matches!(e.kind, FsErrorKind::PreconditionFailed { .. }) {
            let absent = writes.iter().find(|w| w.path == at).is_some_and(|w| w.precondition == WritePrecondition::Absent);
            return text_err(if absent {
                format!("Error: apply_patch: Add File target appeared during creation: {name}; read it and use Update File instead")
            } else {
                format!("Error: apply_patch: {name} changed on disk during the patch; re-read it and retry")
            });
        }
        return Err(Stop::Tool(fs_failure(&e, &name)));
    }
    for (from, to) in recased {
        if let Err(e) = publish_guarded(ctx, "apply_patch", ctx.files.rename(ctx.io.durability, from.clone(), to.clone(), true)).await? {
            return Err(Stop::Tool(fs_failure(&e, &shown(ctx, &to))));
        }
        tx.recased.push((from, to));
    }
    for (path, before) in removes {
        // A file saved by another writer since it was read for this delete is not the file the call removes. The
        // comparison and the removal are two steps, as a checked write's last comparison and its rename are: a save
        // that lands between them is removed.
        if let Some(before) = &before
            && read_opt(ctx, &path).await?.as_ref() != Some(before)
        {
            return text_err(format!("Error: apply_patch: {} changed on disk during the patch; re-read it and retry", shown(ctx, &path)));
        }
        if let Err(e) = publish_guarded(ctx, "apply_patch", ctx.files.remove(ctx.io.durability, path.clone(), false)).await? {
            return Err(Stop::Tool(fs_failure(&e, &shown(ctx, &path))));
        }
        tx.removed.insert(skey(&path));
    }
    Ok(())
}

/// Drops the `Applied N File(s) (Native|JS)` heading that sits directly above the per-file rows,
/// then appends the warnings gathered while locating hunks.
fn wrap(text: &str, notices: &mut Notices) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut kept: Vec<&str> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let heading = line.strip_prefix("Applied ").is_some_and(|rest| {
            let digits = rest.chars().take_while(char::is_ascii_digit).count();
            let after = &rest[digits..];
            digits > 0 && (after == " File (Native)" || after == " Files (Native)" || after == " File (JS)" || after == " Files (JS)")
        });
        if heading && lines.get(i + 1).is_some_and(|n| n.starts_with("  OK ")) {
            continue;
        }
        kept.push(line);
    }
    let body = kept.join("\n");
    let rows = notices.take_rows();
    if rows.is_empty() { body } else { format!("{body}\n{}", rows.join("\n")) }
}

fn is_error_text(text: &str) -> bool {
    text.trim_start().to_ascii_lowercase().starts_with("error:")
}

fn prepare_failed(stop: Stop) -> Stop {
    match stop {
        Stop::Text(e) => Stop::Text(format!("Error: apply_patch: V4A parse failed — {e}")),
        other => other,
    }
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn into_text(r: R<String>) -> Result<String, ToolError> {
    match r {
        Ok(t) => Ok(t),
        Err(Stop::Text(t)) => Ok(t),
        Err(Stop::Tool(e)) => Err(e),
    }
}

// ---- routes ----

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn run_batch(
    ctx: &ToolContext,
    base: &AbsPath,
    sections: Vec<Section>,
    opts: &Options,
    coalesce_sections: bool,
    syntax_checks: &mut Vec<SyntaxCheckInput>,
) -> R<String> {
    let (fuzzy, dry) = (opts.fuzzy, opts.dry);
    let mut notices = Notices::default();
    let sections = if coalesce_sections {
        coalesce(ctx, base, sections).await.map_err(prepare_failed)?
    } else {
        // One operation per target: a repeated path in a converted unified patch is refused.
        let mut seen = HashSet::new();
        for s in &sections {
            if !seen.insert(path_key(&resolve_path(base, &s.path)?)) {
                return text_err(format!("Error: apply_patch: multiple operations target {}", s.path.replace('\\', "/")));
            }
        }
        sections
    };
    let (renames, rest): (Vec<&Section>, Vec<&Section>) = sections.iter().partition(|s| s.kind == Kind::Update && s.move_path.is_some());
    if !renames.is_empty() {
        plan_renames(ctx, base, &renames, &rest).await.map_err(prepare_failed)?;
    }
    let mut entries = Vec::new();
    for s in &rest {
        if let Some(e) = convert(ctx, base, s, fuzzy, opts.reject_partial, &mut notices).await.map_err(prepare_failed)? {
            entries.push(e);
        }
    }
    if renames.is_empty() && entries.is_empty() {
        return text_err(NO_HEADER);
    }
    let rename_only = rest.is_empty();
    // Every path the patch touches is snapshotted, so a failure can be undone.
    let mut tx = if dry { Tx::unit() } else { begin_tx(ctx, &entries, &renames, base).await? };
    tx.state = opts.state.clone();
    let mut ops = Vec::new();
    for s in &renames {
        match build_rename(ctx, base, s, fuzzy).await {
            Ok(op) => ops.push(op),
            // A thrown rename failure takes the same path back out as a returned one.
            Err(Stop::Text(e)) => {
                let text = format!("Error: {e}");
                return text_err(if dry { text } else { roll_back(ctx, &mut tx, text).await? });
            }
            Err(other) => return Err(other),
        }
    }
    let rename_lines: Vec<String> = ops.iter().map(|op| rename_line(op, dry)).collect();
    if rename_only {
        let outcome = apply_ops(ctx, base, &ops, &[], opts, &mut tx).await.map(|_| format!("{}\n", rename_lines.join("\n")));
        return finish_batch(ctx, &mut tx, outcome, dry, &mut notices, syntax_checks).await;
    }
    let outcome = apply_ops(ctx, base, &ops, &entries, opts, &mut tx)
        .await
        .map(|text| if rename_lines.is_empty() { text } else { format!("{}\n{text}", rename_lines.join("\n")) });
    finish_batch(ctx, &mut tx, outcome, dry, &mut notices, syntax_checks).await
}
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn run_sequence(
    ctx: &ToolContext,
    base: &AbsPath,
    sections: Vec<Section>,
    opts: &Options,
    mode: Sequence,
    syntax_checks: &mut Vec<SyntaxCheckInput>,
) -> R<(String, Vec<Section>)> {
    let (fuzzy, dry) = (opts.fuzzy, opts.dry);
    let mut notices = Notices::default();
    let units = if mode.coalesce { coalesce(ctx, base, sections).await.map_err(prepare_failed)? } else { sections };
    if units.is_empty() {
        return text_err("Error: patch contained no file sections");
    }
    let mut applied: Vec<String> = Vec::new();
    let mut failures: Vec<(usize, String, String)> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    // The review sees the targets of the sections that committed, against their pre-patch state.
    let mut unit_paths: Vec<AbsPath> = Vec::new();
    for unit in &units {
        unit_paths.push(resolve_path(base, &unit.path)?);
        if let Some(dest) = &unit.move_path {
            unit_paths.push(resolve_path(base, dest)?);
        }
    }
    let mut targets = Vec::new();
    for unit in &units {
        targets.push((resolve_path(base, &unit.path)?, unit.kind == Kind::Delete));
    }
    let before = snapshot_units(ctx, opts, &unit_paths, &targets).await?;
    let mut mutated: Vec<AbsPath> = Vec::new();
    let outcome: R<()> = async {
        for (i, unit) in units.iter().enumerate() {
            let display = unit.path.replace('\\', "/");
            if !mode.continue_after_failure && !failures.is_empty() {
                skipped.push(display);
                continue;
            }
            if ctx.cancel.is_cancelled() {
                failures.push((i, display, "Error: apply_patch aborted".to_owned()));
                continue;
            }
            // A rename runs as its own unit through the atomic rename executor, against the disk the
            // earlier units left behind.
            if unit.kind == Kind::Update && unit.move_path.is_some() {
                match rename_unit(ctx, base, unit, &display, opts).await {
                    Ok(text) => {
                        applied.push(text);
                        let (from, to) = (resolve_path(base, &unit.path)?, resolve_path(base, unit.move_path.as_deref().unwrap_or_default())?);
                        unit_committed(opts.state.as_deref(), &[&from, &to]).await;
                        mutated.push(from);
                        mutated.push(to);
                    }
                    Err(Stop::Text(e)) => failures.push((i, display, format!("Error: {}", e.strip_prefix("Error: ").unwrap_or(&e)))),
                    Err(other) => failures.push((i, display, aborted_unit(other)?)),
                }
                continue;
            }
            let converted = match convert(ctx, base, unit, fuzzy, opts.reject_partial, &mut notices).await {
                Ok(c) => c,
                Err(Stop::Text(e)) => {
                    failures.push((i, display, format!("Error: {e}")));
                    continue;
                }
                Err(other) => {
                    failures.push((i, display, aborted_unit(other)?));
                    continue;
                }
            };
            let Some(entry) = converted else {
                applied.push(format!("(no changes) {display}"));
                continue;
            };
            match apply_ops(ctx, base, &[], std::slice::from_ref(&entry), opts, &mut Tx::unit()).await {
                Ok(text) => {
                    applied.push(text);
                    unit_committed(opts.state.as_deref(), &[&entry.abs]).await;
                    mutated.push(entry.abs.clone());
                }
                Err(Stop::Text(e)) => failures.push((i, display, e)),
                Err(other) => failures.push((i, display, aborted_unit(other)?)),
            }
        }
        Ok(())
    }
    .await;
    // Units that committed are reviewed whichever way the run ends.
    if !mutated.is_empty() {
        let checks = committed_patch(ctx, opts.state.as_deref(), &before, &mutated, &[], false).await;
        if !dry {
            syntax_checks.extend(checks);
        }
    }
    outcome?;
    let report = sequence_report(units.len(), &applied, &failures, &skipped, mode.continue_after_failure, dry);
    let tail = notices.rejected_tail();
    Ok((wrap(&format!("{report}{tail}"), &mut notices), units))
}

/// A rename as its own sequence unit, through the atomic rename executor, against the disk the earlier units left behind.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn rename_unit(ctx: &ToolContext, base: &AbsPath, unit: &Section, display: &str, opts: &Options) -> R<String> {
    validate_rename(ctx, base, unit, &mut HashSet::new()).await?;
    let op = build_rename(ctx, base, unit, opts.fuzzy).await?;
    if !opts.dry {
        apply_rename(ctx, &op).await?;
    }
    Ok(if opts.dry { format!("(dry-run) would rename {display} → {} (~{} lines touched)", op.shown_dest, op.lines_changed) } else { rename_line(&op, false) })
}

/// A sequence unit the call's cancellation stopped: its writes check the token before each rename and published nothing
/// of it, so it is a failed unit of the report (Node's `apply_patch aborted`), and the report still lists the units
/// that were applied. Any other stop ends the run.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn aborted_unit(stop: Stop) -> R<String> {
    match stop {
        Stop::Tool(e) if matches!(e.code, ToolErrorCode::Cancelled) => {
            Ok(if e == cancelled() { "Error: apply_patch aborted".to_owned() } else { e.message_for_model })
        }
        other => Err(other),
    }
}

/// The report of a multi-section run: all applied, stopped at the first failure, or file-level partial.
fn sequence_report(
    count: usize,
    applied: &[String],
    failures: &[(usize, String, String)],
    skipped: &[String],
    continue_after_failure: bool,
    dry: bool,
) -> String {
    let applied_texts = applied.iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join("\n");
    let report = if failures.is_empty() {
        let head = format!("apply_patch: {} {} section(s)", if dry { "validated" } else { "applied" }, count);
        if applied_texts.is_empty() { head } else { format!("{head}\n{applied_texts}") }
    } else if !continue_after_failure {
        stopped_report(count, applied.len(), applied_texts, &failures[0], skipped, dry)
    } else {
        partial_report(count, applied.len(), applied_texts, failures, dry)
    };
    let note = if dry && count > 1 { DRY_SEQUENCE_NOTE } else { "" };
    format!("{report}{note}")
}

fn push_applied(lines: &mut Vec<String>, applied_texts: String, dry: bool) {
    if !applied_texts.is_empty() {
        lines.push(format!("--- {} ---", if dry { "validated" } else { "applied (committed to disk)" }));
        lines.push(applied_texts);
    }
}

fn stopped_report(count: usize, applied: usize, applied_texts: String, failed: &(usize, String, String), skipped: &[String], dry: bool) -> String {
    let (index, failed_display, error) = failed;
    let committed = if dry {
        format!("{applied} earlier section(s) were validated")
    } else {
        format!("{applied} earlier section(s) were applied to disk (committed) and left in place")
    };
    let mut lines = vec![format!(
        "Error: apply_patch sequence stopped at section {}/{} ({failed_display}); {committed}; {} later section(s) were skipped (not attempted).",
        index + 1,
        count,
        skipped.len()
    )];
    if !dry {
        lines.push("Retry only the failed and skipped sections; do not resend committed sections.".to_owned());
    }
    push_applied(&mut lines, applied_texts, dry);
    lines.push(format!("--- failed section: {failed_display} ---"));
    lines.push(strip_error_prefix(error).to_owned());
    if !skipped.is_empty() {
        lines.push(format!("--- skipped (not attempted): {} ---", skipped.join(", ")));
    }
    lines.join("\n")
}

fn partial_report(count: usize, applied: usize, applied_texts: String, failures: &[(usize, String, String)], dry: bool) -> String {
    let phrase = if dry { format!("{applied}/{count} file section(s) validated") } else { format!("{applied}/{count} file(s) applied to disk (committed)") };
    let mut lines = vec![
        format!("Error: apply_patch file-level partial: {phrase}; {} file(s) rejected and left unchanged.", failures.len()),
        "Retry only the rejected files; do not resend committed files.".to_owned(),
    ];
    push_applied(&mut lines, applied_texts, dry);
    for (i, display, error) in failures {
        lines.push(format!("--- rejected file {}/{}: {display} ---", i + 1, count));
        lines.push(strip_error_prefix(error).to_owned());
    }
    lines.join("\n")
}

fn strip_error_prefix(error: &str) -> &str {
    match error.strip_prefix("Error:") {
        Some(rest) => mixdog_js::js_trim_start(rest),
        None => error,
    }
}

// ---- post-patch excerpt ----

impl ApplyPatchTool {
    /// The changed span of a file this thread patched before, as it is on disk now. The first patch
    /// of a file adds nothing; only a repeat pays for the excerpt.
    async fn append_excerpts(&self, ctx: &ToolContext, base: &AbsPath, sections: &[Section], output: String) -> String {
        if is_error_text(&output) {
            return output;
        }
        let repeats = self.repeat_sections(ctx, base, sections);
        let mut chunks: Vec<String> = Vec::new();
        let mut chars = 0usize;
        for section in repeats.into_iter().take(EXCERPT_MAX_FILES) {
            let Some(block) = excerpt_block(ctx, base, section).await else { continue };
            chars += mixdog_js::utf16_len(&block);
            if chars > EXCERPT_MAX_CHARS {
                break;
            }
            chunks.push(block);
        }
        if chunks.is_empty() {
            return output;
        }
        format!("{output}\npost-patch state (verbatim — use for follow-up patches):\n{}", chunks.join("\n"))
    }

    /// The sections whose file this thread already patched; the others are remembered as patched.
    fn repeat_sections<'a>(&self, ctx: &ToolContext, base: &AbsPath, sections: &'a [Section]) -> Vec<&'a Section> {
        let mut repeats: Vec<&Section> = Vec::new();
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let scope = ctx.thread_id.as_str().to_owned();
        let at = match seen.iter().position(|(s, _)| *s == scope) {
            Some(at) => at,
            None => {
                seen.push((scope, Vec::new()));
                while seen.len() > SEEN_SCOPES_CAP {
                    seen.remove(0);
                }
                seen.len() - 1
            }
        };
        for section in sections.iter().filter(|s| s.kind == Kind::Update && !s.hunks.is_empty()) {
            let target = section.move_path.as_deref().unwrap_or(&section.path);
            let Ok(abs) = resolve_path(base, target) else { continue };
            let key = path_key(&abs);
            if seen[at].1.contains(&key) {
                repeats.push(section);
            } else {
                seen[at].1.push(key);
                while seen[at].1.len() > SEEN_FILES_CAP {
                    seen[at].1.remove(0);
                }
            }
        }
        repeats
    }
}

/// The span the section's first hunk wrote, as it is on disk now, under its `path lines a-b` heading.
async fn excerpt_block(ctx: &ToolContext, base: &AbsPath, section: &Section) -> Option<String> {
    let target = section.move_path.as_deref().unwrap_or(&section.path);
    let abs = resolve_path(base, target).ok()?;
    let Ok(Some(bytes)) = read_opt(ctx, &abs).await else { return None };
    let file_lines: Vec<String> = String::from_utf8_lossy(&bytes).replace("\r\n", "\n").split('\n').map(str::to_owned).collect();
    let new_side: Vec<String> =
        section.hunks[0].lines.iter().filter(|l| matches!(l.as_bytes().first(), Some(b' ' | b'+'))).map(|l| l[1..].to_owned()).collect();
    if new_side.is_empty() {
        return None;
    }
    let at = (0..file_lines.len().saturating_sub(new_side.len() - 1)).find(|i| file_lines[*i..*i + new_side.len()] == new_side[..])?;
    let shown_n = new_side.len().min(EXCERPT_MAX_LINES);
    let mut rows: Vec<String> = (0..shown_n).map(|i| format!("{:>5}| {}", at + i + 1, file_lines[at + i])).collect();
    if new_side.len() > shown_n {
        rows.push("     | …".to_owned());
    }
    let extra = section.hunks.len() - 1;
    let more = if extra > 0 { format!(" (+{extra} more {})", if extra == 1 { "hunk" } else { "hunks" }) } else { String::new() };
    Some(format!("{} lines {}-{}{more}:\n{}", target.replace('\\', "/"), at + 1, at + shown_n, rows.join("\n")))
}

fn error_code(text: &str) -> ToolErrorCode {
    if text.contains("V4A parse failed") {
        ToolErrorCode::InvalidArgs { field: "patch".to_owned(), reason: "parse".to_owned() }
    } else if text.contains("changed on disk") || text.contains("appeared during") {
        ToolErrorCode::Stale { expected: "unchanged".to_owned(), actual: "changed".to_owned() }
    } else {
        ToolErrorCode::Conflict { matches: 0 }
    }
}

const SCHEMA_KEYS: [&str; 8] = ["patch", "format", "base_path", "dry_run", "reject_partial", "fuzzy", "sequence", "mode"];
/// Patch bodies past this are a runaway blob, not an edit (`APPLY_PATCH_MAX_BYTES`).
const PATCH_MAX_BYTES: usize = 8 * 1024 * 1024;

/// The request flags every route shares.
struct Options {
    fuzzy: bool,
    reject_partial: bool,
    dry: bool,
    state: Option<Arc<ReadState>>,
}

/// How a multi-section patch runs: stop at the first failed section, or keep going past it.
struct Sequence {
    continue_after_failure: bool,
    coalesce: bool,
}

/// A V4A body whose newlines were shattered into stray top-level keys is re-joined in key order;
/// every schema key is kept as it is.
fn salvage_shattered(args: &JsonValue) -> JsonValue {
    let Some(map) = args.as_object() else { return args.clone() };
    let raw = map.get("patch").and_then(JsonValue::as_str).unwrap_or("");
    if !raw.starts_with("*** Begin Patch") || raw.contains('\n') || raw.contains("*** End Patch") {
        return args.clone();
    }
    if map.keys().all(|k| SCHEMA_KEYS.contains(&k.as_str())) {
        return args.clone();
    }
    let mut lines = vec![raw.to_owned()];
    for (key, value) in map.iter().filter(|(k, _)| !SCHEMA_KEYS.contains(&k.as_str())) {
        lines.push(key.clone());
        lines.push(match value {
            JsonValue::Null => String::new(),
            other => mixdog_js::value_to_string(other),
        });
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let mut cleaned: serde_json::Map<String, JsonValue> =
        map.iter().filter(|(k, _)| SCHEMA_KEYS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    cleaned.insert("patch".to_owned(), JsonValue::String(lines.join("\n")));
    JsonValue::Object(cleaned)
}

/// `^\s*\[mixdog compacted\b[^\]\n]*\]`: the compacted-history marker a model pasted back as input.
fn starts_with_placeholder(text: &str) -> bool {
    let Some(rest) = mixdog_js::js_trim_start(text).strip_prefix("[mixdog compacted") else { return false };
    if rest.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    rest.find([']', '\n']).is_some_and(|at| rest.as_bytes()[at] == b']')
}

fn is_compacted_placeholder(patch: &str) -> bool {
    starts_with_placeholder(patch)
        || patch.split('\n').any(|line| !(line.starts_with('+') || line.starts_with('-') || line.starts_with(' ')) && starts_with_placeholder(line))
}

fn thrown(code: ToolErrorCode, message: &str) -> ToolError {
    fail(code, format!("Error: {message}"))
}

enum Parsed {
    /// V4A sections, and whether repeated sections of one file merge (only a genuine V4A body does).
    Sections(Vec<Section>, bool),
    Unified(Vec<UFile>),
}

fn parse_failed(text: String) -> ToolError {
    fail(error_code(&text), text)
}

/// Reads the patch as the format asked for, else as the one it looks like; a counted unified diff whose counts are wrong
/// falls back to a V4A reading.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn parse_request(patch: &str, requested: &str) -> Result<Parsed, ToolError> {
    if requested == "v4a" || is_v4a(patch) {
        return parse_v4a(patch).map(|s| Parsed::Sections(s, true)).map_err(|e| parse_failed(format!("Error: apply_patch: V4A parse failed — {e}")));
    }
    if requested != "unified" && has_bare_hunk(patch) {
        return parse_unified_as_v4a(patch, UnifiedAnchors::Bare)
            .map(|s| Parsed::Sections(s, false))
            .map_err(|e| parse_failed(format!("Error: apply_patch: bare @@ parse failed — {e}")));
    }
    let prepared = patch.strip_prefix('\u{FEFF}').unwrap_or(patch).replace("\r\n", "\n");
    let message = match parse_patch(&prepared) {
        Ok(files) => return Ok(Parsed::Unified(files)),
        Err(message) => message,
    };
    if !can_fall_back_counted(patch, requested, &message) {
        return Err(parse_failed(format!("Error: apply_patch: parse failed — {message}; prefer V4A envelope for multi-hunk edits (no @@ line counts)")));
    }
    parse_unified_as_v4a(patch, UnifiedAnchors::Counted)
        .map(|s| Parsed::Sections(s, false))
        .map_err(|fallback| parse_failed(format!("Error: apply_patch: parse failed — {message}; V4A fallback failed — {fallback}")))
}

#[async_trait]
impl Tool for ApplyPatchTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn freeform(&self) -> Option<&Freeform> {
        Some(&self.freeform)
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        // Node `resolveApplyPatchRequest`: salvage, validate, then read the option flags.
        let args = salvage_shattered(&args);
        let patch = salvage_opening(arg_str(&args, "patch").unwrap_or(""));
        let patch = patch.as_str();
        if js_trim(patch).is_empty() {
            return Err(invalid("patch", "required", "Error: apply_patch: \"patch\" is required (unified diff or V4A patch string)"));
        }
        if is_compacted_placeholder(patch) {
            return Err(thrown(
                ToolErrorCode::InvalidArgs { field: "patch".to_owned(), reason: "placeholder".to_owned() },
                "patch body is a compacted-history placeholder ([mixdog compacted …]), not patch content. Submit real patch text; do not reuse or reconstruct the marker.",
            ));
        }
        if patch.len() > PATCH_MAX_BYTES {
            return Err(invalid(
                "patch",
                "too_large",
                format!("Error: apply_patch: patch too large ({} bytes > {PATCH_MAX_BYTES} byte cap); split into smaller patches", patch.len()),
            ));
        }
        let requested = args.get("format").and_then(JsonValue::as_str).map(str::to_lowercase).unwrap_or_default();
        if !requested.is_empty() && requested != "unified" && requested != "v4a" {
            return Err(invalid("format", "enum", "Error: apply_patch: \"format\" must be \"unified\" or \"v4a\""));
        }
        let dry_run = arg_bool(&args, "dry_run");
        let fuzzy = args.get("fuzzy").and_then(JsonValue::as_bool) != Some(false);
        let reject_partial = args.get("reject_partial").and_then(JsonValue::as_bool) != Some(false);
        let ordered = arg_bool(&args, "sequence") || matches!(arg_str(&args, "mode").map(str::to_lowercase).as_deref(), Some("ordered" | "sequence"));
        let base = match arg_str(&args, "base_path").filter(|b| !js_trim(b).is_empty()) {
            Some(b) => admit_write(ctx, &ctx.cwd, b).await?,
            None => ctx.cwd.clone(),
        };
        let opts = Options { fuzzy, reject_partial, dry: dry_run, state: self.state.clone() };
        let (sections, coalesce_sections) = match parse_request(patch, &requested)? {
            Parsed::Unified(files) => {
                let names: Vec<&str> = files
                    .iter()
                    .flat_map(|f| [f.old_name.as_deref(), f.new_name.as_deref()])
                    .flatten()
                    .filter(|n| *n != "/dev/null" && !n.is_empty())
                    .map(strip_diff_prefix)
                    .collect();
                for name in names {
                    admit_write(ctx, &base, name).await?;
                }
                return self.call_unified(ctx, &base, files, &opts, ordered).await;
            }
            Parsed::Sections(sections, coalesce) => {
                let names: Vec<&str> =
                    sections.iter().flat_map(|s| [Some(s.path.as_str()), s.move_path.as_deref()]).flatten().filter(|n| !n.is_empty()).collect();
                for name in names {
                    admit_write(ctx, &base, name).await?;
                }
                (sections, coalesce)
            }
        };
        let sections = redirect_sections(ctx, &base, sections).await?;
        let mut touched: Vec<AbsPath> = Vec::new();
        for s in &sections {
            touched.push(admit_write(ctx, &base, &s.path).await?);
            if let Some(dest) = &s.move_path {
                touched.push(admit_write(ctx, &base, dest).await?);
            }
        }
        let mut syntax_checks = Vec::new();
        let locked = lock_patch_targets(ctx, &touched).await?;
        let rename_only = sections.len() == 1 && sections[0].kind == Kind::Update && sections[0].move_path.is_some();
        let any_rename = sections.iter().any(|s| s.kind == Kind::Update && s.move_path.is_some());
        let mut keys = HashSet::new();
        for s in &sections {
            keys.insert(path_key(&resolve_path(&base, &s.path)?));
        }
        // A multi-file model-surface patch keeps going past a rejected file and merges repeated
        // sections per file; the explicit ordered mode does neither.
        let file_partial = coalesce_sections && !any_rename && keys.len() > 1;
        let sequence = (ordered || file_partial) && !rename_only;
        let mut text = if sequence {
            let mode = Sequence { continue_after_failure: file_partial && !ordered, coalesce: file_partial && !ordered };
            match run_sequence(ctx, &base, sections, &opts, mode, &mut syntax_checks).await {
                Ok((text, units)) if !dry_run && coalesce_sections => self.append_excerpts(ctx, &base, &units, text).await,
                result => into_text(result.map(|(text, _)| text))?,
            }
        } else {
            into_text(run_batch(ctx, &base, sections, &opts, coalesce_sections, &mut syntax_checks).await)?
        };
        drop(locked);
        if is_error_text(&text) {
            return Err(fail(error_code(&text), text));
        }
        if !dry_run && let Some(warning) = check_patch_syntax(ctx, syntax_checks).await {
            text.push('\n');
            text.push_str(&warning);
        }
        Ok(with_card_diff(ctx, text_output(text)))
    }
}

// ---- unified patches (Node `codex-batch` over jsdiff's parsed entries) ----

fn is_null(name: &Option<String>) -> bool {
    name.as_deref() == Some("/dev/null")
}

/// How a parsed entry classifies: `/dev/null` old side is a create, new side a delete.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UKind {
    Create,
    Delete,
    Modify,
}

fn classify(file: &UFile) -> UKind {
    match (is_null(&file.old_name), is_null(&file.new_name)) {
        (true, false) => UKind::Create,
        (false, true) => UKind::Delete,
        _ => UKind::Modify,
    }
}

/// The header that names an entry's target: the new side of a create, the old side otherwise.
fn target_name(file: &UFile) -> Option<&str> {
    let name = if classify(file) == UKind::Create { file.new_name.as_deref() } else { file.old_name.as_deref() };
    name.filter(|n| !n.is_empty() && *n != "/dev/null")
}

fn range_text(start: usize, lines: usize) -> String {
    format!("{},{lines}", if lines == 0 { start.saturating_sub(1) } else { start })
}

/// The entry's hunks re-rendered as the engine reads them (a zero-length range un-bumped).
fn to_uhunks(file: &UFile) -> Vec<UHunk> {
    file.hunks
        .iter()
        .map(|h| UHunk {
            header: format!("@@ -{} +{} @@", range_text(h.old_start, h.old_lines), range_text(h.new_start, h.new_lines)),
            old_start: h.old_start,
            lines: h.lines.clone(),
        })
        .collect()
}

/// The header the engine is given: an absolute name inside the base is made relative to it.
fn engine_name(base: &AbsPath, raw: &str) -> String {
    let stripped = strip_diff_prefix(raw);
    if std::path::Path::new(stripped).is_absolute()
        && let Some(rel) = relative_inside(base.as_path(), &PathBuf::from(stripped)).filter(|r| !r.as_os_str().is_empty())
    {
        return fwd(&rel);
    }
    raw.to_owned()
}

/// Node `rewriteParsedReadRedirects`: a missing target with one relocated twin is re-pointed at it.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn redirect_files(ctx: &ToolContext, base: &AbsPath, mut files: Vec<UFile>) -> Result<Vec<UFile>, ToolError> {
    for file in &mut files {
        let kind = classify(file);
        let Some(old) = file.old_name.clone().filter(|o| !o.is_empty()) else { continue };
        if kind == UKind::Create {
            continue;
        }
        let requested = resolve_path(base, strip_diff_prefix(&old))?;
        if let Some(header) = relocated_header(ctx, base, &requested).await? {
            if kind == UKind::Modify
                && let Some(new) = file.new_name.clone().filter(|n| !n.is_empty())
                && path_key(&resolve_path(base, strip_diff_prefix(&new))?) == path_key(&requested)
            {
                file.new_name = Some(header.clone());
            }
            file.old_name = Some(header);
        }
    }
    Ok(files)
}

/// The one-operation-per-target rule and Node's pre-validation, then one `Entry` per file. Errors
/// are complete model-facing texts.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn unified_entries(ctx: &ToolContext, base: &AbsPath, files: Vec<UFile>, fuzzy: bool) -> R<Vec<Entry>> {
    if files.is_empty() {
        return text_err("Error: patch contained no file sections");
    }
    let mut seen: HashSet<String> = HashSet::new();
    for file in &files {
        let Some(name) = target_name(file) else { continue };
        if !seen.insert(path_key(&resolve_path(base, strip_diff_prefix(name))?)) {
            return text_err(format!("Error: apply_patch: multiple operations target {}", strip_diff_prefix(name).replace('\\', "/")));
        }
    }
    let mut entries = Vec::new();
    for file in &files {
        let kind = classify(file);
        let Some(name) = target_name(file) else { return text_err(NO_HEADER) };
        let display = strip_diff_prefix(name).replace('\\', "/");
        if kind != UKind::Delete && file.hunks.is_empty() {
            return text_err(format!("Error: apply_patch: entry {display} has no hunks — patch header malformed (use `@@ -A,B +C,D @@` per hunk)."));
        }
        let abs = resolve_path(base, strip_diff_prefix(name))?;
        let lines = || file.hunks.iter().flat_map(|h| &h.lines);
        let added = lines().filter(|l| l.starts_with('+')).count();
        let removed = lines().filter(|l| l.starts_with('-')).count();
        let shown_path = normalize_output_path(&display);
        let native_entry = |delete: bool, hunks: Vec<UHunk>| NativeEntry {
            delete,
            header: display.clone(),
            old_name: engine_name(base, file.old_name.as_deref().unwrap_or("/dev/null")),
            new_name: engine_name(base, file.new_name.as_deref().unwrap_or("/dev/null")),
            abs: abs.clone(),
            hunks,
            deleted_lines: Vec::new(),
        };
        match kind {
            UKind::Create => {
                let mut content = lines().filter_map(|l| l.strip_prefix('+')).collect::<Vec<_>>().join("\n");
                content.push('\n');
                entries.push(Entry::created(abs, shown_path, added, content.into_bytes()));
            }
            UKind::Delete => {
                let before = read_present(ctx, &abs, SNAPSHOT_MAX_BYTES, true).await?;
                let js = uses_js_writer(ctx, base, &abs, true).await?;
                let native = (!js).then(|| native_entry(true, to_uhunks(file)));
                entries.push(Entry::deleted(abs, shown_path, removed, before, js, native));
            }
            UKind::Modify => {
                // Bytes the codec check can read; a file past the edit limit or absent is left to
                // the snapshot (batch) or the content guard (dry run) and to the engine.
                let bytes = read_present(ctx, &abs, EDIT_MAX_BYTES, false).await?;
                let decoded = bytes.as_deref().map(decode_patch_target);
                let utf16 = matches!(&decoded, Some(Ok((_, codec))) if codec.encoding != Encoding::Utf8);
                let js = utf16 || uses_js_writer(ctx, base, &abs, false).await?;
                let decode_failure = |decoded: &Option<Result<(String, Codec), String>>| match decoded {
                    Some(Err(reason)) => Some(decode_message(reason, &normalize_output_path(&display))),
                    _ => None,
                };
                let fuzz = if fuzzy { 2 } else { 0 };
                // A refused reading fails this file like any other that cannot be applied; the rest of the patch goes on.
                let mut refused = None;
                let hunks = match &decoded {
                    Some(Ok((text, _))) => unnumbered_uhunks(&Lines::split(text), to_uhunks(file)).unwrap_or_else(|reason| {
                        refused = Some(format!("{}: {reason}", normalize_output_path(&display)));
                        to_uhunks(file)
                    }),
                    _ => to_uhunks(file),
                };
                if !js {
                    let gate = refused.or_else(|| decode_failure(&decoded));
                    let native = native_entry(false, hunks);
                    entries.push(Entry::modified_native(abs, shown_path, (added, removed), bytes, native, gate));
                    continue;
                }
                let (content, error) = match decoded {
                    Some(Ok(_)) if refused.is_some() => (Vec::new(), refused),
                    Some(Ok((text, codec))) => match apply_unified_hunks(&Lines::split(&text), &hunks, fuzz, &normalize_output_path(&display)) {
                        Ok(applied) => (encode_text(&applied.join(), codec), None),
                        Err(message) => (Vec::new(), Some(message)),
                    },
                    other => {
                        let message =
                            decode_failure(&other).unwrap_or_else(|| format!("ENOENT: no such file or directory, lstat '{}'", abs.as_path().display()));
                        (Vec::new(), Some(message))
                    }
                };
                entries.push(Entry::modified_js(abs, shown_path, (added, removed), bytes, content, error));
            }
        }
    }
    Ok(entries)
}

/// A unified patch as one batch: validated in full, written as one unit.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn run_unified(ctx: &ToolContext, base: &AbsPath, files: Vec<UFile>, opts: &Options, syntax_checks: &mut Vec<SyntaxCheckInput>) -> R<String> {
    let mut notices = Notices::default();
    let entries = unified_entries(ctx, base, files, opts.fuzzy).await?;
    let mut tx = if opts.dry { Tx::unit() } else { begin_tx(ctx, &entries, &[], base).await? };
    tx.state = opts.state.clone();
    let outcome = apply_ops(ctx, base, &[], &entries, opts, &mut tx).await;
    finish_batch(ctx, &mut tx, outcome, opts.dry, &mut notices, syntax_checks).await
}
/// `canFallbackCountedUnified`'s error test: jsdiff refused the counts, not the shape.
fn is_count_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    let hunk_at = lower.find("hunk at line ").is_some_and(|at| {
        let rest = &lower[at..];
        rest.contains("more lines than expected") || rest.contains("less lines than expected")
    });
    let expected_old = lower.match_indices("expected ").any(|(at, _)| {
        let rest = &lower[at + 9..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        digits > 0 && rest[digits..].starts_with(" old lines")
    });
    hunk_at || expected_old || lower.contains("line count did not match")
}

/// Whether the text could be a counted unified diff whose counts are merely wrong.
fn can_fall_back_counted(patch: &str, requested: &str, message: &str) -> bool {
    if requested == "unified" {
        return false;
    }
    let text = patch.strip_prefix('\u{FEFF}').unwrap_or(patch).replace("\r\n", "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    lines.iter().any(|l| l.starts_with("--- "))
        && lines.iter().any(|l| l.starts_with("+++ "))
        && is_counted_header(lines.iter().find(|l| l.starts_with("@@")).copied().unwrap_or(""))
        && is_count_error(message)
}
const HEADERLESS: &str = "Error: apply_patch: a file section header could not be parsed (no target path) — the patch body is not a valid diff. Each section must start with `*** Update File: <path>` / `*** Add File: <path>` / `*** Delete File: <path>` (V4A, wrapped in `*** Begin Patch` / `*** End Patch`), or a `--- a/<path>` + `+++ b/<path>` pair (unified).";

/// A unified patch in the explicit ordered mode: one unit per file, in listed order.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn run_unified_sequence(ctx: &ToolContext, base: &AbsPath, files: Vec<UFile>, opts: &Options, syntax_checks: &mut Vec<SyntaxCheckInput>) -> R<String> {
    let mut notices = Notices::default();
    let count = files.len();
    let mut applied: Vec<String> = Vec::new();
    let mut failures: Vec<(usize, String, String)> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut unit_paths: Vec<AbsPath> = Vec::new();
    for file in &files {
        if let Some(name) = target_name(file) {
            unit_paths.push(resolve_path(base, strip_diff_prefix(name))?);
        }
    }
    let mut targets = Vec::new();
    for file in &files {
        if let Some(name) = target_name(file) {
            targets.push((resolve_path(base, strip_diff_prefix(name))?, classify(file) == UKind::Delete));
        }
    }
    let before = snapshot_units(ctx, opts, &unit_paths, &targets).await?;
    let mut mutated: Vec<AbsPath> = Vec::new();
    let outcome: R<()> = async {
        for (i, file) in files.into_iter().enumerate() {
            let Some(name) = target_name(&file) else { return text_err(HEADERLESS) };
            let display = strip_diff_prefix(name).replace('\\', "/");
            if !failures.is_empty() {
                skipped.push(display);
                continue;
            }
            if ctx.cancel.is_cancelled() {
                failures.push((i, display, "Error: apply_patch aborted".to_owned()));
                continue;
            }
            let result = match unified_entries(ctx, base, vec![file], opts.fuzzy).await {
                Ok(entries) => {
                    apply_ops(ctx, base, &[], &entries, opts, &mut Tx::unit()).await.map(|text| (text, entries.into_iter().map(|e| e.abs).collect::<Vec<_>>()))
                }
                Err(stop) => Err(stop),
            };
            match result {
                Ok((text, touched)) => {
                    applied.push(text);
                    unit_committed(opts.state.as_deref(), &touched.iter().collect::<Vec<_>>()).await;
                    mutated.extend(touched);
                }
                Err(Stop::Text(e)) => failures.push((i, display, e)),
                Err(other) => failures.push((i, display, aborted_unit(other)?)),
            }
        }
        Ok(())
    }
    .await;
    if !mutated.is_empty() {
        let checks = committed_patch(ctx, opts.state.as_deref(), &before, &mutated, &[], false).await;
        if !opts.dry {
            syntax_checks.extend(checks);
        }
    }
    outcome?;
    let report = sequence_report(count, &applied, &failures, &skipped, false, opts.dry);
    Ok(wrap(&report, &mut notices))
}

impl ApplyPatchTool {
    /// A genuine unified diff: one batch, or the ordered sequence when asked for.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn call_unified(&self, ctx: &ToolContext, base: &AbsPath, files: Vec<UFile>, opts: &Options, ordered: bool) -> ToolOutcome {
        let files = redirect_files(ctx, base, files).await?;
        let mut touched: Vec<AbsPath> = Vec::new();
        for file in &files {
            for name in [file.old_name.as_deref(), file.new_name.as_deref()].into_iter().flatten().filter(|n| *n != "/dev/null" && !n.is_empty()) {
                admit_write(ctx, base, strip_diff_prefix(name)).await?;
            }
            if let Some(name) = target_name(file) {
                touched.push(resolve_path(base, strip_diff_prefix(name))?);
            }
        }
        let mut syntax_checks = Vec::new();
        let locked = lock_patch_targets(ctx, &touched).await?;
        let outcome = if ordered {
            run_unified_sequence(ctx, base, files, opts, &mut syntax_checks).await
        } else {
            run_unified(ctx, base, files, opts, &mut syntax_checks).await
        };
        drop(locked);
        let mut text = into_text(outcome)?;
        if is_error_text(&text) {
            return Err(fail(error_code(&text), text));
        }
        if !opts.dry
            && let Some(warning) = check_patch_syntax(ctx, syntax_checks).await
        {
            text.push('\n');
            text.push_str(&warning);
        }
        Ok(with_card_diff(ctx, text_output(text)))
    }
}

/// What a write tool answers when its call is cancelled around a publish, against what the disk then holds.
#[cfg(test)]
mod cancel_tests {
    use std::future::Future;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::common::EventSource;
    use mixdog_core_api::domain::fs::DirEntry;
    use mixdog_core_api::domain::fs::FileBytes;
    use mixdog_core_api::domain::fs::FileService;
    use mixdog_core_api::domain::fs::FileStat;
    use mixdog_core_api::domain::fs::FsError;
    use mixdog_core_api::domain::fs::ReadRange;
    use mixdog_core_api::domain::fs::SearchMatch;
    use mixdog_core_api::domain::fs::SearchRequest;
    use mixdog_core_api::domain::fs::WalkRequest;
    use mixdog_core_api::domain::fs::WriteRequest;
    use mixdog_core_api::domain::tool::Tool;
    use mixdog_core_api::domain::tool::ToolErrorCode;
    use mixdog_core_api::domain::tool::ToolOutcome;
    use mixdog_core_api::domain::tool::ToolPart;
    use mixdog_protocol::JsonValue;
    use mixdog_rt::DurabilityIo;
    use mixdog_rt::InteractiveIo;
    use mixdog_rt::MaintenanceIo;
    use tokio_util::sync::CancellationToken;

    use super::ApplyPatchTool;
    use crate::fs::edit::EditTool;
    use crate::fs::edit::WriteTool;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum When {
        /// After the tool's own cancel check, before the write job reaches its rename.
        AsItStarts,
        /// After the write job published, before the tool sees its answer.
        AfterPublish,
    }

    /// The real disk, with the call's token cancelled at the `nth` (1-based) cancellable write.
    struct CancelOnWrite {
        inner: Arc<dyn FileService>,
        cancel: CancellationToken,
        nth: usize,
        when: When,
        seen: AtomicUsize,
    }

    impl CancelOnWrite {
        async fn around<T>(&self, write: impl Future<Output = T>) -> T {
            let hit = self.seen.fetch_add(1, Ordering::SeqCst) + 1 == self.nth;
            if hit && self.when == When::AsItStarts {
                self.cancel.cancel();
            }
            let out = write.await;
            if hit && self.when == When::AfterPublish {
                self.cancel.cancel();
            }
            out
        }
    }

    #[async_trait::async_trait]
    impl FileService for CancelOnWrite {
        async fn stat(&self, lane: InteractiveIo, path: AbsPath) -> Result<FileStat, FsError> {
            self.inner.stat(lane, path).await
        }
        async fn read(&self, lane: InteractiveIo, path: AbsPath, range: ReadRange) -> Result<FileBytes, FsError> {
            self.inner.read(lane, path, range).await
        }
        async fn list_dir(&self, lane: InteractiveIo, path: AbsPath) -> Result<Vec<DirEntry>, FsError> {
            self.inner.list_dir(lane, path).await
        }
        async fn write(&self, lane: DurabilityIo, request: WriteRequest) -> Result<FileStat, FsError> {
            self.inner.write(lane, request).await
        }
        async fn write_cancellable(&self, lane: DurabilityIo, request: WriteRequest, cancel: CancellationToken) -> Result<FileStat, FsError> {
            self.around(self.inner.write_cancellable(lane, request, cancel)).await
        }
        async fn write_batch(&self, lane: DurabilityIo, requests: Vec<WriteRequest>) -> Result<Vec<FileStat>, FsError> {
            self.inner.write_batch(lane, requests).await
        }
        async fn write_batch_cancellable(&self, lane: DurabilityIo, requests: Vec<WriteRequest>, cancel: CancellationToken) -> Result<Vec<FileStat>, FsError> {
            self.around(self.inner.write_batch_cancellable(lane, requests, cancel)).await
        }
        async fn create_dir(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.create_dir(lane, path, recursive).await
        }
        async fn rename(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.rename(lane, from, to, overwrite).await
        }
        async fn copy(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.copy(lane, from, to, overwrite).await
        }
        async fn remove(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.remove(lane, path, recursive).await
        }
        fn walk(&self, lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>> {
            self.inner.walk(lane, request)
        }
        fn search_text(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
            self.inner.search_text(lane, request)
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        root: std::path::PathBuf,
        ctx: mixdog_core_api::domain::tool::ToolContext,
    }

    impl Fixture {
        async fn new(files: &[(&str, &str)], nth: usize, when: When) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("work");
            std::fs::create_dir(&root).unwrap();
            for (name, content) in files {
                std::fs::write(root.join(name), content).unwrap();
            }
            let cancel = CancellationToken::new();
            let service = CancelOnWrite {
                inner: Arc::new(mixdog_workspace::localfs::LocalFileService::new()),
                cancel: cancel.clone(),
                nth,
                when,
                seen: AtomicUsize::new(0),
            };
            let mut ctx = crate::fs::tests::context_seeded(&AbsPath::new(&root).unwrap(), Arc::new(service), Vec::new()).await;
            ctx.cancel = cancel;
            Self { _dir: dir, root, ctx }
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        }

        fn read(&self, name: &str) -> Option<String> {
            std::fs::read_to_string(self.root.join(name)).ok()
        }
    }

    fn text(outcome: &ToolOutcome) -> String {
        match outcome {
            Ok(output) => output.parts.iter().filter_map(|p| if let ToolPart::Text(t) = p { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n"),
            Err(e) => e.message_for_model.clone(),
        }
    }

    fn is_cancelled(outcome: &ToolOutcome) -> bool {
        matches!(outcome, Err(e) if matches!(e.code, ToolErrorCode::Cancelled))
    }

    fn args(value: JsonValue) -> JsonValue {
        value
    }

    #[tokio::test]
    async fn a_write_cancelled_before_its_rename_answers_cancelled_and_leaves_the_file() {
        let f = Fixture::new(&[("f.txt", "old")], 1, When::AsItStarts).await;
        let outcome = WriteTool::new().call(&f.ctx, args(serde_json::json!({ "path": "f.txt", "content": "new" }))).await;
        assert!(is_cancelled(&outcome), "{}", text(&outcome));
        assert_eq!(f.read("f.txt").as_deref(), Some("old"));
        assert_eq!(f.names(), ["f.txt"]);
    }

    #[tokio::test]
    async fn a_write_cancelled_after_its_rename_answers_done() {
        let f = Fixture::new(&[("f.txt", "old")], 1, When::AfterPublish).await;
        let outcome = WriteTool::new().call(&f.ctx, args(serde_json::json!({ "path": "f.txt", "content": "new" }))).await;
        assert!(outcome.is_ok(), "{}", text(&outcome));
        assert!(f.ctx.cancel.is_cancelled());
        assert_eq!(f.read("f.txt").as_deref(), Some("new"));
        assert_eq!(f.names(), ["f.txt"]);
    }

    #[tokio::test]
    async fn an_edit_cancelled_before_its_rename_answers_cancelled_and_leaves_the_file() {
        let f = Fixture::new(&[("f.txt", "old line\n")], 1, When::AsItStarts).await;
        let outcome = EditTool::new().call(&f.ctx, args(serde_json::json!({ "file_path": "f.txt", "old_string": "old", "new_string": "new" }))).await;
        assert!(is_cancelled(&outcome), "{}", text(&outcome));
        assert_eq!(f.read("f.txt").as_deref(), Some("old line\n"));
        assert_eq!(f.names(), ["f.txt"]);
    }

    const TWO_ADDS: &str = "*** Begin Patch\n*** Add File: a.txt\n+alpha\n*** Add File: b.txt\n+beta\n*** End Patch\n";

    /// Two creates as a unified diff: one atomic batch (a multi-file V4A patch runs file by file instead).
    const TWO_ADDS_UNIFIED: &str = "--- /dev/null\n+++ b/a.txt\n@@ -0,0 +1 @@\n+alpha\n--- /dev/null\n+++ b/b.txt\n@@ -0,0 +1 @@\n+beta\n";

    thread_local! {
        /// The token [`native_committed`] cancels: set by a test on its own (current-thread) runtime.
        static AFTER_NATIVE: std::cell::RefCell<Option<CancellationToken>> = const { std::cell::RefCell::new(None) };
    }

    /// Reached once the native engine has written its files, before the next patch phase.
    pub(super) fn native_committed() {
        if let Some(cancel) = AFTER_NATIVE.with(|slot| slot.borrow_mut().take()) {
            cancel.cancel();
        }
    }

    /// A native edit of `f.txt`, then a create of `b.txt` (written by the JS writer): two phases of one patch.
    const EDIT_THEN_ADD: &str = "--- a/f.txt\n+++ b/f.txt\n@@ -1 +1 @@\n-old\n+new\n--- /dev/null\n+++ b/b.txt\n@@ -0,0 +1 @@\n+beta\n";

    /// An atomic batch cancelled after its native edit committed, before its create: the edit is rolled back even though
    /// the call is cancelled, and the answer is a plain cancel because the disk holds nothing of the patch.
    #[tokio::test]
    async fn an_atomic_patch_cancelled_after_its_native_edit_rolls_the_edit_back() {
        let f = Fixture::new(&[("f.txt", "old\n")], 0, When::AsItStarts).await;
        AFTER_NATIVE.with(|slot| *slot.borrow_mut() = Some(f.ctx.cancel.clone()));
        let outcome = ApplyPatchTool::new().call(&f.ctx, args(serde_json::json!({ "patch": EDIT_THEN_ADD }))).await;
        assert!(f.ctx.cancel.is_cancelled(), "the native phase ran");
        assert!(is_cancelled(&outcome), "{}", text(&outcome));
        assert!(!text(&outcome).contains("rollback incomplete"), "{}", text(&outcome));
        assert_eq!(f.read("f.txt").as_deref(), Some("old\n"));
        assert_eq!(f.names(), ["f.txt"]);
    }

    /// An ordered patch cancelled right after its first (native) section committed reports that section as applied and
    /// the next as aborted, as the disk shows.
    #[tokio::test]
    async fn an_ordered_patch_cancelled_after_a_native_section_reports_it_applied() {
        let f = Fixture::new(&[("f.txt", "old\n")], 0, When::AsItStarts).await;
        AFTER_NATIVE.with(|slot| *slot.borrow_mut() = Some(f.ctx.cancel.clone()));
        let outcome = ApplyPatchTool::new().call(&f.ctx, args(serde_json::json!({ "patch": EDIT_THEN_ADD, "mode": "ordered" }))).await;
        let report = text(&outcome);
        assert!(f.ctx.cancel.is_cancelled(), "the native phase ran");
        assert!(report.contains("stopped at section 2/2"), "{report}");
        assert!(report.contains("1 earlier section(s) were applied to disk"), "{report}");
        assert!(report.contains("apply_patch aborted"), "{report}");
        assert_eq!(f.read("f.txt").as_deref(), Some("new\n"));
        assert_eq!(f.names(), ["f.txt"]);
    }

    /// A batch cancelled as its write starts publishes no entry, and answers a cancel.
    #[tokio::test]
    async fn a_cancelled_patch_batch_publishes_no_entry() {
        let f = Fixture::new(&[], 1, When::AsItStarts).await;
        let outcome = ApplyPatchTool::new().call(&f.ctx, args(serde_json::json!({ "patch": TWO_ADDS_UNIFIED }))).await;
        assert!(is_cancelled(&outcome), "{}", text(&outcome));
        assert!(f.names().is_empty(), "{:?}", f.names());
    }

    /// An ordered patch cancelled at its second unit keeps the first, publishes nothing of the second, and its report
    /// says which unit was applied.
    #[tokio::test]
    async fn a_sequence_cancelled_at_its_second_unit_reports_the_first_as_applied() {
        let f = Fixture::new(&[], 2, When::AsItStarts).await;
        let outcome = ApplyPatchTool::new().call(&f.ctx, args(serde_json::json!({ "patch": TWO_ADDS, "mode": "ordered" }))).await;
        let report = text(&outcome);
        assert!(report.contains("1 earlier section(s) were applied to disk"), "{report}");
        assert!(report.contains("apply_patch aborted"), "{report}");
        assert_eq!(f.read("a.txt").as_deref(), Some("alpha\n"));
        assert_eq!(f.names(), ["a.txt"]);
    }
}
