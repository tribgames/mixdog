//! `read`: line windows, binary preview, images, office/PDF through the
//! extension pool, batches and glob surveys (T §3.1).

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use base64::Engine;
use mixdog_ai::providers::file_text::MAX_PDF_BYTES;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::ext::ExtCall;
use mixdog_core_api::domain::ext::ExtError;
use mixdog_core_api::domain::ext::ExtFrame;
use mixdog_core_api::domain::ext::ExtPool;
use mixdog_core_api::domain::ext::ImageResizeError;
use mixdog_core_api::domain::ext::ImageResizer;
use mixdog_core_api::domain::ext::ResizedImage;
use mixdog_core_api::domain::fs::EntryKind;
use mixdog_core_api::domain::fs::FileStat;
use mixdog_core_api::domain::fs::FsError;
use mixdog_core_api::domain::fs::FsErrorKind;
use mixdog_core_api::domain::fs::ReadRange;
use mixdog_core_api::domain::fs::WalkRequest;
use mixdog_core_api::domain::tool::ImageData;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_protocol::media::probe_media;
use sha2::{Digest, Sha256};

use super::common::*;
use super::line_index::{FILE_START, LineIndex, Mark, Marks, newlines, settled};
use super::read_batch::*;
use super::read_legacy;
use super::read_paths;
use super::read_state::*;
use super::search::glob_files;
use crate::orch::util::spec_from_def;

mod document;
mod window;

pub(super) use document::reads_whole;
use document::{Document, IMAGE_SIGNATURE_BYTES, document_kind, image_ext, image_inline_refusal, is_notebook, sniffed_image};
use window::{
    BufferedPrefix, CLIP_TAIL_BYTES, Collector, HUGE_MEDIA_TAIL, NonUtf16, ReadText, Utf16Scan, WindowFacts, binary_preview, buffered_utf16_window_with_prefix,
    buffered_window, char_starts, cut_of, decode_for_read, decode_non_utf16, hash_utf16_text, huge_media_notice, invalid_utf8_note, media_notice,
    render_read_line, scan_utf16, smart_stream_summary, stream_window, utf16_bom,
};
pub(super) use window::{clip_line, content_hash_of};

const READ_SPEC: &str = include_str!("specs/read.json");
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
/// A notebook text output longer than this (UTF-16 units) is named by a `jq` hint instead (`IPYNB_OUTPUT_MAX_CHARS`).
const IPYNB_OUTPUT_MAX_CHARS: usize = 10_000;
pub(super) const IPYNB_RANGE_REFUSAL: &str = "Error: range args (offset/limit/line) are not supported for .ipynb extraction — cells are not line-addressable; rename to .json or call read on a converted file for line-level access";
/// Node's inline-view cap, the refusal when there is no resizer (`MAX_IMAGE_BYTES`).
const IMAGE_MAX_BYTES: usize = 3_750_000;
/// The hard API ceiling on an inline image's base64 length (`API_IMAGE_MAX_BASE64_SIZE`).
const IMAGE_MAX_BASE64: usize = 5 * 1024 * 1024;
/// Largest raw input that can possibly fit in the extension worker's 64 MiB JSON frame.
/// The codec checks the exact envelope before encoding.
const IMAGE_WORKER_INPUT_LIMIT: u64 = 48 * 1024 * 1024;
/// A paged PDF read spans at most this many pages (`READ_PDF_MAX_PAGES_PER_CALL`).
pub const READ_PDF_MAX_PAGES_PER_CALL: u64 = 20;
/// A PDF of up to this many pages is read whole; a longer one shows its first `PDF_PREVIEW_PAGES` (`PDF_WHOLE_READ_MAX_PAGES`).
pub const PDF_WHOLE_READ_MAX_PAGES: u64 = 10;
const PDF_PREVIEW_PAGES: u64 = 5;
/// A page without a text layer renders at this width (`PDF_PAGE_IMAGE_WIDTH`).
const PDF_PAGE_IMAGE_WIDTH: u64 = 1200;
/// The renderer takes at most this many explicit pages per call (`PDF_RENDER_BATCH`).
const PDF_RENDER_BATCH: usize = 12;
/// The attachment intake's encoded image limit. Keep PDF page images within it before assembly.
const PDF_PAGE_IMAGE_MAX_BYTES: usize = 48 * 1024 * 1024;
/// A page has a text layer when its text holds this many characters besides white space (`PDF_TEXT_LAYER_MIN_CHARS`).
const PDF_TEXT_LAYER_MIN_CHARS: usize = 16;
const GUARD_DEFAULT_LIMIT: u64 = 2000;
const MAX_WINDOW: i64 = 100_000;
/// The most lines a from-the-end read of a file past the in-memory cap serves (`TAIL_MODE_LINES_MAX`).
const TAIL_MODE_LINES_MAX: u64 = 2000;
const PUBLIC_BATCH_LIMIT: usize = 10;
const BATCH_READ_CONCURRENCY: usize = 12;
/// Shared cap on decoded/raw bytes retained across a batch `read` and its nested glob surveys.
const MAX_RETAINED_BATCH_BYTES: usize = 32 * 1024 * 1024;
/// A file over this many bytes is streamed, not buffered (`READ_STREAM_RANGE_MIN_BYTES`).
const READ_STREAM_RANGE_MIN_BYTES: u64 = 128 * 1024;
/// A glob survey shares this many output bytes.
const SURVEY_BUDGET: usize = 10 * 1024;
/// A past-the-cap file is read this many bytes at a time.
const HUGE_CHUNK: u64 = 1024 * 1024;
/// The first chunk of a window read from a known line on; each one after it is twice as long, up to `HUGE_CHUNK`.
const WINDOW_CHUNK: u64 = 128 * 1024;
const GLOB_SURVEY_LINES: u64 = 25;
const GLOB_SURVEY_FILES: usize = 10;
const MAX_RENDERED_LINE_CHARS: usize = 2_000;
const BINARY_PREVIEW_BYTES: usize = 256;
/// Fixed entry cap of the "same filename elsewhere" diagnostic scan.
const NEAR_SCAN_ENTRIES: usize = 1_000;

pub struct ReadTool {
    spec: ToolSpec,
    /// The definition while the line-edit setting is on.
    line_spec: ToolSpec,
    ext: Option<Arc<dyn ExtPool>>,
    /// The image resizer; `None` reads as Node without `sharp`.
    images: Option<Arc<dyn ImageResizer>>,
    /// What the session remembers of its reads; `None` is a read with no memory.
    state: Option<Arc<ReadState>>,
    /// The lines of the files too large to be read whole for every window.
    lines: LineIndex,
}

impl ReadTool {
    /// The read state this tool shares with `edit` and `apply_patch`, keyed by the call's thread.
    #[must_use]
    pub fn with_state(mut self, state: Arc<ReadState>) -> Self {
        self.state = Some(state);
        self
    }

    pub fn new(ext: Option<Arc<dyn ExtPool>>, images: Option<Arc<dyn ImageResizer>>) -> Self {
        let spec = spec_from_def(READ_SPEC, true, &[]);
        let line_spec = super::edit_lines::read_line_spec(&spec);
        Self { spec, line_spec, ext, images, state: None, lines: LineIndex::default() }
    }
}

#[derive(Clone)]
struct Entry {
    path: String,
    offset: u64,
    tail: Option<u64>,
    limit: u64,
    ranged: bool,
    /// The window is the guard's default, not one the caller named (`BEntry::injected`).
    injected: bool,
    full: bool,
    base: u64,
}

/// What a read saw of a file, for the session's read state: the identity it read and what that
/// read gives a later one to rely on.
#[derive(Clone, Debug)]
struct Observed {
    path: String,
    version: FileVersion,
    meta: SnapshotMeta,
}

/// Shared byte budget capping retained text/bytes across a batch `read` and nested glob surveys.
#[derive(Clone)]
struct RetainBudget {
    used: Arc<std::sync::atomic::AtomicUsize>,
    cap: usize,
}

struct RetainedAllocation {
    budget: RetainBudget,
    bytes: usize,
}

impl Drop for RetainedAllocation {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, std::sync::atomic::Ordering::AcqRel);
    }
}

impl RetainBudget {
    fn new() -> Self {
        Self::with_cap(MAX_RETAINED_BATCH_BYTES)
    }

    fn with_cap(cap: usize) -> Self {
        Self { used: Arc::new(std::sync::atomic::AtomicUsize::new(0)), cap }
    }

    fn try_reserve(&self, bytes: usize) -> Option<RetainedAllocation> {
        let mut current = self.used.load(std::sync::atomic::Ordering::Relaxed);
        loop {
            let next = current.checked_add(bytes)?;
            if next > self.cap {
                return None;
            }
            match self.used.compare_exchange_weak(current, next, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Relaxed) {
                Ok(_) => return Some(RetainedAllocation { budget: self.clone(), bytes }),
                Err(actual) => current = actual,
            }
        }
    }
}

/// A file that changed while it was read is read again from its first stat on, up to this many times in all.
const STATE_TRIES: usize = 3;
/// What the last try says when it still cannot tell that its rows stood in the file together.
const CHANGING_NOTE: &str = "\n[the file kept changing while it was read, so these rows may not belong together; read it again]";

/// How far an answer's rows are known to be of one state of their file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// The one the stat before the read names.
    Stat,
    /// One the file was in after that stat: it grew, or changed elsewhere, as it was read.
    Later,
    Unknown,
}

/// A file's bytes as one call read them, for every window and the view line that call makes of the file.
struct FileText {
    state: State,
    /// The version the bytes were read under when an equal one later proves them current ([`settled`]).
    version: Option<FileVersion>,
    bytes: Vec<u8>,
    hash: OnceLock<String>,
    view: OnceLock<Option<FileView>>,
}

/// What a view line needs of a file.
struct FileView {
    lines: Arc<super::view::Lines>,
    raw: super::view::Hash,
    tag: String,
}

impl FileText {
    fn hash(&self) -> &str {
        self.hash.get_or_init(|| hash_bytes(&self.bytes))
    }

    /// `edit` refuses text that does not decode cleanly, so such a file gets no view.
    fn view(&self) -> Option<&FileView> {
        self.view
            .get_or_init(|| {
                let ReadText::Text { text, invalid_bytes: 0 } = decode_for_read(&self.bytes) else { return None };
                let lines = Arc::new(super::view::Lines::within(text.into_boxed_str(), super::view::MAX_TOTAL_BYTES)?);
                Some(FileView { raw: super::view::digest_bytes(&self.bytes), tag: super::view::tag_of_lines(&lines), lines })
            })
            .as_ref()
    }
}

#[allow(clippy::disallowed_types, reason = "one call's reads of a file take turns, held across the read: the later ones answer from the first")]
type FileSlot = Arc<tokio::sync::Mutex<Option<Arc<FileText>>>>;

/// The files one call has read, let go with it.
#[derive(Default)]
struct CallFiles {
    slots: std::cell::RefCell<HashMap<AbsPath, FileSlot>>,
    /// The bytes the slots hold, at most `MAX_RETAINED_BATCH_BYTES`.
    held: std::cell::Cell<usize>,
    hashes: std::cell::RefCell<Vec<(PathBuf, String)>>,
}

impl CallFiles {
    /// Reads of one file take turns, so what the first one learns serves the others.
    fn slot(&self, abs: &AbsPath) -> FileSlot {
        Arc::clone(self.slots.borrow_mut().entry(abs.clone()).or_default())
    }

    fn hold(&self, slot: &mut Option<Arc<FileText>>, file: &Arc<FileText>) {
        let left = self.held.get() - slot.take().map_or(0, |old| old.bytes.len());
        let fits = file.version.is_some() && left + file.bytes.len() <= MAX_RETAINED_BATCH_BYTES;
        if fits {
            *slot = Some(Arc::clone(file));
        }
        self.held.set(left + if fits { file.bytes.len() } else { 0 });
    }
}

tokio::task_local! {
    static CALL_FILES: CallFiles;
}

/// Tells the call's result which bytes of a small file its answer was made of ([`ToolOutput::read_files`]).
fn note_read(abs: &AbsPath, bytes: &[u8], hash: impl FnOnce() -> String) {
    if bytes.len() as u64 <= CACHEABLE_BYTES {
        let _ = CALL_FILES.try_with(|files| files.hashes.borrow_mut().push((abs.as_path().to_path_buf(), hash())));
    }
}

/// The whole of the file at `abs`, whose stat was `stat` just now: the bytes this call already read while that stat proves
/// them current, else read again with the versions around the read. `None` when the file is no longer as that stat found
/// it, and so perhaps past the size limit, until the `last` try: that one takes the bytes the stat names, which stood
/// together when they are there again.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn whole_file(ctx: &ToolContext, abs: &AbsPath, stat: &FileStat, last: bool) -> Result<Result<Option<Arc<FileText>>, FsError>, ToolError> {
    let version = settled(stat);
    let slot = CALL_FILES.try_with(|files| files.slot(abs)).unwrap_or_default();
    let mut slot = slot.lock().await;
    if let Some(held) = slot.as_ref()
        && let (Some(now), Some(then)) = (&version, &held.version)
        && same_version(now, then)
    {
        return Ok(Ok(Some(Arc::clone(held))));
    }
    let read = guarded(ctx, "read", ctx.files.read_versioned(ctx.io.interactive, abs.clone(), 0, MAX_FILE_BYTES + 1)).await?;
    let (bytes, state) = match read {
        Ok((found, read)) if found == *stat => (read.bytes, State::Stat),
        Err(err) if err.kind != FsErrorKind::OutcomeUnknown => return Ok(Err(err)),
        _ if !last => return Ok(Ok(None)),
        _ => {
            // A file of no size may be a virtual one, which has bytes all the same.
            let named = ReadRange { offset: 0, max_len: Some(if stat.len == 0 { MAX_FILE_BYTES + 1 } else { stat.len }) };
            let mut twice = Vec::with_capacity(2);
            for _ in 0..2 {
                match guarded(ctx, "read", ctx.files.read(ctx.io.interactive, abs.clone(), named)).await? {
                    Ok(read) => twice.push(read.bytes),
                    Err(err) => return Ok(Err(err)),
                }
            }
            let state = if twice[0] == twice[1] && twice[1].len() as u64 >= stat.len { State::Later } else { State::Unknown };
            (twice.swap_remove(1), state)
        }
    };
    if bytes.len() as u64 > MAX_FILE_BYTES {
        let text = format!("Error: file size exceeds {MAX_FILE_BYTES}-byte cap.");
        return Err(fail(ToolErrorCode::TooLarge { limit: MAX_FILE_BYTES, actual: bytes.len() as u64 }, text));
    }
    let version = version.filter(|_| state == State::Stat);
    let file = Arc::new(FileText { state, version, bytes, hash: OnceLock::new(), view: OnceLock::new() });
    if state != State::Unknown {
        note_read(abs, &file.bytes, || file.hash().to_owned());
    }
    let _ = CALL_FILES.try_with(|files| files.hold(&mut slot, &file));
    Ok(Ok(Some(file)))
}

/// The file at `abs` as it is now.
async fn stat_now(ctx: &ToolContext, abs: &AbsPath) -> Option<FileStat> {
    ctx.files.stat(ctx.io.interactive, abs.clone()).await.ok()
}

/// A file's decoded text: the bytes the call holds when they are the text.
#[derive(Clone)]
enum SharedText {
    File(Arc<FileText>),
    Decoded(Arc<String>),
}

impl SharedText {
    fn as_str(&self) -> &str {
        match self {
            Self::File(file) => std::str::from_utf8(&file.bytes).expect("decoded as UTF-8 before"),
            Self::Decoded(text) => text,
        }
    }
}

/// Decoded UTF-8 text and metadata retained during one batch `pipeline` pass so over-budget
/// trimming re-slices from memory without re-statting or re-reading the file from disk.
struct DecodedRead {
    text: SharedText,
    invalid_bytes: usize,
    file_len: u64,
    entry: Entry,
    was_tail: bool,
    version: Option<FileVersion>,
    key_path: String,
    cacheable: bool,
    bytes_hash: Option<String>,
    _alloc: RetainedAllocation,
}

/// Bounded rendered prefix retained from a UTF-16 buffered read during one batch `pipeline` pass
/// so over-budget trimming re-cuts in memory without retaining raw file bytes or decoding whole.
struct Utf16Read {
    prefix: Arc<BufferedPrefix>,
    invalid_bytes: usize,
    full_content_hash: Option<String>,
    file_len: u64,
    entry: Entry,
    was_tail: bool,
    version: Option<FileVersion>,
    key_path: String,
    cacheable: bool,
    bytes_hash: Option<String>,
    _alloc: RetainedAllocation,
}

/// Raw bytes retained from a `ReadState` cache hit during Pass 1 of a batch so Pass 2 can decode
/// and re-slice from memory if trimmed to a smaller budget.
struct CachedBytesRead {
    file: Arc<FileText>,
    entry: Entry,
    shown: String,
    file_len: u64,
    version: Option<FileVersion>,
    key_path: String,
    cacheable: bool,
    _alloc: RetainedAllocation,
}

enum RetainedRead {
    Decoded(Box<DecodedRead>),
    Utf16(Box<Utf16Read>),
    CachedBytes(Box<CachedBytesRead>),
    /// Output does not depend on `max_output` (refusal, error, binary preview).
    Fixed,
}

enum DecodedOutcome {
    Binary {
        out: String,
        meta: SnapshotMeta,
        bytes_hash: Option<String>,
    },
    /// `lines`: how many a file too large for a view has, and where some of them start.
    Text {
        numbered: String,
        meta: SnapshotMeta,
        bytes_hash: Option<String>,
        retained: Option<RetainedRead>,
        lines: Option<(Marks, u64)>,
    },
}

/// One entry's result: text, or text plus media parts.
#[derive(Default)]
struct Body {
    parts: Vec<ToolPart>,
    /// An image read's result (Node's structured `{ content }`), which a batch keeps as blocks.
    rich: bool,
    /// An answer Node's caller takes for a failed call (the notebook extractor's `Error:` strings).
    error: bool,
    incomplete: bool,
    observed: Option<Observed>,
    retained: Option<RetainedRead>,
}

impl Body {
    fn text(s: impl Into<String>) -> Self {
        let text = s.into();
        Self { incomplete: text_incomplete(&text), parts: vec![ToolPart::Text(text)], ..Self::default() }
    }
    fn first_text(&self) -> &str {
        match self.parts.first() {
            Some(ToolPart::Text(t)) => t,
            _ => "",
        }
    }
    fn numbered(text: String, observed: Option<Observed>, mode: Mode) -> Self {
        let incomplete = super::read_batch::text_incomplete(&text);
        let out = if mode.raw() || matches!(mode, Mode::Child { .. }) { text } else { rows_for_model(&text) };
        Self { observed, incomplete, ..Self::text(out) }
    }
    fn failed(&self) -> bool {
        is_error_text(self.first_text())
    }
}

/// How a window is read: alone (`raw` keeps its numbered rows, as a nested read does), or as one
/// child of a batch under its share of the output budget.
#[derive(Clone, Copy)]
enum Mode {
    Single { max_output: usize, raw: bool },
    Child { max_output: usize },
}

impl Mode {
    fn max_output(self) -> usize {
        match self {
            Self::Single { max_output, .. } | Self::Child { max_output } => max_output,
        }
    }
    fn raw(self) -> bool {
        matches!(self, Self::Single { raw: true, .. })
    }
    fn force_stream(self) -> bool {
        matches!(self, Self::Child { .. })
    }
}
/// The public arguments, normalized the way `normalizePublicReadTargets` does: every window is
/// explicit, with a 0-based offset.
struct Public {
    single: bool,
    entries: Vec<BEntry>,
    /// Distinct files past the per-call cap, named to the caller.
    skipped: Vec<String>,
}

const WINDOW_RANGE_TEXT: &str = "offset must be an integer >= 1 and limit an integer from 1 to 100000";

/// A JSON number that is an integer (JS `Number.isInteger`).
fn as_int(v: &JsonValue) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite() && f.fract() == 0.0 && f.abs() < 9.007_199_254_740_992e15).map(|f| f as i64))
}

/// `windowValue`/`limitValue`: the value, or the fallback when it is absent (or, for a limit, 0).
/// `None` is a value that is not an integer.
fn window_value(v: Option<&JsonValue>, fallback: i64, zero_is_unset: bool) -> Option<i64> {
    match v {
        None => Some(fallback),
        Some(v) => as_int(v).map(|n| if zero_is_unset && n == 0 { fallback } else { n }),
    }
}

fn valid_window(offset: Option<i64>, limit: Option<i64>) -> Option<(u64, u64)> {
    match (offset, limit) {
        (Some(o), Some(l)) if o >= 1 && (1..=MAX_WINDOW).contains(&l) => Some(((o - 1) as u64, l as u64)),
        _ => None,
    }
}

fn bad_read(field: &str, reason: &str, text: String) -> ToolError {
    invalid(field, reason, format!("Error: {text}"))
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn parse_target(args: &JsonValue, index: usize, target: &JsonValue, (default_offset, default_limit): (i64, i64)) -> Result<BEntry, ToolError> {
    let shape = || bad_read("file_path", "target", format!("read target {} must be a path string or {{file_path, offset?, limit?, tail?, pages?}}", index + 1));
    let (path, offset, limit, tail, entry_pages) = match target {
        JsonValue::String(s) => (s.as_str(), None, None, None, None),
        JsonValue::Object(o) => {
            if o.keys().any(|k| !matches!(k.as_str(), "file_path" | "offset" | "limit" | "tail" | "pages")) {
                return Err(shape());
            }
            match o.get("file_path").and_then(JsonValue::as_str) {
                Some(p) => (p, o.get("offset"), o.get("limit"), o.get("tail"), o.get("pages").filter(|v| !v.is_null())),
                None => return Err(shape()),
            }
        }
        _ => return Err(shape()),
    };
    if path.is_empty() {
        return Err(shape());
    }
    let pages = entry_pages.or_else(|| args.get("pages")).cloned();
    if let Some(tail) = tail.or_else(|| args.get("tail")) {
        if offset.or_else(|| args.get("offset")).is_some() {
            return Err(bad_read(
                "offset",
                "tail",
                format!("read target {} tail cannot be combined with offset (tail is counted from the end of the file)", index + 1),
            ));
        }
        let Some(n) = as_int(tail).filter(|n| (1..=MAX_WINDOW).contains(n)) else {
            return Err(bad_read("tail", "range", format!("read target {} tail must be an integer from 1 to {MAX_WINDOW}", index + 1)));
        };
        return Ok(BEntry { path: path.to_owned(), offset: Some(0.0), limit: Some(n as f64), tail: Some(n as u64), pages, ..BEntry::default() });
    }
    let explicit_offset = offset.or_else(|| args.get("offset")).is_some();
    let explicit_limit = limit.or_else(|| args.get("limit")).is_some_and(|v| as_int(v) != Some(0));
    let injected = !explicit_offset && !explicit_limit;
    let offset = window_value(offset, default_offset, false);
    let limit = window_value(limit, default_limit, true);
    let Some((offset, limit)) = valid_window(offset, limit) else {
        return Err(bad_read("offset", "range", format!("read target {} {WINDOW_RANGE_TEXT}", index + 1)));
    };
    Ok(BEntry {
        path: path.to_owned(),
        offset: Some(offset as f64),
        limit: Some(limit as f64),
        injected,
        explicit_offset,
        explicit_limit,
        pages,
        ..BEntry::default()
    })
}

fn cap_distinct_files(entries: &mut Vec<BEntry>, cwd: &AbsPath) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let mut skipped_keys: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for e in entries.iter() {
        let k = canonical_path_key(cwd, &e.path);
        if kept.contains(&k) {
            continue;
        }
        if kept.len() < PUBLIC_BATCH_LIMIT {
            kept.push(k);
        } else if !skipped_keys.contains(&k) {
            skipped_keys.push(k);
            skipped.push(e.path.clone());
        }
    }
    entries.retain(|e| kept.contains(&canonical_path_key(cwd, &e.path)));
    skipped
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn parse_public(args: &JsonValue, cwd: &AbsPath) -> Result<Public, ToolError> {
    let Some(raw) = args.get("file_path") else {
        return Err(invalid("file_path", "required", "Error: read requires \"path\" (or alias file_path)."));
    };
    if args.get("path").is_some() {
        return Err(bad_read("path", "both", "read accepts file_path or legacy path, not both".to_owned()));
    }
    if let JsonValue::Object(o) = args {
        for k in o.keys() {
            if !matches!(k.as_str(), "file_path" | "offset" | "limit" | "tail" | "pages") {
                return Err(bad_read(
                    k,
                    "unknown",
                    format!("read does not accept argument \"{k}\"; allowed arguments are file_path, offset, limit, tail, pages"),
                ));
            }
        }
    }
    let targets: Vec<&JsonValue> = match raw {
        JsonValue::Array(items) => items.iter().collect(),
        JsonValue::String(_) => vec![raw],
        _ => return Err(bad_read("file_path", "type", "read arg \"file_path\" must be a path string or an array of targets".to_owned())),
    };
    if targets.is_empty() {
        return Err(bad_read("file_path", "empty", "read arg \"file_path\" must contain at least 1 target".to_owned()));
    }
    let default_offset = window_value(args.get("offset"), 1, false);
    let default_limit = window_value(args.get("limit"), GUARD_DEFAULT_LIMIT as i64, true);
    if valid_window(default_offset, default_limit).is_none() {
        return Err(bad_read("offset", "range", format!("read {WINDOW_RANGE_TEXT}")));
    }
    let defaults = (default_offset.expect("validated"), default_limit.expect("validated"));
    let mut entries = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        entries.push(parse_target(args, index, target, defaults)?);
    }
    let skipped = cap_distinct_files(&mut entries, cwd);
    let single = entries.len() == 1 && skipped.is_empty();
    Ok(Public { single, entries, skipped })
}

#[async_trait]
impl Tool for ReadTool {
    fn spec(&self) -> &ToolSpec {
        if self.views().is_some() { &self.line_spec } else { &self.spec }
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let run = CALL_FILES.scope(CallFiles::default(), async {
            let mut out = super::search::with_broad_times(self.respond(ctx, args)).await?;
            out.read_files = CALL_FILES.with(|files| files.hashes.take());
            Ok(out)
        });
        if self.views().is_none() {
            return run.await;
        }
        let (out, pending) = PENDING_VIEWS
            .scope(std::cell::RefCell::default(), async {
                let out = run.await;
                (out, PENDING_VIEWS.with(std::cell::RefCell::take))
            })
            .await;
        let mut out = out?;
        self.settle_views(ctx, &mut out, &pending);
        Ok(out)
    }
}
impl ReadTool {
    async fn respond(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        self.settle_wsl(ctx).await;
        let mut args = args;
        if let JsonValue::Object(map) = &mut args {
            self.split_joined_path_scopes(ctx, map).await?;
            read_legacy::prepare(map);
        }
        if args.get("file_path").is_none() {
            return self.call_legacy(ctx, args).await;
        }
        let mut public = parse_public(&args, &ctx.cwd)?;
        for e in &mut public.entries {
            apply_public_coordinate(ctx, e).await?;
        }
        if let Some(state) = &self.state {
            state.ensure_scope(&scope_of(ctx)).await;
        }
        if public.single {
            let e = public.entries.remove(0);
            return self.run_top(ctx, e, 1).await;
        }
        // One file has a single read's budget; several share twice that, none taking more than a single read's, and those
        // named without a range share a single read's among them (`pipeline_inner`).
        let files = public.entries.iter().map(|e| e.path.as_str()).collect::<std::collections::HashSet<_>>().len().clamp(1, 2);
        let results = self.pipeline(ctx, public.entries, true, output_max_bytes().saturating_mul(files), true, 1).await?;
        let mut parts = batch_parts(&results);
        if !public.skipped.is_empty() {
            let note =
                format!("[skipped {} more file(s) over the per-call limit: {} — read them in another call]", public.skipped.len(), public.skipped.join(", "));
            if let [ToolPart::Text(text)] = parts.as_mut_slice() {
                text.push('\n');
                text.push_str(&note);
            } else {
                parts.push(ToolPart::Text(note));
            }
        }
        let complete = public.skipped.is_empty() && !is_incomplete(&results);
        Ok(ToolOutput { parts, meta: (!complete).then(|| serde_json::json!({ "complete": false })), ..ToolOutput::default() })
    }
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn apply_public_coordinate(ctx: &ToolContext, e: &mut BEntry) -> Result<(), ToolError> {
    let path = normalize_read_path(&e.path);
    if let Some((file, start, end)) = line_coordinate(ctx, &path).await? {
        if e.tail.is_none() && !e.explicit_offset {
            e.offset = Some((start - 1) as f64);
            if !e.explicit_limit {
                e.limit = Some((end.unwrap_or(start) - start + 1) as f64);
            }
            e.injected = false;
        }
        e.path = file;
    }
    Ok(())
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn legacy_batch_entry(ctx: &ToolContext, map: &read_legacy::Obj, item: &JsonValue, object: bool, injected: bool) -> Result<BEntry, ToolError> {
    let pick = |k: &str| -> Option<&JsonValue> { if object { item.get(k) } else { map.get(k) }.filter(|v| !v.is_null()) };
    let (raw_path, alias) = match item {
        JsonValue::Object(o) => match (o.get("path").and_then(JsonValue::as_str), o.get("file_path").and_then(JsonValue::as_str)) {
            (Some(p), _) => (p, false),
            (None, Some(p)) => (p, !p.is_empty()),
            (None, None) => ("", false),
        },
        JsonValue::String(s) if !object => (s.as_str(), false),
        _ => ("", false),
    };
    let mode = pick("mode").and_then(JsonValue::as_str).map(str::to_owned);
    let mut offset = pick("offset").and_then(JsonValue::as_f64);
    let mut limit = pick("limit").and_then(JsonValue::as_f64);
    if object
        && alias
        && let Some(o) = offset.filter(|o| o.is_finite() && *o > 0.0)
    {
        offset = Some(o.trunc() - 1.0);
    }
    let mut path = normalize_read_path(raw_path);
    if let Some((stripped, start, end)) = line_coordinate(ctx, &path).await? {
        if matches!(mode.as_deref(), None | Some("full")) && offset.is_none() {
            offset = Some((start as f64 - 1.0).max(0.0));
            if limit.is_none() {
                limit = Some((end.unwrap_or(start) as f64 - start as f64 + 1.0).max(1.0));
            }
        }
        path = stripped;
    }
    Ok(BEntry {
        path,
        mode,
        n: pick("n").cloned(),
        offset,
        limit,
        full: pick("full").and_then(JsonValue::as_bool),
        tail: if object { item.get("tail").and_then(js_tail) } else { None },
        injected,
        ..BEntry::default()
    })
}

fn read_cache_key(key_path: &str, v: &FileVersion, e: &Entry, mode: Mode) -> String {
    let window_key = |n: u64| if e.ranged { n.to_string() } else { "d".to_owned() };
    format!(
        "read|{key_path}|{}|{}|{}|{}|{}|{}|base:{}|budget:{}",
        v.mtime_ms,
        v.ctime_ms.map_or_else(|| "-".to_owned(), |c| c.to_string()),
        v.size,
        window_key(e.offset),
        window_key(e.limit),
        if e.full { "f" } else { "s" },
        e.base,
        mode.max_output()
    )
}

fn render_text_window(text: &str, invalid_bytes: usize, e: &Entry, file_len: u64, mode: Mode, output_max: usize) -> (String, SnapshotMeta) {
    let with_encoding_note = |body: String| {
        if invalid_bytes > 0 { format!("{}\n{body}", invalid_utf8_note(invalid_bytes)) } else { body }
    };
    // A call with no window over the output cap is answered by the smart elision of the file's head and tail.
    if !e.ranged
        && !e.full
        && file_len >= output_max as u64
        && let Some((out, ranges, total)) = smart_stream_summary(text, file_len)
    {
        let out = with_encoding_note(out);
        let meta = SnapshotMeta { ranges: Some(ranges), file_line_count: Some(total), ..SnapshotMeta::new("read_smart_stream") };
        return (out, meta);
    }
    // A batch child streams its window, as does any file over 128 KiB.
    let stream = e.ranged && !e.full && (mode.force_stream() || file_len > READ_STREAM_RANGE_MIN_BYTES);
    let (numbered, meta) = if stream {
        streamed_window(text, e, file_len, mode)
    } else {
        let (out, facts) = buffered_window(text, e, file_len, mode.max_output());
        let meta = buffered_snapshot(text, e, &facts);
        (out, meta)
    };
    (with_encoding_note(numbered), meta)
}

/// UTF-16 windows render directly from raw code-unit pairs with the total in the footer, avoiding a
/// full-file UTF-8 decode.
fn render_utf16_window(
    bytes: &[u8],
    little: bool,
    scan: Utf16Scan,
    e: &Entry,
    file_len: u64,
    mode: Mode,
    capture_prefix: bool,
) -> (String, SnapshotMeta, Option<BufferedPrefix>) {
    let pairs = bytes[2..].as_chunks::<2>().0;
    let (out, facts, prefix) = buffered_utf16_window_with_prefix(pairs, little, scan.total, e, file_len, mode.max_output(), capture_prefix);
    let meta = buffered_snapshot_with_hash(|| hash_utf16_text(pairs, little), e, &facts);
    let numbered = if scan.invalid_bytes > 0 { format!("{}\n{out}", invalid_utf8_note(scan.invalid_bytes)) } else { out };
    (numbered, meta, prefix)
}

fn render_utf16_prefix(
    prefix: &BufferedPrefix,
    invalid_bytes: usize,
    full_content_hash: Option<&str>,
    e: &Entry,
    file_len: u64,
    mode: Mode,
) -> (String, SnapshotMeta) {
    let (out, facts) = prefix.render(e, file_len, mode.max_output());
    let meta = buffered_snapshot_with_optional_hash(|| full_content_hash.map(str::to_owned), e, &facts);
    let numbered = if invalid_bytes > 0 { format!("{}\n{out}", invalid_utf8_note(invalid_bytes)) } else { out };
    (numbered, meta)
}

fn resolve_tail_entry(e: Entry, total_lines: u64) -> (Entry, bool) {
    match e.tail {
        Some(tail) => (
            Entry {
                path: String::new(),
                tail: None,
                offset: total_lines.saturating_sub(tail),
                limit: tail,
                ranged: true,
                injected: e.injected,
                full: e.full,
                base: e.base,
            },
            true,
        ),
        None => (e, false),
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_and_render_bytes(
    file: Arc<FileText>,
    e: Entry,
    shown: String,
    file_len: u64,
    version: Option<FileVersion>,
    key_path: String,
    cacheable: bool,
    mode: Mode,
    output_max: usize,
    need_hash: bool,
    retain: Option<RetainBudget>,
) -> DecodedOutcome {
    let bytes = file.bytes.as_slice();
    let bytes_hash = need_hash.then(|| file.hash().to_owned());
    if let Some(little) = utf16_bom(bytes) {
        let scan = scan_utf16(bytes[2..].as_chunks::<2>().0, little);
        // Count the same decoded rows we render, using the very same read. An I/O failure cannot become a head window.
        let (resolved_entry, was_tail) = resolve_tail_entry(e, scan.tail_lines);
        let (numbered, meta, prefix) = render_utf16_window(bytes, little, scan, &resolved_entry, file_len, mode, retain.is_some());
        let retained = match (retain, prefix) {
            (Some(budget), Some(prefix)) => budget.try_reserve(prefix.byte_len()).map(|alloc| {
                RetainedRead::Utf16(Box::new(Utf16Read {
                    prefix: Arc::new(prefix),
                    invalid_bytes: scan.invalid_bytes,
                    full_content_hash: meta.content_hash.clone(),
                    file_len,
                    entry: resolved_entry,
                    was_tail,
                    version,
                    key_path,
                    cacheable,
                    bytes_hash: bytes_hash.clone(),
                    _alloc: alloc,
                }))
            }),
            // Empty, out-of-range, and elided UTF-16 outputs do not vary with a smaller output share.
            (Some(_), None) => Some(RetainedRead::Fixed),
            (None, _) => None,
        };
        return DecodedOutcome::Text { numbered, meta, bytes_hash, retained, lines: None };
    }
    match decode_non_utf16(bytes) {
        NonUtf16::Binary => {
            let out = media_notice(&shown, probe_media(std::io::Cursor::new(bytes), "", &shown), bytes.len() as u64).unwrap_or_else(|| {
                let start = (e.offset as usize).min(bytes.len());
                binary_preview(&shown, &bytes[start..], e.offset, bytes.len() as u64)
            });
            let meta = SnapshotMeta { ranges: Some(Vec::new()), ..SnapshotMeta::new("read_hex") };
            DecodedOutcome::Binary { out, meta, bytes_hash }
        }
        NonUtf16::Text { text, invalid_bytes } => {
            // Count the same decoded rows we render, using the very same read. An I/O failure cannot become a head window.
            let tail_lines = if e.tail.is_some() { text.lines().count() as u64 } else { 0 };
            let (resolved_entry, was_tail) = resolve_tail_entry(e, tail_lines);
            let (numbered, meta) = render_text_window(&text, invalid_bytes, &resolved_entry, file_len, mode, output_max);
            let lines = (file.version.is_some() && file_len > super::view::MAX_VIEW_FILE_BYTES && invalid_bytes == 0).then(|| Marks::of(&text));
            let text_len = text.len();
            let retained = retain.and_then(|budget| budget.try_reserve(text_len)).map(|alloc| {
                RetainedRead::Decoded(Box::new(DecodedRead {
                    text: match text {
                        Cow::Borrowed(_) => SharedText::File(Arc::clone(&file)),
                        Cow::Owned(text) => SharedText::Decoded(Arc::new(text)),
                    },
                    invalid_bytes,
                    file_len,
                    entry: resolved_entry,
                    was_tail,
                    version,
                    key_path,
                    cacheable,
                    bytes_hash: bytes_hash.clone(),
                    _alloc: alloc,
                }))
            });
            DecodedOutcome::Text { numbered, meta, bytes_hash, retained, lines }
        }
    }
}

fn streamed_window(text: &str, e: &Entry, size: u64, mode: Mode) -> (String, SnapshotMeta) {
    let (out, facts) = stream_window(text, size, e.offset, e.limit, mode.max_output(), e.base);
    let meta = streamed_snapshot(&facts);
    (out, meta)
}

fn streamed_snapshot(facts: &WindowFacts) -> SnapshotMeta {
    let ranges = if facts.first_emitted > 0 && facts.last_emitted > 0 {
        vec![LineRange { start: facts.first_emitted, end: Some(facts.last_emitted) }]
    } else {
        Vec::new()
    };
    SnapshotMeta { ranges: Some(ranges), file_line_count: (facts.line_count > 0).then_some(facts.line_count), ..SnapshotMeta::new("read_stream_range") }
}

fn buffered_snapshot(text: &str, e: &Entry, facts: &WindowFacts) -> SnapshotMeta {
    buffered_snapshot_with_hash(|| hash_text(text), e, facts)
}

fn buffered_snapshot_with_hash(hash: impl FnOnce() -> String, e: &Entry, facts: &WindowFacts) -> SnapshotMeta {
    buffered_snapshot_with_optional_hash(|| Some(hash()), e, facts)
}

fn buffered_snapshot_with_optional_hash(hash: impl FnOnce() -> Option<String>, e: &Entry, facts: &WindowFacts) -> SnapshotMeta {
    let full_view = e.offset == 0 && e.offset.saturating_add(e.limit) >= facts.line_count && !facts.byte_capped && !facts.elided;
    let ranges = if full_view {
        vec![LineRange::WHOLE]
    } else if facts.elided {
        facts.visible.clone()
    } else if facts.rendered > 0 {
        vec![LineRange { start: e.offset + 1, end: Some(facts.line_count.min(e.offset + facts.rendered)) }]
    } else {
        Vec::new()
    };
    SnapshotMeta { ranges: Some(ranges), content_hash: full_view.then(hash).flatten(), file_line_count: Some(facts.line_count), ..SnapshotMeta::new("read") }
}

fn cut_caller_window(slot: &BEntry, body: CBody, object: bool, base: u64) -> CBody {
    match &body {
        CBody::Str(s) if object && slot.is_full_mode() && slot.needs_slice => {
            let off = slot.orig_offset.map_or(0, |o| o.max(0.0) as u64);
            let lim = match slot.orig_limit {
                Some(0.0) => None,
                Some(l) => Some(l.max(0.0) as u64),
                None => Some(2000),
            };
            CBody::Str(slice_read_body(s, off, lim, base))
        }
        CBody::Str(s) if slot.tail.is_none() && slot.is_full_mode() && !slot.implicit() && slot.full != Some(true) => {
            let (off, end) = slot.line_window();
            match end.and_then(|end| cap_remaining(s, off, end - off, base)) {
                Some(note) => CBody::Str(format!("{s}\n{note}")),
                None => body,
            }
        }
        _ => body,
    }
}

fn resolve_slots(
    ctx: &ToolContext,
    slots: &[BEntry],
    firsts: &[usize],
    map: &[usize],
    bodies: &[Option<ChildResult>],
    object: bool,
    base: u64,
) -> Vec<Resolved> {
    let shown = |p: &str| match resolve_path(&ctx.cwd, p) {
        Ok(abs) => read_display_path(abs.as_path(), &ctx.cwd),
        Err(_) => p.to_owned(),
    };
    slots
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let producer = map[i];
            let body = cut_caller_window(slot, bodies[producer].as_ref().expect("every read ran").body.clone(), object, base);
            let source = if object { &slots[firsts[producer]] } else { slot };
            let path = if source.path.is_empty() { "(missing-path)".to_owned() } else { shown(&source.path) };
            let huge_tail = slot.tail.filter(|_| matches!(&body, CBody::Str(s) if s.starts_with("... [tail of ")));
            Resolved {
                path,
                body,
                producer,
                mode: huge_tail.map_or_else(|| slot.mode.clone().unwrap_or_else(|| "full".to_owned()), |_| "tail".to_owned()),
                n: huge_tail.map(|n| n.min(TAIL_MODE_LINES_MAX).to_string()).or_else(|| slot.n.as_ref().map(js_str)),
            }
        })
        .collect()
}

fn format_survey_many(results: &[Resolved], capped: bool, partial: bool) -> CBody {
    let incomplete = capped || partial || is_incomplete(results);
    if results.iter().any(|r| matches!(r.body, CBody::Rich { .. })) {
        return CBody::Rich { parts: survey_parts(results, capped, partial), failed: false, incomplete };
    }
    let mut text = render_text(results);
    for note in survey_notes(capped, partial) {
        text.push('\n');
        text.push_str(note);
    }
    CBody::Nested { text, incomplete }
}

fn batch_parts(results: &[Resolved]) -> Vec<ToolPart> {
    if results.iter().any(|r| matches!(r.body, CBody::Rich { .. })) {
        render_rich(results)
    } else {
        vec![ToolPart::Text(rows_for_model(&render_text(results)))]
    }
}

fn refused_partial(reject_partial: Option<&JsonValue>, results: &[Resolved]) -> Option<ToolOutcome> {
    (reject_partial == Some(&JsonValue::Bool(true)) && is_rejected(results)).then(|| incomplete_text_output(rejected(results)))
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn text_output(text: String) -> ToolOutcome {
    Ok(ToolOutput { parts: vec![ToolPart::Text(text)], ..ToolOutput::default() })
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError and exact filesystem-tool error contract")]
fn incomplete_text_output(text: String) -> ToolOutcome {
    Ok(ToolOutput { parts: vec![ToolPart::Text(text)], meta: Some(serde_json::json!({ "complete": false })), ..ToolOutput::default() })
}

/// Path normalization for `read`: trimmed, control characters dropped, `~` expanded, host
/// spelling applied, preserving the caller's Unicode normalization form so NFD names match
/// verbatim before any NFC/NFD fallback.
pub(super) fn normalize_read_path(p: &str) -> String {
    let mut out: String = mixdog_js::js_trim(p).chars().filter(|c| !matches!(*c, '\u{0}'..='\u{1f}' | '\u{7f}')).collect();
    if (out == "~" || out.starts_with("~/") || out.starts_with("~\\"))
        && let Some(home) = read_paths::home_dir()
    {
        out = format!("{home}{}", &out[1..]);
    }
    read_paths::host_spelling(&out, read_paths::Host::current())
}

/// `normalizeInputPath`: trimmed, control characters dropped, `~` expanded, NFC.
pub(crate) fn normalize_input_path(p: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    normalize_read_path(p).nfc().collect()
}

fn canonical_path_key(cwd: &AbsPath, raw: &str) -> String {
    let norm = normalize_read_path(raw);
    let resolved = match resolve_path(cwd, &norm) {
        Ok(abs) => fwd(abs.as_path()),
        Err(_) => norm.replace('\\', "/"),
    };
    super::read_state::canonical_key(&resolved)
}

fn strip_cwd_ci<'a>(p: &'a str, cwd_trim: &str) -> Option<&'a str> {
    let mut pi = p.char_indices();
    for cc in cwd_trim.chars() {
        let (_, pc) = pi.next()?;
        if !pc.to_lowercase().eq(cc.to_lowercase()) {
            return None;
        }
    }
    let (sep_at, sep) = pi.next()?;
    (sep == '/' && sep_at + 1 < p.len()).then(|| &p[sep_at + 1..])
}

fn read_display_path(path: &Path, cwd: &AbsPath) -> String {
    if cfg!(windows) {
        let p = fwd(path);
        let c = fwd(cwd.as_path());
        if let Some(rel) = strip_cwd_ci(&p, c.trim_end_matches('/')) {
            return rel.to_owned();
        }
    }
    display_path(path, cwd)
}

/// `hasLineCoordinate`: the path names a `#L5` / `:5-7` coordinate.
pub(super) fn has_line_coordinate(path: &str) -> bool {
    static COORD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    COORD.get_or_init(|| regex::Regex::new(r"(?i)(?:#L\d+|:\d+(?:-\d+)?(?::|$))").expect("a fixed pattern")).is_match(path)
}

/// `parseLineLimitArg`: a missing limit is the default, `0` is no limit.
fn limit_arg(v: Option<f64>, default: u64) -> u64 {
    match v {
        None => default,
        Some(0.0) => u64::MAX,
        Some(n) => (n.trunc().max(1.0)) as u64,
    }
}

/// The calls that name the executor's own `path`: Node's `guardRead`, then `executeReadToolBody`.
impl ReadTool {
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn call_legacy(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let kind = read_legacy::describe_type(&args);
        let JsonValue::Object(mut map) = args else {
            let text = if kind == "null" {
                "Error: read requires arguments object (got null)".to_owned()
            } else {
                format!("Error: read arguments must be an object (got {kind})")
            };
            return Err(invalid("args", "type", text));
        };
        let injected = read_legacy::guard_read(&mut map).map_err(|text| invalid("path", "guard", text))?;
        if let Some(state) = &self.state {
            state.ensure_scope(&scope_of(ctx)).await;
        }
        match map.get("path").cloned() {
            Some(JsonValue::String(raw)) => {
                let be = BEntry {
                    path: raw,
                    mode: map.get("mode").and_then(JsonValue::as_str).map(str::to_owned),
                    n: map.get("n").filter(|v| !v.is_null()).cloned(),
                    offset: map.get("offset").and_then(JsonValue::as_f64),
                    limit: map.get("limit").and_then(JsonValue::as_f64),
                    full: map.get("full").and_then(JsonValue::as_bool),
                    tail: map.get("tail").and_then(js_tail),
                    injected,
                    pages: map.get("pages").cloned(),
                    ..BEntry::default()
                };
                self.run_top(ctx, be, 0).await
            }
            Some(JsonValue::Array(items)) => self.legacy_batch(ctx, &map, &items, injected).await,
            other => {
                let got = read_legacy::describe_type(&other.unwrap_or(JsonValue::Null));
                Err(invalid("path", "type", format!("Error: read arg \"path\" must be string, string[], or object[] (got {got})")))
            }
        }
    }

    /// `executeBatchRead` over a `path` array. Region objects (`batchEntriesFromArgs` /
    /// `objectBatchEntry`) carry their own options and are merged and coalesced; a string, or an
    /// object met after a string, takes the call's.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn legacy_batch(&self, ctx: &ToolContext, map: &read_legacy::Obj, items: &[JsonValue], injected: bool) -> ToolOutcome {
        let object = matches!(items.first(), Some(JsonValue::Object(_)));
        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            entries.push(legacy_batch_entry(ctx, map, item, object, injected).await?);
        }
        let results = self.pipeline(ctx, entries, object, output_max_bytes(), true, 0).await?;
        if let Some(refused) = refused_partial(map.get("reject_partial"), &results) {
            return refused;
        }
        let meta = is_incomplete(&results).then(|| serde_json::json!({ "complete": false }));
        Ok(ToolOutput { parts: batch_parts(&results), meta, ..ToolOutput::default() })
    }

    /// `isWSL`, once: the environment, else the kernel's `/proc/version`.
    async fn settle_wsl(&self, ctx: &ToolContext) {
        if read_paths::wsl_known() {
            return;
        }
        let version = if cfg!(target_os = "linux") {
            match AbsPath::new("/proc/version") {
                Some(path) => match ctx.files.read(ctx.io.interactive, path, ReadRange::default()).await {
                    Ok(b) => Some(String::from_utf8_lossy(&b.bytes).into_owned()),
                    Err(_) => None,
                },
                None => None,
            }
        } else {
            None
        };
        read_paths::set_wsl(version.as_deref());
    }
    async fn pieces_inside_cwd(ctx: &ToolContext, pieces: &[String]) -> bool {
        let real = |path: std::path::PathBuf| async move {
            mixdog_workspace::lanes::run(ctx.io.interactive, &ctx.cancel, move || mixdog_workspace::pathguard::canonical(&path).ok()).await.ok().flatten()
        };
        let root = real(ctx.cwd.as_path().to_path_buf()).await;
        let mut inside = true;
        for piece in pieces {
            let piece = normalize_read_path(piece);
            let target = match (&root, piece.as_str()) {
                (_, "." | "..") | (None, _) => None,
                (Some(_), _) => match guarded_target(ctx, &piece).await {
                    Ok(Ok(abs)) => real(abs.as_path().to_path_buf()).await,
                    _ => None,
                },
            };
            inside &= match (&root, target) {
                (Some(root), Some(target)) => target != *root && mixdog_workspace::pathguard::is_within(root, &target),
                _ => false,
            };
        }
        inside
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn split_joined_path_scopes(&self, ctx: &ToolContext, map: &mut read_legacy::Obj) -> Result<(), ToolError> {
        const LIMIT: usize = 10;
        let refuse = |text: String| invalid("path", "joined", text);
        for key in ["path", "file_path"] {
            let Some(JsonValue::String(value)) = map.get(key) else { continue };
            let value = value.clone();
            let named = normalize_read_path(&value);
            if !value.trim().contains(|c: char| c == ',' || mixdog_js::is_js_space(c)) || !path_is_absent(ctx, &named).await? {
                continue;
            }
            let pieces: Vec<String> = value.split(|c: char| c == ',' || mixdog_js::is_js_space(c)).filter(|p| !p.is_empty()).map(str::to_owned).collect();
            if pieces.len() < 2 {
                continue;
            }
            let mut all_exist = true;
            for piece in &pieces {
                all_exist &= exists(ctx, &normalize_read_path(piece)).await?;
            }
            if !all_exist {
                continue;
            }
            if !Self::pieces_inside_cwd(ctx, &pieces).await {
                return Err(refuse(format!(
                    "Error: read arg \"{key}\" joins several paths in one string, and one is \".\", \"..\", a parent of the working directory or outside it, so it is not split automatically. To pass several paths, send an array (path[]), not a comma- or space-joined string."
                )));
            }
            if pieces.len() > LIMIT {
                return Err(refuse(format!(
                    "Error: read arg \"{key}\" joins {} paths in one string ({} given, max {LIMIT}); split or pass the parent directory.",
                    pieces.len(),
                    pieces.len()
                )));
            }
            map.insert(key.to_owned(), JsonValue::Array(pieces.into_iter().map(JsonValue::String).collect()));
        }
        Ok(())
    }
    /// `executeHeadTool` / `executeTailTool` / `executeWcTool` / `executeSummaryTool` /
    /// `executeHexTool` over a file read whole: the numbered text a mode answers with.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn glance_text(
        &self,
        ctx: &ToolContext,
        path: &str,
        mode: &str,
        n: Option<&JsonValue>,
        offset: Option<f64>,
        seen: &mut Option<Observed>,
    ) -> Result<String, ToolError> {
        let mut tries = 1;
        loop {
            if let Some(text) = self.glance_state(ctx, path, mode, n, offset, seen, tries == STATE_TRIES).await? {
                return Ok(text);
            }
            tries += 1;
        }
    }

    /// One try of [`Self::glance_text`]; `None` when the file changed under it, which the `last` one never answers.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn glance_state(
        &self,
        ctx: &ToolContext,
        path: &str,
        mode: &str,
        n: Option<&JsonValue>,
        offset: Option<f64>,
        seen: &mut Option<Observed>,
        last: bool,
    ) -> Result<Option<String>, ToolError> {
        let (abs, stat) = match resolve_stat(ctx, path).await? {
            Ok(pair) => pair,
            Err(refusal) => return Ok(Some(refusal)),
        };
        let shown = read_display_path(abs.as_path(), &ctx.cwd);
        let named = path.replace('\\', "/");
        let stat = match stat {
            Ok(s) => s,
            Err(err) if err.kind == FsErrorKind::NotFound || err.kind == FsErrorKind::NotADirectory => {
                // The summary reader words the missing path relative to the working directory.
                return Ok(Some(Self::glance_not_found(ctx, &abs, mode == "summary").await));
            }
            Err(err) => return Err(fs_failure(&err, &shown)),
        };
        match stat.kind {
            EntryKind::Dir => return Ok(Some("Error: EISDIR: illegal operation on a directory, read".to_owned())),
            EntryKind::Special => {
                return Ok(Some(format!("Error: cannot read special file (FIFO / character / block device / socket): {path}")));
            }
            _ => {}
        }
        let key_path = super::read_state::canonical_key(&fwd(abs.as_path()));
        let version = FileVersion::of(&stat);
        let mut observe = |meta: SnapshotMeta| {
            *seen = version.map(|v| Observed { path: key_path.clone(), version: v, meta });
        };
        if mode == "hex" {
            let count = read_legacy::mode_count(n, 256, 16, 8192) as u64;
            let from = offset.filter(|o| o.is_finite() && *o > 0.0).map_or(0, |o| o.trunc() as u64);
            let bytes = read_range(ctx, &abs, &shown, from, count).await?;
            observe(SnapshotMeta { ranges: Some(Vec::new()), ..SnapshotMeta::new("read_hex") });
            return Ok(Some(read_legacy::hex_text(&named, &bytes, from, stat.len)));
        }
        if stat.len > MAX_FILE_BYTES {
            return self.glance_large(ctx, (&abs, &shown, &named), mode, n, stat.len, &mut observe).await.map(Some);
        }
        let file = match whole_file(ctx, &abs, &stat, last).await? {
            Ok(Some(file)) => file,
            Ok(None) => return Ok(None),
            Err(err) => return Err(read_failure(&err, &abs, &shown)),
        };
        let content = match glance_content(&file.bytes, stat.len, &named) {
            Ok(content) => content,
            Err(refusal) => return Ok(Some(refusal)),
        };
        let streamed = stat.len > READ_STREAM_RANGE_MIN_BYTES;
        let window = |rows: (String, Option<read_legacy::Seen>), source: &str, observe: &mut (dyn FnMut(SnapshotMeta) + Send)| {
            if let Some(s) = rows.1 {
                let ranges = if s.whole { vec![LineRange::WHOLE] } else { vec![LineRange { start: s.start, end: Some(s.end) }] };
                observe(SnapshotMeta {
                    ranges: Some(ranges),
                    content_hash: s.whole.then(|| hash_text(&content)),
                    file_line_count: Some(s.total),
                    ..SnapshotMeta::new(source)
                });
            }
            rows.0
        };
        let mut text = match mode {
            "head" => window(
                read_legacy::head_rows(&content, read_legacy::mode_count(n, 20, 1, 2000) as usize),
                if streamed { "read_head_stream" } else { "read_head" },
                &mut observe,
            ),
            "tail" => window(
                read_legacy::tail_rows(&content, read_legacy::mode_count(n, 20, 1, 2000) as usize),
                if streamed { "read_tail_window" } else { "read_tail" },
                &mut observe,
            ),
            "count" => read_legacy::text_stats(&content, stat.len),
            _ => {
                observe(SnapshotMeta { ranges: Some(Vec::new()), ..SnapshotMeta::new("read_summary") });
                read_legacy::summary_text(&named, &content, stat.len, read_legacy::mode_count(n, 200, 1, 1000) as usize, &render_read_line)
            }
        };
        if file.state != State::Stat {
            *seen = None;
        }
        if file.state == State::Unknown {
            text.push_str(CHANGING_NOTE);
        }
        Ok(Some(text))
    }

    /// The glance modes over a file past the buffered cap (`read-mode-tool.mjs`, `read-streaming.mjs`):
    /// head reads from the front, tail from a window at the end, count and summary by passes over the
    /// file; none holds the file. A UTF-16 file is refused.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn glance_large(
        &self,
        ctx: &ToolContext,
        (abs, shown, named): (&AbsPath, &str, &str),
        mode: &str,
        n: Option<&JsonValue>,
        size: u64,
        observe: &mut (dyn FnMut(SnapshotMeta) + Send),
    ) -> Result<String, ToolError> {
        let head = read_range(ctx, abs, shown, 0, size.min(64 * 1024)).await?;
        if mode == "tail" {
            let requested = read_legacy::mode_count(n, 20, 1, i64::MAX) as u64;
            return self.large_tail(ctx, (abs, shown, named), size, requested, &head, output_max_bytes()).await;
        }
        let tail = if size > head.len() as u64 && size > 4096 { read_range(ctx, abs, shown, size - 4096, 4096).await? } else { Vec::new() };
        let utf16 = utf16_bom(&head).is_some();
        if !utf16 && (head.contains(&0) || tail.contains(&0)) {
            return Ok(format!("Error: file appears to be binary (contains null bytes): {named}"));
        }
        if utf16 {
            return Ok(format!("Error: UTF-16 file too large for this mode ({size} bytes exceeds {MAX_FILE_BYTES}-byte cap): {}", fwd(abs.as_path())));
        }
        match mode {
            "head" => Self::large_head(ctx, (abs, shown), size, read_legacy::mode_count(n, 20, 1, 2000) as usize, observe).await,
            "count" => Ok(format!("lines\t{}\twords\t-\tbytes\t{size}\t(words skipped: file > cap)", Self::count_file_lines(ctx, abs, shown, size).await?)),
            _ => {
                let limit = read_legacy::mode_count(n, 200, 1, 1000) as usize;
                let stats = format!("lines\t{}\twords\t-\tbytes\t{size}", Self::count_file_lines(ctx, abs, shown, size).await?);
                observe(SnapshotMeta { ranges: Some(Vec::new()), ..SnapshotMeta::new("read_summary") });
                let symbols = Self::file_symbols(ctx, (abs, shown), size, limit).await?;
                Ok(read_legacy::summary_render(named, &stats, symbols, limit))
            }
        }
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn count_file_lines(ctx: &ToolContext, abs: &AbsPath, shown: &str, size: u64) -> Result<u64, ToolError> {
        let (mut pos, mut lines, mut last) = (0_u64, 0_u64, None);
        while pos < size {
            let chunk = read_range(ctx, abs, shown, pos, HUGE_CHUNK).await?;
            if chunk.is_empty() {
                break;
            }
            pos += chunk.len() as u64;
            lines += chunk.iter().filter(|b| **b == b'\n').count() as u64;
            last = chunk.last().copied();
        }
        Ok(lines + u64::from(last.is_some_and(|b| b != b'\n')))
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn large_head(
        ctx: &ToolContext,
        (abs, shown): (&AbsPath, &str),
        size: u64,
        limit: usize,
        observe: &mut (dyn FnMut(SnapshotMeta) + Send),
    ) -> Result<String, ToolError> {
        let (mut reader, mut lines, mut pos) = (read_legacy::LineReader::default(), Vec::new(), 0_u64);
        while pos < size && lines.len() < limit {
            let chunk = read_range(ctx, abs, shown, pos, HUGE_CHUNK).await?;
            if chunk.is_empty() {
                break;
            }
            pos += chunk.len() as u64;
            reader.feed(&chunk, &mut lines, limit);
        }
        if lines.len() < limit {
            reader.finish(&mut lines);
        }
        let rendered = lines
            .iter()
            .enumerate()
            .map(|(i, l)| render_read_line(i as u64 + 1, if i == 0 { l.strip_prefix('\u{feff}').unwrap_or(l) } else { l }))
            .collect::<Vec<_>>()
            .join("\n");
        let out = read_legacy::cap_shell_output(&rendered);
        if out == rendered && !lines.is_empty() {
            observe(SnapshotMeta { ranges: Some(vec![LineRange { start: 1, end: Some(lines.len() as u64) }]), ..SnapshotMeta::new("read_head_stream") });
        }
        Ok(out)
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn file_symbols(ctx: &ToolContext, (abs, shown): (&AbsPath, &str), size: u64, limit: usize) -> Result<Vec<String>, ToolError> {
        let (mut reader, mut symbols, mut pos, mut line_no) = (read_legacy::LineReader::default(), Vec::new(), 0_u64, 0_u64);
        'file: while pos < size {
            let chunk = read_range(ctx, abs, shown, pos, HUGE_CHUNK).await?;
            if chunk.is_empty() {
                break;
            }
            pos += chunk.len() as u64;
            let mut lines = Vec::new();
            reader.feed(&chunk, &mut lines, usize::MAX);
            for line in lines {
                line_no += 1;
                let line = if line_no == 1 { line.strip_prefix('\u{feff}').unwrap_or(&line).to_owned() } else { line };
                if let Some(row) = read_legacy::symbol_row(line_no, &line, &render_read_line) {
                    symbols.push(row);
                    if symbols.len() >= limit {
                        break 'file;
                    }
                }
            }
        }
        if symbols.len() < limit {
            let mut last = Vec::new();
            reader.finish(&mut last);
            for line in last {
                if let Some(row) = read_legacy::symbol_row(line_no + 1, &line, &render_read_line) {
                    symbols.push(row);
                }
            }
        }
        Ok(symbols)
    }
    /// `openTextPathForReadMeta`'s missing-file message: the stat error, a near name, the siblings.
    async fn glance_not_found(ctx: &ToolContext, abs: &AbsPath, relative: bool) -> String {
        let cwd = fwd(ctx.cwd.as_path());
        // The summary reader normalizes the message a second time, against the working directory.
        let first = read_paths::redact(&fwd(abs.as_path()), None);
        let named = |p: &str| if relative { read_paths::redact(p, Some(&cwd)) } else { p.to_owned() };
        let at = if relative && (first.starts_with('/') || first.as_bytes().get(1) == Some(&b':')) { read_paths::redact(&first, Some(&cwd)) } else { first };
        let hint = match Self::similar_sibling(ctx, abs).await {
            Some(similar) => format!(" Did you mean \"{}\"?", named(&fwd(similar.as_path()))),
            None => String::new(),
        };
        let parent = match abs.as_path().parent() {
            Some(parent) => read_target(ctx, &fwd(parent)).await.ok().and_then(Result::ok),
            None => None,
        };
        let mut siblings: Vec<String> = match parent {
            Some(parent) => match ctx.files.list_dir(ctx.io.interactive, parent).await {
                Ok(entries) => entries
                    .iter()
                    .filter_map(|e| e.path.as_path().file_name().map(|n| n.to_string_lossy().into_owned()))
                    .filter(|n| !n.starts_with('.'))
                    .collect(),
                Err(_) => Vec::new(),
            },
            None => Vec::new(),
        };
        siblings.sort_by_key(|n| read_paths::dir_order_key(n));
        siblings.truncate(12);
        format!("Error: ENOENT: no such file or directory, stat '{at}'{hint} Siblings: [{}].", siblings.join(", "))
    }
}

/// The text a glance mode works over, or the refusal it answers with. A file of streaming size is decoded with U+FFFD
/// for its invalid bytes, as Node's streaming decoder does, and is not refused.
fn glance_content<'a>(bytes: &'a [u8], len: u64, named: &str) -> Result<Cow<'a, str>, String> {
    if utf16_bom(bytes).is_some() {
        return match decode_for_read(bytes) {
            ReadText::Text { text, .. } => Ok(Cow::Owned(text)),
            ReadText::Binary => unreachable!("UTF-16 BOM is always text"),
        };
    }
    match decode_non_utf16(bytes) {
        NonUtf16::Binary => Err(format!("Error: file appears to be binary (contains null bytes): {named}")),
        NonUtf16::Text { invalid_bytes, .. } if invalid_bytes > 0 && len <= READ_STREAM_RANGE_MIN_BYTES => {
            Err("Error: invalid UTF-8 in text file: The encoded data was not valid for encoding utf-8".to_owned())
        }
        NonUtf16::Text { text: Cow::Borrowed(text), .. } => Ok(Cow::Borrowed(text.strip_prefix('\u{feff}').unwrap_or(text))),
        NonUtf16::Text { text: Cow::Owned(mut text), .. } => {
            if text.starts_with('\u{feff}') {
                text.drain(..'\u{feff}'.len_utf8());
            }
            Ok(Cow::Owned(text))
        }
    }
}

/// A view line placed above a body while the answer is put together; the view is kept only if the answer delivers it.
struct PendingView {
    header: String,
    /// The view line and the body under it, as rendered and as the model reads them.
    texts: [String; 2],
    key: String,
    lines: Arc<super::view::Lines>,
    raw: super::view::Hash,
    rows: super::view::Shown,
}

tokio::task_local! {
    /// The view lines a read call's answer may carry, settled once that answer is final.
    static PENDING_VIEWS: std::cell::RefCell<Vec<PendingView>>;
}

/// A session's key in the read state: the call's thread id (Node's `sessionId`).
fn scope_of(ctx: &ToolContext) -> String {
    ctx.thread_id.to_string()
}

const GLOB_CAP_NOTE: &str = "[glob expansion capped at 10 files (newest first); narrow the pattern for the rest]";
const GLOB_PARTIAL_NOTE: &str = "[glob search incomplete; showing only the files found so far — narrow the pattern to finish]";

fn survey_notes(capped: bool, partial: bool) -> impl Iterator<Item = &'static str> {
    [partial.then_some(GLOB_PARTIAL_NOTE), capped.then_some(GLOB_CAP_NOTE)].into_iter().flatten()
}

/// The aggregate of a glob survey: the batch, then the cap note when more files matched.
fn survey_parts(results: &[Resolved], capped: bool, partial: bool) -> Vec<ToolPart> {
    if results.iter().any(|r| matches!(r.body, CBody::Rich { .. })) {
        let mut parts = render_rich(results);
        parts.extend(survey_notes(capped, partial).map(|note| ToolPart::Text(note.to_owned())));
        return parts;
    }
    let mut text = render_text(results);
    for note in survey_notes(capped, partial) {
        text.push('\n');
        text.push_str(note);
    }
    vec![ToolPart::Text(rows_for_model(&text))]
}

/// len bytes of a file from offset.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn read_range(ctx: &ToolContext, abs: &AbsPath, shown: &str, offset: u64, len: u64) -> Result<Vec<u8>, ToolError> {
    match guarded(ctx, "read", ctx.files.read(ctx.io.interactive, abs.clone(), ReadRange { offset, max_len: Some(len) })).await? {
        Ok(b) => Ok(b.bytes),
        Err(err) => Err(read_failure(&err, abs, shown)),
    }
}

/// A failed open or read of `abs` in Node's words: `Error: ${normalizeErrorMessage(err.message)}`
/// (read-single-tool.mjs `readBodyResult`, read-mode-tool.mjs `modeError`).
fn read_failure(err: &FsError, abs: &AbsPath, shown: &str) -> ToolError {
    let message = read_paths::normalize_error_message(&super::os_error::read_message(err, abs.as_path()), None);
    fs_failure_worded(err, shown, format!("Error: {message}"))
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn read_target(ctx: &ToolContext, raw: &str) -> Result<Result<AbsPath, String>, ToolError> {
    if url_as_path(raw) {
        return Ok(Err(URL_AS_PATH.to_owned()));
    }
    guarded_target(ctx, raw).await
}

/// `raw` resolved against the cwd once the spelling given, its resolution and every link on the way meet the read guards;
/// the refusal text otherwise. Every tool that opens a path it was handed passes through here before the OS sees it.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn guarded_target(ctx: &ToolContext, raw: &str) -> Result<Result<AbsPath, String>, ToolError> {
    super::common::admit(ctx, &ctx.cwd, raw, super::common::Access::Read).await
}

/// `Math.trunc(Number(tail))` of a legacy `path` call's `tail`: a number, or the text of one.
fn js_tail(v: &JsonValue) -> Option<u64> {
    let n = match v {
        JsonValue::Number(n) => n.as_f64()?,
        JsonValue::String(s) => mixdog_js::string_to_number(s),
        _ => return None,
    };
    n.is_finite().then(|| n.trunc().max(0.0) as u64)
}

/// Admit and stat `raw`; if the exact spelling is absent and non-ASCII, try NFC and NFD
/// alternatives through the same path guard before reporting `NotFound`.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn resolve_stat(ctx: &ToolContext, raw: &str) -> Result<Result<(AbsPath, Result<FileStat, FsError>), String>, ToolError> {
    use unicode_normalization::UnicodeNormalization;
    let abs = match read_target(ctx, raw).await? {
        Ok(abs) => abs,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let stat = guarded(ctx, "read", ctx.files.stat(ctx.io.interactive, abs.clone())).await?;
    if let Err(ref err) = stat
        && err.kind == FsErrorKind::NotFound
        && !raw.is_ascii()
    {
        let nfc: String = raw.nfc().collect();
        let nfd: String = raw.nfd().collect();
        for alt in [nfc, nfd] {
            if alt == raw {
                continue;
            }
            if let Ok(alt_abs) = read_target(ctx, &alt).await?
                && let Ok(alt_stat) = guarded(ctx, "read", ctx.files.stat(ctx.io.interactive, alt_abs.clone())).await?
            {
                return Ok(Ok((alt_abs, Ok(alt_stat))));
            }
        }
    }
    Ok(Ok((abs, stat)))
}

#[allow(clippy::result_large_err, reason = "preserve the filesystem-tool error contract")]
async fn exists(ctx: &ToolContext, raw: &str) -> Result<bool, ToolError> {
    if raw.trim().is_empty() {
        return Ok(false);
    }
    let Ok((_, stat)) = resolve_stat(ctx, raw).await? else { return Ok(false) };
    Ok(stat.is_ok())
}

#[allow(clippy::result_large_err, reason = "preserve the filesystem-tool error contract")]
async fn path_is_absent(ctx: &ToolContext, raw: &str) -> Result<bool, ToolError> {
    let Ok((_, stat)) = resolve_stat(ctx, raw).await? else { return Ok(false) };
    Ok(stat.is_err_and(|e| {
        matches!(e.kind, FsErrorKind::NotFound | FsErrorKind::NotADirectory)
            || (cfg!(windows) && matches!(e.kind, FsErrorKind::Io { os_code: Some(123 | 161 | 267) }))
    }))
}

#[allow(clippy::result_large_err, reason = "preserve the filesystem-tool error contract")]
async fn expand_glob(ctx: &ToolContext, raw: &str) -> Result<bool, ToolError> {
    let raw = normalize_read_path(raw);
    if !has_glob_magic(&raw) {
        return Ok(false);
    }
    path_is_absent(ctx, &raw).await
}

fn windows_colon_coordinate(path: &str) -> bool {
    cfg!(windows) && read_paths::has_unsafe_win32_component(path) && !read_paths::is_unc_path(path) && !read_paths::is_windows_device_path(path)
}

/// `resolveExistingPathLineCoordinate` / `normaliseReadLineWindowArgs`: `file.rs:12-20` names
/// `file.rs` and its lines (start, then the end when it is not before the start) when only
/// `file.rs` exists. An inverted range is refused.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn line_coordinate(ctx: &ToolContext, raw: &str) -> Result<Option<(String, u64, Option<u64>)>, ToolError> {
    static HASH: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static COLON: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let hash = HASH.get_or_init(|| regex::Regex::new(r"(?i)^(.+?)#L(\d+)(?:-L?(\d+))?(?:\b.*)?$").expect("a fixed pattern"));
    let colon = COLON.get_or_init(|| regex::Regex::new(r"^(.+):(\d+)(?:-(\d+))?(?::.*)?$").expect("a fixed pattern"));
    let text = raw.trim();
    let hash_match = hash.captures(text);
    let windows_colon = hash_match.is_none() && windows_colon_coordinate(text);
    // Windows treats extra colons as stream syntax, not as part of the file we can probe.
    static WIN_COLON: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let colon = if windows_colon { WIN_COLON.get_or_init(|| regex::Regex::new(r"^(.+):([0-9]+)(?:-([0-9]+))?$").expect("a fixed pattern")) } else { colon };
    let Some(m) = hash_match.or_else(|| colon.captures(text)) else { return Ok(None) };
    let positive = |s: &str| s.parse::<u64>().ok().filter(|n| *n > 0);
    let Some(line_no) = positive(&m[2]) else { return Ok(None) };
    if m[1].is_empty() || (!windows_colon && !path_is_absent(ctx, raw).await?) || !exists(ctx, &m[1]).await? {
        return Ok(None);
    }
    let end = m.get(3).and_then(|e| positive(e.as_str()));
    if let Some(end) = end.filter(|end| *end < line_no) {
        let text = format!("Error: inverted range in path \"{raw}\" — end ({end}) precedes start ({line_no}); use file:{end}-{line_no} or remove the range");
        return Err(invalid("file_path", "range", text));
    }
    Ok(Some((m[1].to_owned(), line_no, end)))
}

type Pipeline<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<Resolved>, ToolError>> + Send + 'a>>;
type PipelineInner<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<PipelineRun, ToolError>> + Send + 'a>>;
type RebudgetSurvey<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(CBody, Vec<Observed>), ToolError>> + Send + 'a>>;

struct ChildResult {
    body: CBody,
    seen: Option<Observed>,
    /// Snapshots from a nested glob survey awaiting Pass-3 recording after budgets settle.
    pending_records: Vec<Observed>,
    retained: RetainedChild,
}

/// The bytes a child's body takes in the batch budget; a rich body counts none.
fn rendered_len(body: &CBody) -> f64 {
    match body {
        CBody::Str(s) | CBody::Nested { text: s, .. } => s.len() as f64,
        CBody::Rich { .. } => 0.0,
    }
}

/// What the reads in `order` saw, in that order, for recording once their budgets settle.
fn unrecorded(order: &[usize], bodies: &[Option<ChildResult>]) -> Vec<Observed> {
    let mut pending = Vec::new();
    for child in order.iter().filter_map(|&at| bodies[at].as_ref()) {
        pending.extend(child.seen.iter().cloned());
        pending.extend(child.pending_records.iter().cloned());
    }
    pending
}

/// The reads whose rendering passed their share of `shares`, taken out of `bodies` with the smaller cap each is re-read
/// under; `caps` records that cap.
fn over_share(
    order: &[usize],
    rendered: &[f64],
    shares: &[f64],
    first_cap: usize,
    caps: &mut [usize],
    bodies: &mut [Option<ChildResult>],
) -> Vec<(usize, usize, ChildResult)> {
    let mut to_trim = Vec::new();
    for &at in order {
        if rendered[at] <= shares[at] {
            continue;
        }
        let share = (shares[at].max(256.0) as usize).min(first_cap);
        if share >= caps[at] {
            continue;
        }
        caps[at] = share;
        to_trim.push((at, share, bodies[at].take().expect("every read ran")));
    }
    to_trim
}

enum RetainedChild {
    /// Text or raw bytes already in memory; re-budgeting re-slices without touching disk.
    Read(RetainedRead),
    /// Output does not depend on `max_output` (error, glance mode, binary preview, empty path).
    Fixed,
    /// Nested single-file glob survey retained for in-memory re-budgeting.
    SurveyOne { inner: Box<RetainedChild>, old_cap: usize, defer: bool, path: String },
    /// Nested multi-file glob survey retained for in-memory re-budgeting.
    SurveyMany(Box<SurveyBudgetState>),
    /// Fallback (huge >10 MiB file, PDF/OOXML/notebook/image): re-run `child` if trimmed.
    Recompute,
}

struct SurveyBudgetState {
    slots: Vec<BEntry>,
    firsts: Vec<usize>,
    map: Vec<usize>,
    order: Vec<usize>,
    base: u64,
    capped: bool,
    partial: bool,
    cap: usize,
    defer: bool,
    bodies: Vec<Option<ChildResult>>,
    rendered: Vec<f64>,
    caps: Vec<usize>,
    retain_budget: RetainBudget,
}

struct PipelineRun {
    resolved: Vec<Resolved>,
    pending_records: Vec<Observed>,
    rebudget: Option<SurveyBudgetState>,
}

/// What a glob that names nothing real expands to.
#[allow(clippy::large_enum_variant, reason = "private survey retains its full BEntry by value; avoid a new per-read heap allocation solely for lint")]
enum Survey {
    /// Expanded files and any bounds on the selection.
    Many { results: Vec<Resolved>, capped: bool, partial: bool, pending_records: Vec<Observed>, rebudget: Option<SurveyBudgetState> },
    /// One file: Node's one-element `path` array is a plain string, so it is read alone.
    One(BEntry),
}

/// What a read makes of its request before any file is opened (`executeReadToolBody` after the
/// batch and survey shapes).
enum Plan {
    /// An answer that needs no file.
    Text(String),
    /// A glance mode over `path`.
    Glance { path: String, mode: String, n: Option<JsonValue>, offset: Option<f64> },
    /// A line window.
    Window(Entry),
}

impl ReadTool {
    /// One top-level file read: the answer, and what it taught the session.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn single(&self, ctx: &ToolContext, e: &Entry, pages: Option<&JsonValue>, mode: Mode) -> ToolOutcome {
        let body = self.read_one(ctx, e, pages, mode, None).await?;
        // An image read's empty, corrupt and over-cap answers are Node's `isError` results; in a
        // batch the same body marks only its own entry (`[error]`).
        if body.error || (body.rich && body.failed()) {
            let reason = body.first_text().to_owned();
            return Err(fail(ToolErrorCode::Failed { reason: reason.clone() }, reason));
        }
        self.record(ctx, body.observed.as_ref());
        let meta = body.incomplete.then(|| serde_json::json!({ "complete": false }));
        let mut parts = body.parts;
        if let (false, [ToolPart::Text(text)]) = (body.rich, parts.as_mut_slice())
            && let Some(tagged) = self.tagged(ctx, &e.path, text).await
        {
            *text = tagged;
        }
        Ok(ToolOutput { parts, meta, ..ToolOutput::default() })
    }

    fn record(&self, ctx: &ToolContext, seen: Option<&Observed>) {
        if let (Some(state), Some(seen)) = (&self.state, seen) {
            state.record(Some(&scope_of(ctx)), &seen.path, Some(seen.version), seen.meta.clone());
        }
    }

    /// The session's line views while the line-edit setting is on.
    fn views(&self) -> Option<&super::view::ViewStore> {
        self.state.as_deref().map(ReadState::views).filter(|views| views.enabled())
    }

    /// `body` under the `[path#TAG]` line of the view it shows of the file at `path`, in place of a view line it already
    /// carries; `None` when it shows no numbered line of a text file. The rows are checked against the file as it is
    /// now ([`whole_file`]), so a file changed after the rendering gets no tag. The session keeps the view only once the call's
    /// answer delivers these rows ([`Self::settle_views`]).
    async fn tagged(&self, ctx: &ToolContext, path: &str, body: &str) -> Option<String> {
        self.views()?;
        PENDING_VIEWS.try_with(|_| ()).ok()?;
        let body = body.split_once('\n').filter(|(first, _)| super::view::is_view_header(first)).map_or(body, |(_, rest)| rest);
        if is_error_text(body) || body.contains(CHANGING_NOTE) {
            return None;
        }
        let mut tries = 1;
        let (abs, file) = loop {
            let (abs, stat) = resolve_stat(ctx, &normalize_read_path(path)).await.ok()?.ok()?;
            let stat = stat.ok()?;
            if stat.len > super::view::MAX_VIEW_FILE_BYTES {
                return None;
            }
            if let Some(file) = whole_file(ctx, &abs, &stat, tries == STATE_TRIES).await.ok()?.ok()? {
                break (abs, file);
            }
            tries += 1;
        };
        if file.state == State::Unknown {
            return None;
        }
        let FileView { lines, raw, tag } = file.view()?;
        // What the views this answer waits on hold together stays within what the store may keep: past it a file gets no
        // view.
        let held: usize = PENDING_VIEWS.with(|views| views.borrow().iter().map(|view| view.lines.bytes()).sum());
        if lines.bytes() > super::view::MAX_TOTAL_BYTES.saturating_sub(held) {
            return None;
        }
        let rows = super::view::shown_by_rows(body, lines)?;
        let header = super::view::header(&read_display_path(abs.as_path(), &ctx.cwd), tag);
        let tagged = format!("{header}\n{body}");
        let pending = PendingView {
            header,
            texts: [tagged.clone(), rows_for_model(&tagged)],
            key: super::read_state::canonical_key(&fwd(abs.as_path())),
            lines: Arc::clone(lines),
            raw: *raw,
            rows,
        };
        PENDING_VIEWS.with(|views| views.borrow_mut().push(pending));
        Some(tagged)
    }

    /// Keeps the views whose line and rows `out` delivers as they were tagged, and drops every view line it keeps no view
    /// for: rows trimmed after tagging, an answer refused whole, a view the store cannot keep.
    fn settle_views(&self, ctx: &ToolContext, out: &mut ToolOutput, pending: &[PendingView]) {
        let Some(views) = self.views() else { return };
        let scope = scope_of(ctx);
        let delivered = |view: &PendingView| {
            out.parts.iter().any(|part| {
                let ToolPart::Text(text) = part else { return false };
                view.texts
                    .iter()
                    .any(|shown| text.match_indices(shown.as_str()).any(|(at, _)| matches!(text.as_bytes().get(at + shown.len()), None | Some(b'\n'))))
            })
        };
        let mut kept = std::collections::HashSet::new();
        for view in pending {
            if delivered(view)
                && let Some(tag) =
                    views.record(&scope, &view.key, Arc::clone(&view.lines), view.raw, &view.rows, super::view::Source::Read(ctx.options.response))
            {
                if let Some(response) = ctx.options.response {
                    views.note_delivery(&scope, &view.key, &tag, &view.rows, response, ctx.call_id.as_str());
                }
                kept.insert(view.header.as_str());
            }
        }
        let dropped: std::collections::HashSet<&str> = pending.iter().map(|view| view.header.as_str()).filter(|header| !kept.contains(header)).collect();
        for part in &mut out.parts {
            if let ToolPart::Text(text) = part
                && text.split('\n').any(|line| dropped.contains(line))
            {
                *text = text.split('\n').filter(|line| !dropped.contains(line)).collect::<Vec<_>>().join("\n");
            }
        }
        if !kept.is_empty() {
            compact_batch_views(&mut out.parts, &kept);
        }
    }

    /// `body` of the file at `path`, under its view line when it shows one.
    async fn tag_one(&self, ctx: &ToolContext, path: &str, body: CBody) -> CBody {
        match &body {
            CBody::Str(text) => self.tagged(ctx, path, text).await.map_or(body, CBody::Str),
            _ => body,
        }
    }

    /// The views of a batch's text entries, each over its own file.
    async fn tag_batch(&self, ctx: &ToolContext, slots: &[BEntry], firsts: &[usize], object: bool, resolved: &mut [Resolved]) {
        if self.views().is_none() {
            return;
        }
        for (i, r) in resolved.iter_mut().enumerate() {
            let CBody::Str(text) = &r.body else { continue };
            let source = if object { &slots[firsts[r.producer]] } else { &slots[i] };
            if let Some(tagged) = self.tagged(ctx, &source.path, text).await {
                r.body = CBody::Str(tagged);
            }
        }
    }

    /// The URL refusal, the window-beats-mode rule, a `path:line` coordinate, and the glance modes.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn plan(&self, ctx: &ToolContext, be: &BEntry) -> Result<Plan, ToolError> {
        if url_as_path(&be.path) {
            return Ok(Plan::Text(URL_AS_PATH.to_owned()));
        }
        let path = normalize_read_path(&be.path);
        if path.is_empty() {
            return Ok(Plan::Text("Error: path is required.".to_owned()));
        }
        let mut mode = be.mode.as_deref();
        // A window (or a path:line coordinate) beats a glance mode that would read from a file end.
        if (be.offset.is_some() || be.limit.is_some() || has_line_coordinate(&path)) && matches!(mode, Some("head" | "tail" | "summary")) {
            mode = None;
        }
        let coordinate = line_coordinate(ctx, &path).await?;
        let (mut offset, mut limit) = (be.offset, be.limit);
        if let Some((_, start, end)) = &coordinate
            && matches!(mode, None | Some("full"))
            && offset.is_none()
        {
            offset = Some((*start as f64 - 1.0).max(0.0));
            if limit.is_none() {
                limit = Some((end.unwrap_or(*start) as f64 - *start as f64 + 1.0).max(1.0));
            }
        }
        let injected = be.injected && coordinate.is_none();
        let path = coordinate.map_or(path, |c| c.0);
        if let Some(mode @ ("head" | "tail" | "count" | "summary" | "hex")) = mode {
            return Ok(Plan::Glance { path, mode: mode.to_owned(), n: be.n.clone(), offset });
        }
        let full = be.full == Some(true);
        Ok(Plan::Window(Entry {
            path,
            tail: be.tail,
            offset: match offset {
                Some(n) if n.is_finite() && n > 0.0 => n.trunc() as u64,
                _ => 0,
            },
            limit: limit_arg(limit, if full { u64::MAX } else { 2000 }),
            ranged: be.tail.is_some() || offset.is_some() || limit.is_some(),
            injected,
            full,
            base: 0,
        }))
    }

    /// One top-level read of `be`, or the survey of a glob that names no real file.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn run_top(&self, ctx: &ToolContext, be: BEntry, base: u64) -> ToolOutcome {
        if expand_glob(ctx, &be.path).await? {
            match self.survey(ctx, &be, base, SURVEY_BUDGET, true, false, None).await? {
                Some(Survey::Many { results, capped, partial, .. }) => {
                    let complete = !capped && !partial && !is_incomplete(&results);
                    return Ok(ToolOutput {
                        parts: survey_parts(&results, capped, partial),
                        meta: (!complete).then(|| serde_json::json!({ "complete": false })),
                        ..ToolOutput::default()
                    });
                }
                Some(Survey::One(one)) => {
                    let mode = Mode::Single { max_output: SURVEY_BUDGET, raw: false };
                    return self.run_plan(ctx, &one, base, mode).await;
                }
                None => {}
            }
        }
        let mode = Mode::Single { max_output: output_max_bytes(), raw: false };
        self.run_plan(ctx, &be, base, mode).await
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn run_plan(&self, ctx: &ToolContext, be: &BEntry, base: u64, mode: Mode) -> ToolOutcome {
        match self.plan(ctx, be).await? {
            // A refused path (none, a URL) is an `Error:` answer, a failed call to Node's caller.
            Plan::Text(text) => Err(fail(ToolErrorCode::Failed { reason: text.clone() }, text)),
            Plan::Glance { path, mode, n, offset } => {
                let mut seen = None;
                let text = self.glance_text(ctx, &path, &mode, n.as_ref(), offset, &mut seen).await?;
                self.record(ctx, seen.as_ref());
                let incomplete = text_incomplete(&text);
                let text = rows_for_model(&text);
                let text = self.tagged(ctx, &path, &text).await.unwrap_or(text);
                if incomplete { incomplete_text_output(text) } else { text_output(text) }
            }
            Plan::Window(mut e) => {
                e.base = base;
                self.single(ctx, &e, be.pages.as_ref(), mode).await
            }
        }
    }

    /// `readGlobSurvey`: a magic path that names nothing becomes the batch of its newest matches,
    /// each read as the call asked (its mode, `n`, `full` and offset; the limit tightened).
    /// `None` when it matches nothing, so the raw pattern gets the single-read answer.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn survey(
        &self,
        ctx: &ToolContext,
        be: &BEntry,
        base: u64,
        cap: usize,
        record: bool,
        defer: bool,
        retain: Option<RetainBudget>,
    ) -> Result<Option<Survey>, ToolError> {
        let (root, pattern) = split_glob(&normalize_read_path(&be.path));
        let root = match read_target(ctx, &root).await? {
            Ok(root) => root,
            Err(text) => return Err(fail(ToolErrorCode::Failed { reason: text.clone() }, text)),
        };
        let (files, total, complete, inventory_capped, _, _) = glob_files(ctx, &root, &[pattern], false, None, GLOB_SURVEY_FILES).await?;
        let partial = !complete || inventory_capped;
        if files.is_empty() {
            return Ok(partial.then(|| Survey::Many { results: Vec::new(), capped: false, partial, pending_records: Vec::new(), rebudget: None }));
        }
        let capped = total > GLOB_SURVEY_FILES;
        let limit = match be.limit {
            Some(l) if l.is_finite() && l > 0.0 => l.trunc().min(GLOB_SURVEY_LINES as f64),
            _ => GLOB_SURVEY_LINES as f64,
        };
        let mut entries: Vec<BEntry> = files
            .into_iter()
            .map(|p| BEntry {
                path: fwd(p.as_path()),
                mode: be.mode.clone(),
                n: be.n.clone(),
                offset: be.offset,
                limit: Some(limit),
                full: be.full,
                tail: be.tail,
                pages: be.pages.clone(),
                // The survey's own limit is no window the caller named (B-1).
                injected: be.injected || (be.offset.is_none() && be.limit.is_none()),
                ..BEntry::default()
            })
            .collect();
        if entries.len() == 1 && !partial {
            return Ok(Some(Survey::One(entries.remove(0))));
        }
        let mut run = self.pipeline_inner(ctx, entries, false, cap, record, base, retain, capped, partial, defer).await?;
        let pending_records = if defer { Vec::new() } else { std::mem::take(&mut run.pending_records) };
        Ok(Some(Survey::Many { results: run.resolved, capped, partial, pending_records, rebudget: run.rebudget }))
    }

    #[allow(clippy::too_many_arguments)]
    fn pipeline<'a>(&'a self, ctx: &'a ToolContext, entries: Vec<BEntry>, object: bool, cap: usize, record: bool, base: u64) -> Pipeline<'a> {
        Box::pin(async move { Ok(self.pipeline_inner(ctx, entries, object, cap, record, base, None, false, false, false).await?.resolved) })
    }

    #[allow(clippy::too_many_arguments)]
    fn pipeline_inner<'a>(
        &'a self,
        ctx: &'a ToolContext,
        entries: Vec<BEntry>,
        object: bool,
        cap: usize,
        record: bool,
        base: u64,
        retain_budget: Option<RetainBudget>,
        survey_capped: bool,
        survey_partial: bool,
        survey_defer: bool,
    ) -> PipelineInner<'a> {
        Box::pin(async move {
            use futures::stream::StreamExt;

            let key = |p: &str| canonical_path_key(&ctx.cwd, p);
            let (slots, firsts, map): (Vec<BEntry>, Vec<usize>, Vec<usize>) = if object {
                let slots = coalesce_object(merge_overlapping(entries, &key), &key);
                let (firsts, map) = dedupe(&slots, &key);
                (slots, firsts, map)
            } else {
                let (firsts, map) = primary_reads(&entries, &key);
                (entries, firsts, map)
            };
            // The budget is split over all the disk reads first; they then run in path, then
            // window, order.
            let header_paths: Vec<&str> =
                if object { firsts.iter().map(|i| slots[*i].path.as_str()).collect() } else { slots.iter().map(|s| s.path.as_str()).collect() };
            let total = body_budget(&header_paths, cap);
            let window_offset = |s: &BEntry| if s.is_full_mode() { s.line_window().0 } else { 0 };
            let mut order: Vec<usize> = (0..firsts.len()).collect();
            order.sort_by(|a, b| {
                let (x, y) = (&slots[firsts[*a]], &slots[firsts[*b]]);
                x.path.cmp(&y.path).then(window_offset(x).cmp(&window_offset(y))).then(a.cmp(b))
            });
            let mut bodies: Vec<Option<ChildResult>> = (0..firsts.len()).map(|_| None).collect();
            let mut rendered = vec![0.0_f64; firsts.len()];
            let first_cap = output_max_bytes().min(total as usize).max(256);
            let mut caps = vec![first_cap; firsts.len()];
            let pass_budget = retain_budget.clone().or_else(|| (firsts.len() > 1).then(RetainBudget::new));
            // Nothing is recorded while the budgets are still being settled: a read's snapshot must come from the
            // rendering that is delivered, so a smaller second rendering never leaves the first one's claim behind.
            {
                let mut stream = futures::stream::iter(order.iter().copied())
                    .map(|at| {
                        let slot = &slots[firsts[at]];
                        let budget = pass_budget.clone();
                        async move {
                            if slot.path.is_empty() {
                                return Ok((
                                    at,
                                    ChildResult {
                                        body: CBody::Str("Error: path is required.".to_owned()),
                                        seen: None,
                                        pending_records: Vec::new(),
                                        retained: RetainedChild::Fixed,
                                    },
                                ));
                            }
                            // An object batch holds what its reads saw until the windows are cut back out.
                            let child = self.child(ctx, &slot.child(), base, first_cap, object, false, budget).await?;
                            Ok::<_, ToolError>((at, child))
                        }
                    })
                    .buffered(BATCH_READ_CONCURRENCY);
                while let Some(item) = stream.next().await {
                    let (at, child) = item?;
                    rendered[at] = rendered_len(&child.body);
                    bodies[at] = Some(child);
                }
            }
            // The files an object batch names without a range share one read's budget, whatever ranges stand beside them.
            let open: Vec<usize> = (0..firsts.len()).filter(|at| object && slots.iter().zip(&map).all(|(slot, read)| read != at || slot.unranged())).collect();
            let open_paths: Vec<&str> = open.iter().map(|&at| slots[firsts[at]].path.as_str()).collect();
            let open_needs: Vec<f64> = open.iter().map(|&at| rendered[at]).collect();
            let mut needs = rendered.clone();
            for (&at, share) in open.iter().zip(allocate_budgets(&open_needs, body_budget(&open_paths, output_max_bytes()))) {
                needs[at] = share;
            }
            let shares = allocate_budgets(&needs, total);
            {
                let to_trim = over_share(&order, &rendered, &shares, first_cap, &mut caps, &mut bodies);
                let mut stream = futures::stream::iter(to_trim)
                    .map(|(at, share, prev)| {
                        let slot = &slots[firsts[at]];
                        let budget = retain_budget.clone();
                        async move {
                            let updated = self.rebudget_child(ctx, slot, base, share, object, prev, budget).await?;
                            Ok::<_, ToolError>((at, updated))
                        }
                    })
                    .buffered(BATCH_READ_CONCURRENCY);
                while let Some(item) = stream.next().await {
                    let (at, updated) = item?;
                    bodies[at] = Some(updated);
                }
            }
            let mut pending_records = Vec::new();
            if !object {
                if record {
                    for &at in &order {
                        if let Some(child) = &bodies[at] {
                            self.record(ctx, child.seen.as_ref());
                            for obs in &child.pending_records {
                                self.record(ctx, Some(obs));
                            }
                        }
                    }
                } else {
                    pending_records = unrecorded(&order, &bodies);
                }
            }
            let mut resolved = resolve_slots(ctx, &slots, &firsts, &map, &bodies, object, base);
            if object && record {
                self.publish_batch(ctx, &resolved, &bodies);
            }
            // A survey nested in an object batch drops what its reads saw, so it shows no view either.
            if !survey_defer {
                self.tag_batch(ctx, &slots, &firsts, object, &mut resolved).await;
            }
            let rebudget = retain_budget.map(|retain_budget| SurveyBudgetState {
                slots,
                firsts,
                map,
                order,
                base,
                capped: survey_capped,
                partial: survey_partial,
                cap,
                defer: survey_defer,
                bodies,
                rendered,
                caps,
                retain_budget,
            });
            Ok(PipelineRun { resolved, pending_records, rebudget })
        })
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn rebudget_child(
        &self,
        ctx: &ToolContext,
        slot: &BEntry,
        base: u64,
        share: usize,
        object: bool,
        prev: ChildResult,
        retain_budget: Option<RetainBudget>,
    ) -> Result<ChildResult, ToolError> {
        let ChildResult { body, seen, pending_records, retained } = prev;
        match retained {
            RetainedChild::Fixed => Ok(ChildResult { body, seen, pending_records, retained: RetainedChild::Fixed }),
            RetainedChild::Read(retained) => {
                let (body, seen, next_retained) = self.rerender_retained(ctx, retained, Mode::Child { max_output: share }, retain_budget).await?;
                Ok(ChildResult { body, seen, pending_records: Vec::new(), retained: next_retained })
            }
            RetainedChild::SurveyOne { inner, old_cap, defer, path } => {
                let new_cap = share.min(SURVEY_BUDGET);
                if new_cap >= old_cap {
                    return Ok(ChildResult { body, seen, pending_records, retained: RetainedChild::SurveyOne { inner, old_cap, defer, path } });
                }
                match *inner {
                    RetainedChild::Fixed => Ok(ChildResult {
                        body,
                        seen,
                        pending_records,
                        retained: RetainedChild::SurveyOne { inner: Box::new(RetainedChild::Fixed), old_cap: new_cap, defer, path },
                    }),
                    RetainedChild::Read(retained) => {
                        let mode = Mode::Single { max_output: new_cap, raw: true };
                        let (body, seen, next_inner) = self.rerender_retained(ctx, retained, mode, retain_budget).await?;
                        let pending_records = if defer { Vec::new() } else { seen.into_iter().collect() };
                        let body = if defer { body } else { self.tag_one(ctx, &path, body).await };
                        Ok(ChildResult {
                            body,
                            seen: None,
                            pending_records,
                            retained: RetainedChild::SurveyOne { inner: Box::new(next_inner), old_cap: new_cap, defer, path },
                        })
                    }
                    _ => self.child(ctx, &slot.child(), base, share, object, false, retain_budget).await,
                }
            }
            RetainedChild::SurveyMany(mut state) => {
                let new_cap = share.min(SURVEY_BUDGET);
                if new_cap >= state.cap {
                    return Ok(ChildResult { body, seen, pending_records, retained: RetainedChild::SurveyMany(state) });
                }
                let (body, pending_records) = self.rebudget_survey(ctx, &mut state, new_cap, retain_budget.is_some()).await?;
                let retained = if retain_budget.is_some() { RetainedChild::SurveyMany(state) } else { RetainedChild::Recompute };
                Ok(ChildResult { body, seen: None, pending_records, retained })
            }
            RetainedChild::Recompute => self.child(ctx, &slot.child(), base, share, object, false, retain_budget).await,
        }
    }

    fn rebudget_survey<'a>(&'a self, ctx: &'a ToolContext, state: &'a mut SurveyBudgetState, new_cap: usize, keep_retained: bool) -> RebudgetSurvey<'a> {
        Box::pin(async move {
            use futures::stream::StreamExt;

            let SurveyBudgetState { slots, firsts, map, order, base, capped, partial, cap, defer, bodies, rendered, caps, retain_budget } = state;
            *cap = new_cap;
            let header_paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
            let total = body_budget(&header_paths, new_cap);
            let first_cap = output_max_bytes().min(total as usize).max(256);
            if rendered.iter().sum::<f64>() > total {
                let shares = allocate_budgets(rendered, total);
                let to_trim = over_share(order, rendered, &shares, first_cap, caps, bodies);
                let slots_ref: &[BEntry] = slots;
                let firsts_ref: &[usize] = firsts;
                let base_val = *base;
                let mut stream = futures::stream::iter(to_trim)
                    .map(|(at, share, prev)| {
                        let slot = &slots_ref[firsts_ref[at]];
                        let budget = keep_retained.then(|| retain_budget.clone());
                        async move {
                            let updated = self.rebudget_child(ctx, slot, base_val, share, false, prev, budget).await?;
                            Ok::<_, ToolError>((at, updated))
                        }
                    })
                    .buffered(BATCH_READ_CONCURRENCY);
                while let Some(item) = stream.next().await {
                    let (at, updated) = item?;
                    rendered[at] = rendered_len(&updated.body);
                    bodies[at] = Some(updated);
                }
            }
            let pending_records = if *defer { Vec::new() } else { unrecorded(order, bodies) };
            let mut results = resolve_slots(ctx, slots, firsts, map, bodies, false, *base);
            if !*defer {
                self.tag_batch(ctx, slots, firsts, false, &mut results).await;
            }
            let body = format_survey_many(&results, *capped, *partial);
            Ok((body, pending_records))
        })
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn rerender_retained(
        &self,
        ctx: &ToolContext,
        retained: RetainedRead,
        mode: Mode,
        retain: Option<RetainBudget>,
    ) -> Result<(CBody, Option<Observed>, RetainedChild), ToolError> {
        let output_max = output_max_bytes();
        match retained {
            RetainedRead::Fixed => unreachable!("Fixed handled before rerender_retained"),
            RetainedRead::Decoded(d) => {
                let text = d.text.clone();
                let entry = d.entry.clone();
                let (invalid_bytes, file_len) = (d.invalid_bytes, d.file_len);
                let (numbered, meta) =
                    guarded(ctx, "read", on_interactive(ctx, move || render_text_window(text.as_str(), invalid_bytes, &entry, file_len, mode, output_max)))
                        .await??;
                if let (Some(state), Some(v), Some(hash), true, false) = (&self.state, d.version, d.bytes_hash.as_ref(), d.cacheable, d.was_tail) {
                    let key = read_cache_key(&d.key_path, &v, &d.entry, mode);
                    state.cache_set(&key, numbered.clone(), &[d.key_path.as_str()], Some(meta.clone()), hash.clone());
                }
                let seen = d.version.map(|v| Observed { path: d.key_path.clone(), version: v, meta });
                let next = if retain.is_some() { RetainedChild::Read(RetainedRead::Decoded(d)) } else { RetainedChild::Recompute };
                Ok((CBody::Str(numbered), seen, next))
            }
            RetainedRead::Utf16(u) => {
                let prefix = Arc::clone(&u.prefix);
                let entry = u.entry.clone();
                let full_content_hash = u.full_content_hash.clone();
                let (invalid_bytes, file_len) = (u.invalid_bytes, u.file_len);
                let (numbered, meta) = guarded(
                    ctx,
                    "read",
                    on_interactive(ctx, move || render_utf16_prefix(&prefix, invalid_bytes, full_content_hash.as_deref(), &entry, file_len, mode)),
                )
                .await??;
                if let (Some(state), Some(v), Some(hash), true, false) = (&self.state, u.version, u.bytes_hash.as_ref(), u.cacheable, u.was_tail) {
                    let key = read_cache_key(&u.key_path, &v, &u.entry, mode);
                    state.cache_set(&key, numbered.clone(), &[u.key_path.as_str()], Some(meta.clone()), hash.clone());
                }
                let seen = u.version.map(|v| Observed { path: u.key_path.clone(), version: v, meta });
                let next = if retain.is_some() { RetainedChild::Read(RetainedRead::Utf16(u)) } else { RetainedChild::Recompute };
                Ok((CBody::Str(numbered), seen, next))
            }
            RetainedRead::CachedBytes(cb) => {
                let CachedBytesRead { file, entry, shown, file_len, version, key_path, cacheable, _alloc } = *cb;
                // Release raw-byte reservation before reserving decoded text so peak accounting is not double-counted.
                drop(_alloc);
                let cache_key = version.filter(|_| entry.tail.is_none()).map(|v| read_cache_key(&key_path, &v, &entry, mode));
                let need_hash = self.state.is_some() && cache_key.is_some() && cacheable;
                let key_path_for_job = key_path.clone();
                let decoded = guarded(
                    ctx,
                    "read",
                    on_interactive(ctx, move || {
                        decode_and_render_bytes(file, entry, shown, file_len, version, key_path_for_job, cacheable, mode, output_max, need_hash, retain)
                    }),
                )
                .await??;
                let observe = |meta: SnapshotMeta| version.map(|v| Observed { path: key_path.clone(), version: v, meta });
                let cache = |out: &str, meta: &SnapshotMeta, bytes_hash: Option<String>| {
                    if let (Some(state), Some(key), Some(hash), true) = (&self.state, &cache_key, bytes_hash, cacheable) {
                        state.cache_set(key, out.to_owned(), &[key_path.as_str()], Some(meta.clone()), hash);
                    }
                };
                match decoded {
                    DecodedOutcome::Binary { out, meta, bytes_hash } => {
                        cache(&out, &meta, bytes_hash);
                        Ok((CBody::Str(out), observe(meta), RetainedChild::Fixed))
                    }
                    DecodedOutcome::Text { numbered, meta, bytes_hash, retained, .. } => {
                        cache(&numbered, &meta, bytes_hash);
                        let next = match retained {
                            Some(RetainedRead::Fixed) => RetainedChild::Fixed,
                            Some(other) => RetainedChild::Read(other),
                            None => RetainedChild::Recompute,
                        };
                        Ok((CBody::Str(numbered), observe(meta), next))
                    }
                }
            }
        }
    }

    /// `runBatchReadSnapshotPublication`: an object batch records, per file, the lines its callers
    /// were actually given; a read that gave no lines records what it saw by itself.
    fn publish_batch(&self, ctx: &ToolContext, resolved: &[Resolved], bodies: &[Option<ChildResult>]) {
        let mut corrections: Vec<(String, Vec<LineRange>)> = Vec::new();
        for r in resolved {
            let CBody::Str(text) = &r.body else { continue };
            if r.mode != "full" || is_error_text(text) {
                continue;
            }
            let Some(Some(seen)) = bodies[r.producer].as_ref().map(|c| &c.seen) else { continue };
            let complete = seen.meta.ranges.clone().unwrap_or_else(|| vec![LineRange::WHOLE]);
            let given = intersect_ranges(&rendered_ranges(text), &complete);
            if given.is_empty() {
                continue;
            }
            match corrections.iter_mut().find(|(p, _)| *p == seen.path) {
                Some((_, ranges)) => ranges.extend(given),
                None => corrections.push((seen.path.clone(), given)),
            }
        }
        for (path, ranges) in &corrections {
            let producers: Vec<&Observed> = bodies
                .iter()
                .flatten()
                .filter_map(|c| c.seen.as_ref().filter(|s| s.path == *path && matches!(&c.body, CBody::Str(t) if !rendered_ranges(t).is_empty())))
                .collect();
            let Some(first) = producers.first() else { continue };
            if producers.iter().all(|s| same_version(&s.version, &first.version)) {
                let meta = SnapshotMeta { ranges: Some(merge_ranges(ranges)), replace_existing: true, ..SnapshotMeta::new("read_batch_sliced") };
                if let Some(state) = &self.state {
                    state.record(Some(&scope_of(ctx)), path, Some(first.version), meta);
                }
            }
        }
        for child in bodies.iter().flatten() {
            let rows = matches!(&child.body, CBody::Str(t) if !rendered_ranges(t).is_empty());
            let error = matches!(&child.body, CBody::Str(t) if is_error_text(t)) || matches!(&child.body, CBody::Rich { failed: true, .. });
            if rows || error {
                continue;
            }
            if let Some(seen) = child.seen.as_ref().filter(|s| corrections.iter().all(|(p, _)| *p != s.path)) {
                self.record(ctx, Some(seen));
            }
        }
    }

    /// One batch entry through the child `read`: a failure is pasted into the aggregate as that
    /// entry's text, never aborting the batch. `defer` is an object batch, which records later.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn child(
        &self,
        ctx: &ToolContext,
        be: &BEntry,
        base: u64,
        max_output: usize,
        defer: bool,
        record: bool,
        retain: Option<RetainBudget>,
    ) -> Result<ChildResult, ToolError> {
        if expand_glob(ctx, &be.path).await? {
            // What a nested glob's reads saw is dropped by an object batch, as Node's is.
            match self.survey(ctx, be, base, max_output.min(SURVEY_BUDGET), record && !defer, defer, retain.clone()).await? {
                Some(Survey::Many { results, capped, partial, pending_records, rebudget }) => {
                    let body = format_survey_many(&results, capped, partial);
                    let retained = rebudget.map_or(RetainedChild::Recompute, |s| RetainedChild::SurveyMany(Box::new(s)));
                    return Ok(ChildResult { body, seen: None, pending_records, retained });
                }
                Some(Survey::One(one)) => {
                    let eff_cap = max_output.min(SURVEY_BUDGET);
                    let mode = Mode::Single { max_output: eff_cap, raw: true };
                    let child = self.child_plan(ctx, &one, base, mode, retain).await?;
                    let pending_records = if defer {
                        Vec::new()
                    } else if record {
                        self.record(ctx, child.seen.as_ref());
                        Vec::new()
                    } else {
                        child.seen.into_iter().collect()
                    };
                    let body = if defer { child.body } else { self.tag_one(ctx, &one.path, child.body).await };
                    return Ok(ChildResult {
                        body,
                        seen: None,
                        pending_records,
                        retained: RetainedChild::SurveyOne { inner: Box::new(child.retained), old_cap: eff_cap, defer, path: one.path.clone() },
                    });
                }
                None => {}
            }
        }
        self.child_plan(ctx, be, base, Mode::Child { max_output }, retain).await
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn child_plan(&self, ctx: &ToolContext, be: &BEntry, base: u64, mode: Mode, retain: Option<RetainBudget>) -> Result<ChildResult, ToolError> {
        let pasted = |err: ToolError| match err.code {
            ToolErrorCode::Cancelled | ToolErrorCode::DeadlineExceeded { .. } => Err(err),
            _ => Ok(ChildResult { body: CBody::Str(err.message_for_model), seen: None, pending_records: Vec::new(), retained: RetainedChild::Fixed }),
        };
        let planned = match self.plan(ctx, be).await {
            Ok(planned) => planned,
            Err(err) => return pasted(err),
        };
        match planned {
            Plan::Text(text) => Ok(ChildResult { body: CBody::Str(text), seen: None, pending_records: Vec::new(), retained: RetainedChild::Fixed }),
            Plan::Glance { path, mode: glance, n, offset } => {
                // A glance mode records what it showed itself, in a batch as alone.
                let mut seen = None;
                let outcome = self.glance_text(ctx, &path, &glance, n.as_ref(), offset, &mut seen).await;
                self.record(ctx, seen.as_ref());
                match outcome {
                    Ok(text) => Ok(ChildResult { body: CBody::Str(text), seen: None, pending_records: Vec::new(), retained: RetainedChild::Fixed }),
                    Err(err) => pasted(err),
                }
            }
            Plan::Window(mut e) => {
                e.base = base;
                self.child_read(ctx, &e, be.pages.as_ref(), mode, retain).await
            }
        }
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn child_read(
        &self,
        ctx: &ToolContext,
        e: &Entry,
        pages: Option<&JsonValue>,
        mode: Mode,
        retain: Option<RetainBudget>,
    ) -> Result<ChildResult, ToolError> {
        match self.read_one(ctx, e, pages, mode, retain).await {
            Ok(body) => {
                let plain = body.parts.len() == 1 && matches!(body.parts[0], ToolPart::Text(_));
                let seen = body.observed.clone();
                let rich = body.rich || !plain;
                let cbody = if rich {
                    let failed = body.failed();
                    CBody::Rich { parts: body.parts, failed, incomplete: false }
                } else {
                    CBody::Str(body.first_text().to_owned())
                };
                let retained = match body.retained {
                    Some(RetainedRead::Fixed) => RetainedChild::Fixed,
                    Some(other) => RetainedChild::Read(other),
                    None => RetainedChild::Recompute,
                };
                Ok(ChildResult { body: cbody, seen, pending_records: Vec::new(), retained })
            }
            Err(err) if matches!(err.code, ToolErrorCode::Cancelled | ToolErrorCode::DeadlineExceeded { .. }) => Err(err),
            Err(err) => Ok(ChildResult { body: CBody::Str(err.message_for_model), seen: None, pending_records: Vec::new(), retained: RetainedChild::Fixed }),
        }
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn read_one(&self, ctx: &ToolContext, e: &Entry, pages: Option<&JsonValue>, mode: Mode, retain: Option<RetainBudget>) -> Result<Body, ToolError> {
        let mut tries = 1;
        loop {
            if let Some(body) = self.read_state(ctx, e, pages, mode, retain.clone(), tries == STATE_TRIES).await? {
                return Ok(body);
            }
            tries += 1;
        }
    }

    /// One try of [`Self::read_one`], from its own stat on; `None` when the file changed under it, which the `last` one
    /// never answers.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn read_state(
        &self,
        ctx: &ToolContext,
        e: &Entry,
        pages: Option<&JsonValue>,
        mode: Mode,
        retain: Option<RetainBudget>,
        last: bool,
    ) -> Result<Option<Body>, ToolError> {
        let raw = e.path.trim();
        let (abs, stat) = match resolve_stat(ctx, raw).await? {
            Ok(pair) => pair,
            Err(refusal) => return Ok(Some(Body { retained: Some(RetainedRead::Fixed), ..Body::text(refusal) })),
        };
        let shown = read_display_path(abs.as_path(), &ctx.cwd);
        let stat = match stat {
            Ok(s) => s,
            Err(err) if err.kind == FsErrorKind::NotFound || err.kind == FsErrorKind::NotADirectory => {
                return Ok(Some(Body { retained: Some(RetainedRead::Fixed), ..Body::text(Self::not_found(ctx, raw, &abs).await) }));
            }
            // Windows refuses a wildcard in a name as an invalid name, where Node's stat says ENOENT.
            Err(err) if has_glob_magic(raw) && matches!(err.kind, FsErrorKind::Io { .. }) => {
                return Ok(Some(Body { retained: Some(RetainedRead::Fixed), ..Body::text(Self::not_found(ctx, raw, &abs).await) }));
            }
            Err(err) => return Err(fs_failure(&err, &shown)),
        };
        match stat.kind {
            // Not a navigation miss to Node's caller: a failed call; in a batch its own `[error]`.
            EntryKind::Dir => {
                return Ok(Some(Body { error: true, retained: Some(RetainedRead::Fixed), ..Body::text(self.directory_error(ctx, &abs, raw).await) }));
            }
            EntryKind::Special => {
                return Ok(Some(Body {
                    retained: Some(RetainedRead::Fixed),
                    ..Body::text(format!("Error: cannot read special file (FIFO / character / block device / socket): {shown}"))
                }));
            }
            _ => {}
        }
        // A notebook goes to Node's extractor ahead of every cache (`readMediaFile`).
        if is_notebook(&stat, raw) {
            return self.notebook(ctx, e, &abs, stat.len, matches!(mode, Mode::Child { .. })).await.map(Some);
        }
        let key_path = super::read_state::canonical_key(&fwd(abs.as_path()));
        let version = FileVersion::of(&stat);
        let cacheable = stat.len <= CACHEABLE_BYTES;
        // An extensionless attachment may be a document or image. Reuse the same signature read.
        let (signature, image) = self.image_or_signature(ctx, &abs, &stat, raw, &shown).await?;
        if let Some(image) = image {
            return Ok(Some(image));
        }
        if let Some(document) = document_kind(&signature, raw) {
            let prefix = if signature.is_empty() {
                // Check the open via the same file service as a normal read, without fetching the document body.
                read_range(ctx, &abs, &shown, 0, if matches!(document, Document::Pdf) { 5 } else { 1 }).await?
            } else {
                signature
            };
            return self.document(ctx, &abs, &stat, document, &prefix, pages, mode).await.map(Some);
        }
        if stat.len > MAX_FILE_BYTES {
            // A document goes to its extractor whatever its size (`readMediaFile` comes before the size cap); the head of a
            // file with no extension tells whether it is a PDF.
            let head = read_range(ctx, &abs, &shown, 0, stat.len.min(64 * 1024)).await?;
            return match document_kind(&head, raw) {
                Some(document) => self.document(ctx, &abs, &stat, document, &head, pages, mode).await.map(Some),
                None if e.tail.is_some() => {
                    let tail = e.tail.expect("tail branch");
                    self.large_tail(ctx, (&abs, &shown, raw), stat.len, tail, &head, mode.max_output()).await.map(|text| Some(Body::text(text)))
                }
                None => self.read_huge(ctx, e, &abs, &shown, (&stat, version), (mode, last), head).await,
            };
        }
        // A file small enough for a view is read whole for its tag anyway.
        if !last
            && stat.len > super::view::MAX_VIEW_FILE_BYTES
            && e.ranged
            && !e.full
            && let Some(version) = settled(&stat)
            && let Some(total) = self.lines.lines(&key_path, &version)
        {
            return self.indexed_window(ctx, e, (&abs, &shown, &key_path), (&stat, version, total), mode).await;
        }
        let file = match whole_file(ctx, &abs, &stat, last).await? {
            Ok(Some(file)) => file,
            Ok(None) => return Ok(None),
            Err(err) => return Err(read_failure(&err, &abs, &shown)),
        };
        // Bytes of another state than the stat's are not kept, or told as read, under its version.
        let version = version.filter(|_| file.state == State::Stat);
        let cache_key = version.filter(|_| e.tail.is_none()).map(|v| read_cache_key(&key_path, &v, e, mode));
        // A cached answer is reused only while the bytes still hash as they did.
        if let (Some(state), Some(key), Some(v), true) = (&self.state, &cache_key, version, cacheable)
            && let Some(hit) = state.cache_get(key)
        {
            if hit.prefix_hash == file.hash() {
                let meta = hit.meta.clone().unwrap_or_else(|| SnapshotMeta::new("read_cached"));
                let seen = Observed { path: key_path.clone(), version: v, meta };
                let mut body = Body::numbered(hit.value, Some(seen), mode);
                if let Some(alloc) = retain.and_then(|budget| budget.try_reserve(file.bytes.len())) {
                    body.retained = Some(RetainedRead::CachedBytes(Box::new(CachedBytesRead {
                        file,
                        entry: e.clone(),
                        shown,
                        file_len: stat.len,
                        version,
                        key_path,
                        cacheable,
                        _alloc: alloc,
                    })));
                }
                return Ok(Some(body));
            }
            state.invalidate(&[key_path.as_str()]);
        }
        if let Some(document) = document_kind(&file.bytes, raw) {
            return self.document(ctx, &abs, &stat, document, &file.bytes, pages, mode).await.map(Some);
        }
        let entry_owned = e.clone();
        let shown_for_job = shown.clone();
        let key_path_for_job = key_path.clone();
        let output_max = output_max_bytes();
        let need_hash = self.state.is_some() && cache_key.is_some() && cacheable;
        let file_len = stat.len;
        let (read_as, state) = (file.version, file.state);
        let decoded = guarded(
            ctx,
            "read",
            on_interactive(ctx, move || {
                decode_and_render_bytes(file, entry_owned, shown_for_job, file_len, version, key_path_for_job, cacheable, mode, output_max, need_hash, retain)
            }),
        )
        .await??;
        let observe = |meta: SnapshotMeta| version.map(|v| Observed { path: key_path.clone(), version: v, meta });
        let cache = |out: &str, meta: &SnapshotMeta, bytes_hash: Option<&str>| {
            if let (Some(state), Some(key), Some(hash), true) = (&self.state, &cache_key, bytes_hash, cacheable) {
                state.cache_set(key, out.to_owned(), &[key_path.as_str()], Some(meta.clone()), hash.to_owned());
            }
        };
        match decoded {
            DecodedOutcome::Binary { out, meta, bytes_hash } => {
                cache(&out, &meta, bytes_hash.as_deref());
                Ok(Some(Body { observed: observe(meta), retained: Some(RetainedRead::Fixed), ..Body::text(out) }))
            }
            DecodedOutcome::Text { mut numbered, meta, bytes_hash, retained, lines } => {
                cache(&numbered, &meta, bytes_hash.as_deref());
                if let (Some(version), Some((marks, total))) = (read_as, lines) {
                    self.lines.note(&key_path, version, Some(marks), Some(total));
                }
                if state == State::Unknown {
                    numbered.push_str(CHANGING_NOTE);
                }
                let mut body = Body::numbered(numbered, observe(meta), mode);
                body.retained = retained.filter(|_| state != State::Unknown);
                Ok(Some(body))
            }
        }
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn image_or_signature(
        &self,
        ctx: &ToolContext,
        abs: &AbsPath,
        stat: &FileStat,
        raw: &str,
        shown: &str,
    ) -> Result<(Vec<u8>, Option<Body>), ToolError> {
        let mut signature = Vec::new();
        if !matches!(stat.kind, EntryKind::File) {
            return Ok((signature, None));
        }
        let by_extension = image_ext(raw);
        if by_extension.is_none() && Path::new(raw).extension().is_none() && stat.len >= 5 {
            signature =
                match guarded(ctx, "read", ctx.files.read(ctx.io.interactive, abs.clone(), ReadRange { offset: 0, max_len: Some(IMAGE_SIGNATURE_BYTES) }))
                    .await?
                {
                    Ok(b) => b.bytes,
                    Err(err) => return Err(fs_failure(&err, shown)),
                };
        }
        if by_extension.is_none() && sniffed_image(&signature).is_none() {
            return Ok((signature, None));
        }
        let limit = if self.images.is_some() { IMAGE_WORKER_INPUT_LIMIT } else { IMAGE_MAX_BYTES as u64 };
        let display = if by_extension.is_some() { shown } else { raw };
        let refused = |size| {
            let text = if self.images.is_some() {
                format!("Error: image \"{display}\" is {size} bytes, over the image worker's input limit ({limit} bytes). Resize before reading.")
            } else {
                image_inline_refusal(display, size)
            };
            Body { rich: true, ..Body::text(text) }
        };
        if stat.len > limit {
            // Keep filesystem access errors ahead of the media size refusal.
            if let Err(err) = guarded(ctx, "read", ctx.files.read(ctx.io.interactive, abs.clone(), ReadRange { offset: 0, max_len: Some(1) })).await? {
                return Err(fs_failure(&err, shown));
            }
            return Ok((signature, Some(refused(stat.len))));
        }
        let bytes = match guarded(ctx, "read", ctx.files.read(ctx.io.interactive, abs.clone(), ReadRange { offset: 0, max_len: Some(limit + 1) })).await? {
            Ok(b) => b.bytes,
            Err(err) => return Err(fs_failure(&err, shown)),
        };
        if bytes.len() as u64 > limit {
            return Ok((signature, Some(refused(bytes.len() as u64))));
        }
        note_read(abs, &bytes, || hash_bytes(&bytes));
        if let Some(format) = by_extension.or_else(|| sniffed_image(&bytes)) {
            return Ok((signature, Some(self.image_body(ctx, display, bytes, format).await?)));
        }
        Ok((signature, None))
    }

    #[allow(clippy::result_large_err, reason = "preserve the filesystem-tool error contract")]
    #[allow(clippy::too_many_arguments)]
    async fn large_tail(
        &self,
        ctx: &ToolContext,
        (abs, shown, named): (&AbsPath, &str, &str),
        size: u64,
        requested: u64,
        head: &[u8],
        max_output: usize,
    ) -> Result<String, ToolError> {
        const TAIL_WINDOW_CAP: u64 = 4 * 1024 * 1024;
        if utf16_bom(head).is_some() {
            return Ok(format!("Error: UTF-16 file too large for this mode ({size} bytes exceeds {MAX_FILE_BYTES}-byte cap): {}", fwd(abs.as_path())));
        }
        let target = requested.clamp(1, TAIL_MODE_LINES_MAX) as usize;
        let mut window = size.min(4096.max(target as u64 * 256));
        let buf = loop {
            let buf = read_range(ctx, abs, shown, size - window, window).await?;
            if buf.len() as u64 != window {
                return Err(fail(
                    ToolErrorCode::Failed { reason: "tail range changed while reading".into() },
                    "Error: file size changed while reading its tail; retry the read".to_owned(),
                ));
            }
            if head.contains(&0) || buf.contains(&0) {
                return Ok(format!("Error: file appears to be binary (contains null bytes): {named}"));
            }
            if window >= size || buf.iter().filter(|b| **b == b'\n').count() > target || window >= TAIL_WINDOW_CAP {
                break buf;
            }
            window = size.min(TAIL_WINDOW_CAP).min(window * 2);
        };
        let (lines, approximate) = read_legacy::large_tail_lines(&buf, size, target);
        let line_cap = (requested > target as u64 && (approximate || lines.len() == target)).then_some(target);
        let window_cap = (approximate && lines.len() < target).then_some(TAIL_WINDOW_CAP);
        Ok(read_legacy::large_tail_text(&lines, line_cap, window_cap, max_output, &clip_line))
    }

    /// A file past the 10 MiB buffered cap that is no document, read with its window (`head` is its first 64 KiB): a
    /// UTF-16 body is refused (it is decoded whole), a binary one previewed, any other streamed from disk a megabyte at
    /// a time.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn read_huge(
        &self,
        ctx: &ToolContext,
        e: &Entry,
        abs: &AbsPath,
        shown: &str,
        (stat, version): (&FileStat, Option<FileVersion>),
        (mode, last): (Mode, bool),
        head: Vec<u8>,
    ) -> Result<Option<Body>, ToolError> {
        let key_path = super::read_state::canonical_key(&fwd(abs.as_path()));
        if utf16_bom(&head).is_some() {
            let text = format!(
                "Error: UTF-16 file size {} bytes exceeds {MAX_FILE_BYTES} bytes; utf16 ranged reads are bounded — convert to UTF-8 or narrow the range.",
                stat.len
            );
            return Err(fail(ToolErrorCode::TooLarge { limit: MAX_FILE_BYTES, actual: stat.len }, text));
        }
        let observe = |meta: SnapshotMeta| version.map(|v| Observed { path: key_path.clone(), version: v, meta });
        if probe_media(std::io::Cursor::new(&head), "", shown).is_some() {
            let tail = read_range(ctx, abs, shown, stat.len.saturating_sub(HUGE_MEDIA_TAIL), HUGE_MEDIA_TAIL).await?;
            if let Some(text) = huge_media_notice(shown, &head, &tail, stat.len) {
                let meta = SnapshotMeta { ranges: Some(Vec::new()), ..SnapshotMeta::new("read_hex") };
                return Ok(Some(Body { observed: observe(meta), ..Body::text(text) }));
            }
        }
        if !e.ranged {
            return Ok(Some(Body::text(format!("Error: file size {} bytes exceeds {MAX_FILE_BYTES}-byte cap.", stat.len))));
        }
        let tail = if stat.len > head.len() as u64 && stat.len > 4096 { read_range(ctx, abs, shown, stat.len - 4096, 4096).await? } else { Vec::new() };
        if head.contains(&0) || tail.contains(&0) {
            let preview = if e.offset == 0 {
                head[..head.len().min(BINARY_PREVIEW_BYTES)].to_vec()
            } else if e.offset < stat.len {
                read_range(ctx, abs, shown, e.offset, BINARY_PREVIEW_BYTES as u64).await?
            } else {
                Vec::new()
            };
            let meta = SnapshotMeta { ranges: Some(Vec::new()), ..SnapshotMeta::new("read_hex") };
            return Ok(Some(Body { observed: observe(meta), ..Body::text(binary_preview(shown, &preview, e.offset, stat.len)) }));
        }
        let Some((mut numbered, facts, state)) = self.huge_window(ctx, (abs, shown, &key_path), stat, e, (mode, last)).await? else { return Ok(None) };
        if state == State::Unknown {
            numbered.push_str(CHANGING_NOTE);
        }
        let ranges = if facts.first_emitted > 0 { vec![LineRange { start: facts.first_emitted, end: Some(facts.last_emitted) }] } else { Vec::new() };
        let meta = SnapshotMeta { ranges: Some(ranges), ..SnapshotMeta::new("read") };
        Ok(Some(Body::numbered(numbered, observe(meta).filter(|_| state == State::Stat), mode)))
    }

    /// A window of a file past the buffered cap, read from the last line start known before it ([`LineIndex`]) and leaving
    /// those it passes. The windows of one call take turns, so together they go through the file once. `None` when the file
    /// changed under it, which the `last` try never answers.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn huge_window(
        &self,
        ctx: &ToolContext,
        (abs, shown, key): (&AbsPath, &str, &str),
        stat: &FileStat,
        e: &Entry,
        (mode, last): (Mode, bool),
    ) -> Result<Option<(String, WindowFacts, State)>, ToolError> {
        let slot = CALL_FILES.try_with(|files| files.slot(abs)).unwrap_or_default();
        let _turn = slot.lock().await;
        let version = settled(stat);
        let from = version.and_then(|version| self.lines.before(key, &version, e.offset)).unwrap_or(FILE_START);
        let mut marks = version.map(|_| Marks::new(stat.len, from));
        let (text, facts, first) = Self::collect_window(ctx, (abs, shown), (stat.len, None), e, mode, from, marks.as_mut()).await?;
        let now = stat_now(ctx, abs).await;
        if now.as_ref() == Some(stat) {
            if let Some(version) = version {
                self.lines.note(key, version, marks, None);
            }
            return Ok(Some((text, facts, State::Stat)));
        }
        // A log grows behind its rows. Rows found again where they were read stood there together in between.
        if now.is_some_and(|now| now.len > stat.len && (now.inode, now.device) == (stat.inode, stat.device)) {
            let again = match first {
                Some(first) => Self::collect_window(ctx, (abs, shown), (stat.len, None), e, mode, first, None).await?.0 == text,
                None => true,
            };
            if again {
                return Ok(Some((text, facts, State::Later)));
            }
        }
        Ok(last.then_some((text, facts, State::Unknown)))
    }

    /// The window a whole read of a text file would stream, from its own bytes alone, of a file whose `total` lines a read of
    /// this `version` counted. `None` when the file changed under it.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn indexed_window(
        &self,
        ctx: &ToolContext,
        e: &Entry,
        (abs, shown, key): (&AbsPath, &str, &str),
        (stat, version, total): (&FileStat, FileVersion, u64),
        mode: Mode,
    ) -> Result<Option<Body>, ToolError> {
        let (e, _) = resolve_tail_entry(e.clone(), total);
        let from = self.lines.before(key, &version, e.offset).unwrap_or(FILE_START);
        let (out, facts, _) = Self::collect_window(ctx, (abs, shown), (stat.len, Some(total)), &e, mode, from, None).await?;
        if stat_now(ctx, abs).await.as_ref() != Some(stat) {
            return Ok(None);
        }
        let observed = Observed { path: key.to_owned(), version, meta: streamed_snapshot(&facts) };
        Ok(Some(Body::numbered(out, Some(observed), mode)))
    }

    /// The window of `e` over the first `size` bytes of a file, of `total` lines (`None`: not known), read from `from` on, and
    /// where its first line starts.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn collect_window(
        ctx: &ToolContext,
        (abs, shown): (&AbsPath, &str),
        (size, total): (u64, Option<u64>),
        e: &Entry,
        mode: Mode,
        from: Mark,
        mut marks: Option<&mut Marks>,
    ) -> Result<(String, WindowFacts, Option<Mark>), ToolError> {
        let mut c = Collector::new(size, e.offset, e.limit, mode.max_output(), e.base).within(total, from.line);
        let (mut pos, mut pending, mut pending_len) = (from.at, Vec::<u8>::new(), 0_usize);
        let (mut line, mut at, mut chunk_len) = (from.line, from.at, WINDOW_CHUNK);
        let mut first = (from.line == e.offset).then_some(from);
        // A line past the cap keeps only its first bytes; its char count and its last bytes are kept as it is read.
        let (mut pending_chars, mut tail) = (0_usize, Vec::<u8>::new());
        'file: while pos < size && !c.done() {
            let chunk = read_range(ctx, abs, shown, pos, chunk_len.min(size - pos)).await?;
            if chunk.is_empty() {
                break;
            }
            pos += chunk.len() as u64;
            chunk_len = (chunk_len * 2).min(HUGE_CHUNK);
            for piece in chunk.split_inclusive(|b| *b == b'\n') {
                let ended = piece.last() == Some(&b'\n');
                let body = if ended { &piece[..piece.len() - 1] } else { piece };
                if !c.skipping() {
                    let room = output_max_bytes().saturating_sub(pending.len());
                    pending.extend_from_slice(&body[..body.len().min(room)]);
                    pending_chars += char_starts(body);
                    tail.extend_from_slice(&body[body.len().saturating_sub(CLIP_TAIL_BYTES)..]);
                    tail.drain(..tail.len().saturating_sub(CLIP_TAIL_BYTES));
                }
                pending_len += body.len();
                at += piece.len() as u64;
                if ended {
                    line += 1;
                    if let Some(marks) = &mut marks {
                        marks.pass(line, at);
                    }
                    if line == e.offset {
                        first = Some(Mark { line, at });
                    }
                    let keep = if pending_len > output_max_bytes() { &pending[..] } else { pending.strip_suffix(b"\r").unwrap_or(&pending) };
                    c.push(keep, cut_of(pending_len, pending_chars, &tail));
                    pending.clear();
                    pending_len = 0;
                    pending_chars = 0;
                    tail.clear();
                    if c.done() {
                        break 'file;
                    }
                }
            }
        }
        if pending_len > 0 && !c.done() {
            let keep = if pending_len > output_max_bytes() { &pending[..] } else { pending.strip_suffix(b"\r").unwrap_or(&pending) };
            c.push(keep, cut_of(pending_len, pending_chars, &tail));
        }
        let (text, facts) = c.finish();
        Ok((text, facts, first))
    }

    async fn directory_error(&self, ctx: &ToolContext, abs: &AbsPath, raw: &str) -> String {
        let mut names: Vec<String> = match ctx.files.list_dir(ctx.io.interactive, abs.clone()).await {
            Ok(entries) => entries
                .iter()
                .map(|e| {
                    let n = e.path.as_path().file_name().map(|n| n.to_string_lossy().into_owned());
                    let n = n.unwrap_or_default();
                    if e.kind == EntryKind::Dir { format!("{n}/") } else { n }
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        names.sort_by(|a, b| compare_names(a, b));
        names.truncate(20);
        let preview =
            if names.is_empty() { String::new() } else { format!("\nentries:\n{}", names.iter().map(|n| format!("- {n}")).collect::<Vec<_>>().join("\n")) };
        format!("Error: Directory: {raw}. Use list/glob to inspect directories; read expects a file.{preview}")
    }

    /// The `[path absent]` answer: a typed not-found rendered with sibling and
    /// same-name hints computed from directory listings.
    pub(crate) async fn not_found(ctx: &ToolContext, raw: &str, abs: &AbsPath) -> String {
        let answer = Self::not_found_hint(ctx, abs).await;
        // A path that looks like several joined ones is not a basename to locate: the array hint wins
        // (`finalizeReadFamilyEnoentTail`).
        if !super::not_found::joined_list(raw) {
            return answer;
        }
        let bare = answer.strip_suffix(&format!(" {FIND_NUDGE}")).unwrap_or(&answer);
        format!("{bare}{}", super::not_found::MULTI_PATH)
    }

    async fn not_found_hint(ctx: &ToolContext, abs: &AbsPath) -> String {
        let cwd_note = format!(" (relative paths resolve from {})", fwd(ctx.cwd.as_path()));
        let message = format!("ENOENT: no such file or directory, stat '{}'", abs.as_path().to_string_lossy());
        let head = format!("[path absent] {}", read_paths::normalize_error_message(&message, Some(&fwd(ctx.cwd.as_path()))));
        if let Some(similar) = Self::similar_sibling(ctx, abs).await {
            // `readNotFoundResponse`: the near name is the absolute path, not cwd-relative.
            let shown = super::patch_guard::normalize_output_path(&similar.as_path().to_string_lossy());
            return format!("{head} Did you mean \"{shown}\"?{cwd_note} {FIND_NUDGE}");
        }
        let target = abs.as_path().file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let (hits, exhaustive) = Self::same_name_elsewhere(ctx, &target, abs).await;
        if !hits.is_empty() {
            let list = hits.iter().map(|p| format!("\"{}\"", display_path(p.as_path(), &ctx.cwd))).collect::<Vec<_>>().join(", ");
            return format!("{head} Not found at this path; the same filename exists at: {list}. Read that path directly.{cwd_note} {FIND_NUDGE}");
        }
        if exhaustive {
            return format!("{head}{ENOENT_ABSENT}{cwd_note}");
        }
        format!("{head}{cwd_note} {FIND_NUDGE}")
    }

    async fn similar_sibling(ctx: &ToolContext, abs: &AbsPath) -> Option<AbsPath> {
        let parent = AbsPath::new(abs.as_path().parent()?.to_path_buf())?;
        let parent = read_target(ctx, &fwd(parent.as_path())).await.ok()?.ok()?;
        let entries = ctx.files.list_dir(ctx.io.interactive, parent).await.ok()?;
        let base = abs.as_path().file_name()?.to_string_lossy().into_owned();
        let stem = abs.as_path().file_stem()?.to_string_lossy().into_owned();
        let mut names: Vec<(String, AbsPath)> = entries
            .into_iter()
            .filter_map(|e| Some((e.path.as_path().file_name()?.to_string_lossy().into_owned(), e.path)))
            .filter(|(n, _)| *n != base)
            .collect();
        names.sort_by_key(|(n, _)| read_paths::dir_order_key(n));
        let same_stem = names.iter().find(|(n, _)| Path::new(n).file_stem().map(|s| s.to_string_lossy() == stem).unwrap_or(false));
        let case = names.iter().find(|(n, _)| n.to_lowercase() == base.to_lowercase());
        same_stem.or(case).map(|(_, p)| p.clone())
    }

    /// Up to three files with the same name under the cwd; `exhaustive` when
    /// the whole tree was scanned within the fixed entry cap.
    async fn same_name_elsewhere(ctx: &ToolContext, target: &str, missing: &AbsPath) -> (Vec<AbsPath>, bool) {
        if target.is_empty() {
            return (Vec::new(), false);
        }
        let Ok(Ok(root)) = read_target(ctx, &fwd(ctx.cwd.as_path())).await else { return (Vec::new(), false) };
        let prune: Vec<AbsPath> = NOISE_DIRS.iter().filter_map(|dir| AbsPath::new(root.as_path().join(dir))).collect();
        let mut walk = ctx.files.walk(
            ctx.io.maintenance,
            WalkRequest {
                root,
                recursive: true,
                include_hidden: false,
                respect_ignore: true,
                require_git: true,
                include_dirs: false,
                prune,
                descent: Default::default(),
                server: None,
            },
        );
        let mut hits = Vec::new();
        let mut scanned = 0usize;
        let mut exhausted = true;
        let end = pull_all(ctx, walk.as_mut(), |item| {
            let Ok(entry) = item else { return true };
            scanned += 1;
            if scanned > NEAR_SCAN_ENTRIES {
                exhausted = false;
                return false;
            }
            let name = entry.path.as_path().file_name().map(|n| n.to_string_lossy().to_lowercase());
            if name.as_deref() == Some(target) && entry.path.as_path() != missing.as_path() && !in_noise_dir(entry.path.as_path(), ctx.cwd.as_path()) {
                hits.push(entry.path);
            }
            hits.len() < 3
        })
        .await;
        let done = matches!(end, PullEnd::Exhausted) && exhausted && hits.len() < 3;
        hits.sort();
        (hits, done)
    }
}

use std::path::Path;

const FIND_NUDGE: &str = "Locate with find on the basename before retrying.";
const ENOENT_ABSENT: &str = " Nothing same-named elsewhere in the project scan — treat the path as absent (create it if the task requires).";

pub(crate) fn in_noise_dir(path: &Path, root: &Path) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components().any(|c| NOISE_DIRS.contains(&c.as_os_str().to_string_lossy().as_ref()))
}

/// Splits a glob path into its literal directory prefix and the pattern.
fn split_glob(raw: &str) -> (String, String) {
    let norm = raw.replace('\\', "/");
    let parts: Vec<&str> = norm.split('/').collect();
    let first = parts.iter().position(|p| has_glob_magic(p)).unwrap_or(parts.len());
    let base = parts[..first].join("/");
    let pattern = parts[first..].join("/");
    let base = if base.is_empty() {
        if norm.starts_with('/') { "/".to_owned() } else { ".".to_owned() }
    } else if cfg!(windows) && base.ends_with(':') {
        format!("{base}/")
    } else {
        base
    };
    (base, pattern)
}

/// A `.docx` and an `.xlsx` read as text: the read tool asks the extension host's `ooxml.text` and shows its answer, and
/// the host's answer here is the real extractor's (`mixdog-ooxml-text`, what the worker serves), over real packages.
#[cfg(test)]
mod office_text_tests {
    use std::sync::Arc;

    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::common::EventSource;
    use mixdog_core_api::domain::ext::ExtCall;
    use mixdog_core_api::domain::ext::ExtError;
    use mixdog_core_api::domain::ext::ExtFrame;
    use mixdog_core_api::domain::ext::ExtPool;
    use mixdog_core_api::domain::ext::ExtWorkerId;
    use mixdog_core_api::domain::ext::ExtWorkerStatus;
    use mixdog_core_api::domain::mock::MockFileService;
    use mixdog_ooxml_text::ExtractOptions;
    use mixdog_ooxml_text::extract_ooxml_text_from_buffer;

    use super::super::tests::context_seeded;
    use super::super::tests::text_of;
    use super::*;

    const WORD_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const SHEET_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const RELATIONSHIP_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    /// An Office package whose parts are stored (no compression): local headers, central directory, end record.
    fn package(parts: &[(&str, String)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, body) in parts {
            let offset = out.len() as u32;
            let (name, body) = (name.as_bytes(), body.as_bytes());
            let head = |sig: u32, out: &mut Vec<u8>| {
                out.extend_from_slice(&sig.to_le_bytes());
                if sig == 0x0201_4b50 {
                    out.extend_from_slice(&20_u16.to_le_bytes());
                }
                out.extend_from_slice(&20_u16.to_le_bytes());
                out.extend_from_slice(&[0; 8]);
                out.extend_from_slice(&0_u32.to_le_bytes());
                out.extend_from_slice(&(body.len() as u32).to_le_bytes());
                out.extend_from_slice(&(body.len() as u32).to_le_bytes());
                out.extend_from_slice(&(name.len() as u16).to_le_bytes());
                out.extend_from_slice(&0_u16.to_le_bytes());
            };
            head(0x0403_4b50, &mut out);
            out.extend_from_slice(name);
            out.extend_from_slice(body);
            head(0x0201_4b50, &mut central);
            central.extend_from_slice(&[0; 10]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name);
        }
        let directory = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(parts.len() as u16).to_le_bytes());
        out.extend_from_slice(&(parts.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&directory.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    struct Frames(Option<ExtFrame>);

    #[async_trait::async_trait]
    impl EventSource<ExtFrame> for Frames {
        async fn next(&mut self) -> Option<ExtFrame> {
            self.0.take()
        }
    }

    /// The extension host's `ooxml.text` over the files it was given, answering with the real extractor's text.
    struct OoxmlHost(Vec<(&'static str, Vec<u8>)>);

    impl ExtPool for OoxmlHost {
        fn call(&self, call: ExtCall) -> Result<Box<dyn EventSource<ExtFrame>>, ExtError> {
            assert_eq!(call.method, "ooxml.text");
            let path = call.params["path"].as_str().expect("a path");
            let (name, bytes) = self.0.iter().find(|(name, _)| path.ends_with(name)).expect("a file the test seeded");
            let options = ExtractOptions { max_output_bytes: call.params["maxOutputBytes"].as_u64().expect("an output budget") as usize };
            let text = extract_ooxml_text_from_buffer(bytes, name, &options);
            Ok(Box::new(Frames(Some(ExtFrame::Done(Ok(serde_json::json!({ "text": text })))))))
        }

        fn status(&self) -> Vec<ExtWorkerStatus> {
            Vec::new()
        }

        fn stop_worker(&self, _worker: ExtWorkerId) -> Result<(), ExtError> {
            Ok(())
        }
    }

    fn docx_with_table() -> Vec<u8> {
        let paragraph = |text: &str| format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>");
        let cell = |text: &str| format!("<w:tc>{}</w:tc>", paragraph(text));
        package(&[(
            "word/document.xml",
            format!(
                "<?xml version=\"1.0\"?><w:document xmlns:w=\"{WORD_NS}\"><w:body>{}<w:tbl><w:tr>{}{}{}</w:tr><w:tr>{}{}{}</w:tr></w:tbl>{}</w:body></w:document>",
                paragraph("조치"),
                cell("항목"),
                cell("수량"),
                cell("월 비용"),
                cell("야간 인력"),
                cell("12명"),
                cell("38,400,000원"),
                paragraph("끝"),
            ),
        )])
    }

    fn xlsx_with_two_sheets() -> Vec<u8> {
        package(&[
            (
                "xl/workbook.xml",
                format!(
                    "<?xml version=\"1.0\"?><workbook xmlns=\"{SHEET_NS}\" xmlns:r=\"{RELATIONSHIP_NS}\"><sheets><sheet name=\"실적\" sheetId=\"1\" r:id=\"rId1\"/><sheet name=\"메모\" sheetId=\"2\" r:id=\"rId2\"/></sheets></workbook>"
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                "<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"worksheet\" Target=\"worksheets/sheet1.xml\"/><Relationship Id=\"rId2\" Type=\"worksheet\" Target=\"worksheets/sheet2.xml\"/></Relationships>".to_owned(),
            ),
            (
                "xl/sharedStrings.xml",
                format!("<?xml version=\"1.0\"?><sst xmlns=\"{SHEET_NS}\"><si><t>허브</t></si><si><t>처리량</t></si><si><t>대전</t></si></sst>"),
            ),
            (
                "xl/worksheets/sheet1.xml",
                format!(
                    "<?xml version=\"1.0\"?><worksheet xmlns=\"{SHEET_NS}\"><sheetData><row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c><c r=\"B1\" t=\"s\"><v>1</v></c><c r=\"D1\" t=\"inlineStr\"><is><t>비고</t></is></c></row><row r=\"2\"><c r=\"A2\" t=\"s\"><v>2</v></c><c r=\"B2\"><f>SUM(E1:E3)</f><v>128400</v></c><c r=\"D2\" t=\"inlineStr\"><is><t>야간</t></is></c></row></sheetData></worksheet>"
                ),
            ),
            ("xl/worksheets/sheet2.xml", format!("<?xml version=\"1.0\"?><worksheet xmlns=\"{SHEET_NS}\"><sheetData/></worksheet>")),
        ])
    }

    async fn read_office(name: &'static str, package: Vec<u8>) -> (bool, String) {
        let root = AbsPath::new(std::env::temp_dir().join("mixdog-fs-office-text").join("ws")).unwrap();
        let ctx = context_seeded(&root, Arc::new(MockFileService::default()), vec![(name.to_owned(), package.clone())]).await;
        let host = Arc::new(OoxmlHost(vec![(name, package)])) as Arc<dyn ExtPool>;
        text_of(ReadTool::new(Some(host), None).call(&ctx, serde_json::json!({ "file_path": name })).await)
    }

    #[tokio::test]
    async fn a_docx_table_is_read_as_rows() {
        let (failed, text) = read_office("report.docx", docx_with_table()).await;
        assert!(!failed, "{text}");
        assert_eq!(text.split('\n').collect::<Vec<_>>(), ["조치", "항목\t수량\t월 비용", "야간 인력\t12명\t38,400,000원", "끝"]);
    }

    #[test]
    fn a_hangul_document_goes_to_the_extension_host_under_any_name() {
        let hwpx = package(&[("mimetype", "application/hwp+zip".to_owned()), ("Contents/content.hpf", String::new())]);
        for name in ["form.hwp", "form.hwpx", "FORM.HWP"] {
            assert!(matches!(document_kind(b"", name), Some(Document::Ooxml)), "{name}");
        }
        for name in ["download", "download.bin", "form.zip"] {
            assert!(matches!(document_kind(&hwpx, name), Some(Document::Ooxml)), "{name}");
        }
        assert!(document_kind(b"HWP Document File is what the header says", "notes.txt").is_none());
        assert!(document_kind(b"PK\x03\x04", "plain.zip").is_none());
    }

    #[tokio::test]
    async fn an_xlsx_sheet_is_read_as_its_grid() {
        let (failed, text) = read_office("kpi.xlsx", xlsx_with_two_sheets()).await;
        assert!(!failed, "{text}");
        assert_eq!(
            text.split('\n').collect::<Vec<_>>(),
            ["--- sheet 실적 ---", "허브\t처리량\t\t비고", "대전\t128400\t\t야간", "", "--- sheet 메모 ---", "(empty sheet)"]
        );
    }
}
