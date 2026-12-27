//! `edit`: exact-string replacement in one file, with a verbatim excerpt of the
//! current file when the match fails. The text pipeline lives in `edit_plan`.

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::fs::EntryKind;
use mixdog_core_api::domain::fs::FileStat;
use mixdog_core_api::domain::fs::FsErrorKind;
use mixdog_core_api::domain::fs::ReadRange;
use mixdog_core_api::domain::fs::WritePrecondition;
use mixdog_core_api::domain::fs::WriteRequest;
use mixdog_core_api::domain::tool::EditSyntaxCheck;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_protocol::JsonValue;

use super::common::*;
use super::edit_lines::LineEdits;
use super::edit_lines::LineOp;
use super::edit_lines::NoView;
use super::edit_lines::Planned;
use super::edit_lines::apply;
use super::edit_lines::echo_note;
use super::edit_lines::line_edits;
use super::edit_lines::plan;
use super::edit_lines::refusal;
use super::edit_lines::ungutter;
use super::edit_plan::TextEdit;
use super::edit_plan::replace_each;
use super::os_error::read_message;
use super::os_error::write_message;
use super::patch_review::append_syntax_warning;
use super::patch_review::check_edit_syntax;
use super::patch_review::committed_edit;
use super::patch_review::note_edit;
use super::patch_review::with_card_diff;
use super::read_state::FileVersion;
use super::read_state::ReadState;
use super::view::Found;
use super::view::Hash;
use super::view::MAX_VIEW_FILE_BYTES;
use super::view::RESULT_INLINE_MAX;
use super::view::Shown;
use super::view::Source;
use super::view::ViewStore;
use super::view::all_shown;
use super::view::both;
use super::view::compose;
use super::view::digest_bytes;
use super::view::header;
use super::view::rows_around;
use super::view::rows_written;
use super::view::splice_map;
use super::view::tag_below;
use super::view::text_lines;
use crate::orch::util::spec_from_def;

/// The key the session's views of `abs` are kept under, as `read` keys them.
fn view_key(abs: &AbsPath) -> String {
    super::read_state::canonical_key(&fwd(abs.as_path()))
}

const EDIT_SPEC: &str = include_str!("specs/edit.json");

/// The tool names of other agent CLIs that `edit` answers to (`external-tool-adapters.mjs` `STR_REPLACE_NAMES`).
const STR_REPLACE_ALIASES: [&str; 4] = ["strreplace", "str_replace", "str_replace_editor", "search_replace"];

const STALE_DURING_EDIT: &str = "changed on disk during the edit; read it again";

pub struct EditTool {
    spec: ToolSpec,
    /// The definition while the line-edit setting is on.
    line_spec: ToolSpec,
    /// What the session remembers of its files; an edit tells it what it wrote.
    state: Option<std::sync::Arc<ReadState>>,
}

impl EditTool {
    pub fn new() -> Self {
        let mut spec = spec_from_def(EDIT_SPEC, false, &["fs-write"]);
        // The names other agent CLIs give the same string replacement (`STR_REPLACE_NAMES`), in any case.
        spec.aliases = STR_REPLACE_ALIASES.iter().map(|name| (*name).to_owned()).collect();
        let line_spec = super::edit_lines::edit_line_spec(&spec);
        Self { spec, line_spec, state: None }
    }

    /// The session's line views while the line-edit setting is on.
    fn views(&self) -> Option<&ViewStore> {
        self.state.as_deref().map(ReadState::views).filter(|views| views.enabled())
    }

    /// [`digest_bytes`] of the bytes an edit writes, when a view of them is kept: line edits are on and the file is no larger
    /// than a read keeps a view of.
    fn written_digest(&self, written: &[u8]) -> Option<Hash> {
        (self.views().is_some() && written.len() as u64 <= MAX_VIEW_FILE_BYTES).then(|| digest_bytes(written))
    }

    /// Notes the text an edit wrote as a view of the file and names it under the result's first line. `before` is the text
    /// the edit replaced (`None` for a new file); `raw` is [`Self::written_digest`] of the bytes written; `versions` the
    /// file's identity on disk before and after. `splices` are the byte ranges of `before` a string edit replaced
    /// ([`super::edit_plan::Replaced`]): the view's rows are what results showed of the lines it kept at their numbers.
    /// `None` is an edit whose caller wrote the whole text: every line is a row of the view, and no line of the text
    /// before is one of its lines. The result prints no row, so it delivers none: the rows serve a call that names the
    /// view, and a call that names none only those earlier responses had delivered.
    #[allow(clippy::too_many_arguments)]
    fn tag_written(
        &self,
        ctx: &ToolContext,
        abs: &AbsPath,
        shown: &str,
        before: Option<&str>,
        after: &str,
        raw: Option<Hash>,
        versions: (Option<FileVersion>, Option<FileVersion>),
        splices: Option<&[(usize, usize, usize)]>,
        output: &mut ToolOutput,
    ) {
        let Some(views) = self.views() else { return };
        let (scope, key) = (ctx.thread_id.to_string(), view_key(abs));
        let wrote_all = splices.is_none();
        // A text too large for a view is not split into lines: what searches showed of the file before and what edits
        // made of it say nothing of it now.
        let Some(raw) = raw else {
            views.keep_searched(&scope, &key, &[], versions.0, versions.1);
            views.forget_steps(&scope, &key);
            return;
        };
        let lines = std::sync::Arc::new(text_lines(after));
        // The lines a string edit kept are followed only through a text small enough for a view; otherwise, as after a
        // file written whole, the text before is not split into lines.
        let splices = splices.filter(|_| before.is_some_and(|text| text.len() as u64 <= MAX_VIEW_FILE_BYTES));
        let old = splices.and(before).map(text_lines).unwrap_or_default();
        let map = splices.map(|splices| splice_map(&old, &lines, splices));
        views.keep_searched(&scope, &key, map.as_deref().unwrap_or_default(), versions.0, versions.1);
        if map.is_none() {
            views.forget_steps(&scope, &key);
        }
        let rows = match &map {
            None if wrote_all => all_shown(&lines),
            None => Shown::default(),
            Some(map) => views.latest_read(&scope, &key).filter(|view| *view.lines == old).map(|view| view.carried(map)).unwrap_or_default(),
        };
        // Noted before the view of what it wrote is: a text seen that the last edit did not make ends what the edits say.
        if let Some(map) = &map {
            views.record_step(&scope, &key, &old, &lines, map);
        }
        let Some(tag) = views.record(&scope, &key, std::sync::Arc::clone(&lines), raw, &rows, Source::Result) else { return };
        if let (Some(map), Some(now)) = (&map, ctx.options.response) {
            views.carry(&scope, &key, &old, &tag, map, now);
        }
        if let Some(ToolPart::Text(text)) = output.parts.first_mut() {
            text.push('\n');
            text.push_str(&header(shown, &tag));
        }
    }

    /// `edit` by lines: `ops`, numbered in the view `tag`, written where that view's lines stand in the file now.
    async fn call_lines(&self, ctx: &ToolContext, args: &JsonValue, views: &ViewStore, edits: LineEdits) -> ToolOutcome {
        let abs = resolve_write_target(ctx, self.target(ctx, args)?).await?;
        let shown = display_path(abs.as_path(), &ctx.cwd);
        let full = abs.as_path().display().to_string();
        let locked = lock_edit_target(ctx, &abs).await?;
        let stat = stat_target(ctx, &abs, &full).await?;
        let pre = FileVersion::of(&stat);
        let (bytes, content, codec) = read_text(ctx, &abs, &full).await?;
        // No view is kept of a larger file, so no result names its lines by number: it is not split into lines for one.
        if bytes.len() as u64 > MAX_VIEW_FILE_BYTES {
            return Err(fail(
                ToolErrorCode::Conflict { matches: 0 },
                format!("Error: {full} is larger than edit by lines takes ({MAX_VIEW_FILE_BYTES} bytes); change it with old_string/new_string"),
            ));
        }
        let (scope, key) = (ctx.thread_id.to_string(), view_key(&abs));
        let cur = std::sync::Arc::new(text_lines(&content));
        let raw = digest_bytes(&bytes);
        let named = edits.view.is_some();
        let wanted: Vec<(u64, u64)> = edits.ops.iter().map(|op| op.kind.span()).collect();
        // Without a tag the numbers can only be those a read, a search or an edit's result showed the model, and only where
        // the line shown is still the file's line at that number. The model has received a result only once a later
        // response is made, so a result of this response serves no such edit; a refusal's rows serve only under its tag.
        let unnamed = match (&edits.view, ctx.options.response) {
            (None, Some(now)) => views.unnamed(&scope, &key, &cur, raw, pre, now, &wanted),
            _ => None,
        };
        let read = if edits.view.is_none() && unnamed.is_none() { views.newest_read(&scope, &key, &cur, raw) } else { None };
        let view = match (&edits.view, unnamed, &read, ctx.options.response) {
            (None, Some(view), ..) => Ok(view),
            (None, None, Some(Ok(read)), _) => Err(NoView::Unnumbered(read.tag.as_str())),
            (None, None, Some(Err(tag)), _) => Err(NoView::Missing(Some(tag.as_str()))),
            (None, None, None, _) if views.latest(&scope, &key).is_some() => Err(NoView::NotRead),
            (None, None, None, _) => Err(NoView::Missing(None)),
            (Some(Err(given)), ..) => Err(NoView::NotATag(given)),
            (Some(Ok(tag)), ..) => match views.lookup(&scope, &key, tag, &cur, raw) {
                Found::Held(view) => Ok(views.with_searched(&scope, &key, *view, &cur, raw, pre, ctx.options.response, &wanted)),
                Found::Changed => Err(NoView::Changed(tag)),
                Found::Unknown => Err(NoView::Unknown(tag)),
            },
        };
        let ops = match &view {
            Ok(view) => ungutter(view, edits.ops)?,
            Err(_) => edits.ops,
        };
        let via = view.as_ref().ok().and_then(|view| views.via(&scope, &key, view, &cur));
        let mapped = match plan(view.as_ref().map_err(|why| *why), named, &shown, &cur, via.as_deref(), &ops) {
            Planned::Apply(mapped) => mapped,
            Planned::Refuse { reasons, spans, whole, known } => {
                let (rows, seen) = rows_around(&cur, &spans, &whole, super::common::output_max_bytes());
                let kept = bytes.len() as u64 <= MAX_VIEW_FILE_BYTES;
                let tag_now = if kept { views.record(&scope, &key, std::sync::Arc::clone(&cur), raw, &seen, Source::Result) } else { None };
                let text = refusal(&reasons, &shown, tag_now.as_deref(), &rows, known);
                let expected = edits.view.as_ref().and_then(|view| view.as_ref().ok()).cloned().unwrap_or_default();
                return Err(fail(ToolErrorCode::Stale { expected, actual: tag_now.unwrap_or_default() }, text));
            }
        };
        let applied = apply(&content, &mapped);
        if applied.text == content {
            return Err(fail(ToolErrorCode::Conflict { matches: 0 }, format!("Error: the edits leave {full} unchanged")));
        }
        let after = encode_text(&applied.text, codec);
        let written = self.written_digest(&after);
        let next = std::sync::Arc::new(text_lines(&applied.text));
        let (rows, written_rows) = rows_written(&next, &applied.changed);
        let echo = echo_note(&next, &applied.changed);
        // The rows of a view the call named go with its lines where this session's edits left them. A call that named none
        // took its numbers from rows results delivered, which are carried as those results' rows below.
        let carried = match (view, &via) {
            (Ok(view), Some(via)) if named => view.carried(&compose(via, &applied.map)),
            _ => Shown::default(),
        };
        let count = ops.len();
        let before = std::sync::Arc::new(content);
        let mut output = text_output(format!("Updated {shown} ({count} edit{})", if count == 1 { "" } else { "s" }));
        output.edit_before = Some(std::sync::Arc::clone(&before));
        let observed = Observed { stat, bytes, pre: self.state.as_ref().and(pre) };
        let mut out = commit_replacement(ctx, self.state.as_deref(), &abs, &full, observed, after, output).await?;
        let post = version_now(ctx, &abs).await;
        drop(locked);
        views.keep_searched(&scope, &key, &applied.map, pre, post);
        // Recorded as delivered only once the text is known to reach the model whole, and only the rows it prints. The
        // rows results had delivered of the text replaced are rows of the new view where the edit left the line at its
        // number.
        if written.is_some() {
            views.record_step(&scope, &key, &cur, &next, &applied.map);
        }
        let tag =
            written.and_then(|written| views.record(&scope, &key, std::sync::Arc::clone(&next), written, &both(carried, written_rows.clone()), Source::Result));
        if let (Some(tag), Some(now)) = (&tag, ctx.options.response) {
            views.carry(&scope, &key, &cur, tag, &applied.map, now);
        }
        if let Some(ToolPart::Text(text)) = out.parts.first_mut() {
            let above = format!("{text}\n{rows}");
            *text = match (&tag, echo) {
                (Some(tag), echo) => tag_below(&above, &header(&shown, tag), echo.as_deref().unwrap_or_default()),
                (None, Some(echo)) => format!("{above}\n{echo}"),
                (None, None) => above,
            };
            if let (Some(tag), Some(response)) = (&tag, ctx.options.response) {
                let printed = if text.encode_utf16().count() <= RESULT_INLINE_MAX { written_rows } else { Shown::default() };
                views.deliver(&scope, &key, tag, &printed, response, ctx.call_id.as_str());
            }
        }
        Ok(finish_edit_syntax(ctx, abs, shown, Some(before), applied.text, out).await)
    }

    /// The read state shared with `read`, keyed by the call's thread.
    #[must_use]
    pub fn with_state(mut self, state: std::sync::Arc<ReadState>) -> Self {
        self.state = Some(state);
        self
    }
}

impl Default for EditTool {
    fn default() -> Self {
        Self::new()
    }
}

/// `old_string` / `new_string`, each also accepted as `old_str` / `new_str` when the canonical
/// key is absent; both present with different values is ambiguous.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn string_args(args: &JsonValue) -> Result<(&str, &str), ToolError> {
    let mut chosen: [Option<&JsonValue>; 2] = [None, None];
    for (slot, (canonical, alias)) in [("old_string", "old_str"), ("new_string", "new_str")].into_iter().enumerate() {
        let (c, a) = (args.get(canonical), args.get(alias));
        if let (Some(c), Some(a)) = (c, a)
            && c != a
        {
            return Err(invalid(
                canonical,
                "ambiguous",
                format!("Error: edit received both {canonical} and {alias} with different values; pass only {canonical}"),
            ));
        }
        chosen[slot] = c.or(a);
    }
    match chosen {
        [Some(JsonValue::String(old)), Some(JsonValue::String(new))] => Ok((old, new)),
        // No `old_string` is an empty one: the call creates the file or fills an empty one, and overwrites nothing.
        [None, Some(JsonValue::String(new))] => Ok(("", new)),
        _ => Err(invalid("old_string", "required", format!("Error: edit requires string old_string and new_string (got keys: {})", given_keys(args)))),
    }
}

fn target_arg(args: &JsonValue) -> Option<&str> {
    ["file_path", "path"].into_iter().find_map(|key| arg_str(args, key).filter(|p| !p.is_empty()))
}

fn replace_all_arg(args: &JsonValue) -> bool {
    match args.get("replace_all") {
        Some(JsonValue::Bool(b)) => *b,
        Some(JsonValue::String(s)) => s.to_lowercase() == "true",
        _ => false,
    }
}

fn any_given(args: &JsonValue, keys: &[&str]) -> bool {
    keys.iter().any(|key| args.get(*key).is_some_and(|v| !v.is_null()))
}

const TEXT_KEYS: [&str; 4] = ["old_string", "old_str", "new_string", "new_str"];
const LINE_KEYS: [&str; 3] = ["lines", "before", "after"];

fn edits_shape(message: String) -> ToolError {
    invalid("edits", "shape", format!("Error: edit {message}"))
}

/// The refusal of `edits` beside another way to say what to change, of which one would be dropped.
fn edits_beside(args: &JsonValue) -> ToolError {
    edits_shape(format!("takes edits of {{old_string, new_string}} with file_path alone (got keys: {})", given_keys(args)))
}

/// The call's `edits` that name text (`{old_string, new_string, replace_all?}`), or `None` when it lists none. An item
/// complete by lines is one, whatever else it carries.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn text_edits(args: &JsonValue) -> Result<Option<Vec<TextEdit<'_>>>, ToolError> {
    let names_text = |item: &JsonValue| any_given(item, &TEXT_KEYS) && !(any_given(item, &["text"]) && any_given(item, &LINE_KEYS));
    let Some(items) = args.get("edits").and_then(JsonValue::as_array).filter(|items| items.iter().any(names_text)) else {
        return Ok(None);
    };
    if any_given(args, &TEXT_KEYS) || any_given(args, &["view", "replace_all", "op", "to"]) {
        return Err(edits_beside(args));
    }
    let mut edits = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        if any_given(item, &LINE_KEYS) || any_given(item, &["text"]) {
            return Err(edits_shape(format!(
                "takes edits all of {{old_string, new_string}} or all of {{lines|before|after, text}}, not both (edits[{i}] has keys: {})",
                given_keys(item)
            )));
        }
        let (old, new) = string_args(item).map_err(|mut e| {
            e.message_for_model = e.message_for_model.replacen("Error: ", &format!("Error: edits[{i}]: "), 1);
            e
        })?;
        if old.is_empty() {
            return Err(edits_shape(format!("edits[{i}] needs a non-empty old_string; a file is created or filled by old_string \"\" outside edits")));
        }
        edits.push(TextEdit { old, new, replace_all: replace_all_arg(item) });
    }
    Ok(Some(edits))
}

fn preserves_trailing_blanks(path: &AbsPath) -> bool {
    let name = path.as_path().to_string_lossy().to_ascii_lowercase();
    name.ends_with(".md") || name.ends_with(".mdx") || name.ends_with(".diff") || name.ends_with(".patch")
}

#[derive(Clone, Copy)]
enum Op {
    Delete,
    Move,
    Overwrite,
}

/// What a call asks for, its arguments read and found to be of one shape.
enum Asked<'a> {
    Lines(LineEdits),
    /// `listed`: the items are the call's `edits`.
    Texts {
        items: Vec<TextEdit<'a>>,
        listed: bool,
    },
    Op(Op),
}

/// The `op` a call names, refused unless the other arguments take that op's shape; `to` is only `move`'s.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn op_arg(args: &JsonValue) -> Result<Option<Op>, ToolError> {
    let present = |key: &str| args.get(key).is_some_and(|v| !v.is_null());
    let op = match args.get("op") {
        None | Some(JsonValue::Null) if present("to") => return Err(invalid("to", "shape", "Error: edit takes `to` only with op \"move\"")),
        None | Some(JsonValue::Null) => return Ok(None),
        Some(JsonValue::String(op)) if op == "delete" => Op::Delete,
        Some(JsonValue::String(op)) if op == "move" => Op::Move,
        Some(JsonValue::String(op)) if op == "overwrite" => Op::Overwrite,
        Some(_) => return Err(invalid("op", "enum", "Error: edit op must be \"delete\", \"move\" or \"overwrite\"")),
    };
    let (takes, complete, shape) = match op {
        Op::Delete => ("", true, "op \"delete\" takes file_path only"),
        Op::Move => ("to", arg_str(args, "to").is_some_and(|to| !mixdog_js::js_trim(to).is_empty()), "op \"move\" takes file_path and to"),
        Op::Overwrite => ("new_string", arg_str(args, "new_string").is_some(), "op \"overwrite\" takes file_path and new_string (the whole new content)"),
    };
    let stray = ["old_string", "old_str", "new_string", "new_str", "replace_all", "to"].into_iter().any(|key| key != takes && present(key));
    if stray || !complete {
        return Err(invalid("op", "shape", format!("Error: edit {shape} (got keys: {})", given_keys(args))));
    }
    Ok(Some(op))
}

/// The whole of an existing file and its text, refused as `edit` refuses it.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn read_text(ctx: &ToolContext, abs: &AbsPath, full: &str) -> Result<(Vec<u8>, String, Codec), ToolError> {
    let bytes = match guarded(ctx, "edit", ctx.files.read(ctx.io.interactive, abs.clone(), ReadRange::default())).await? {
        Ok(b) => b.bytes,
        Err(e) if e.kind == FsErrorKind::NotFound => {
            return Err(missing_file(full));
        }
        Err(e) if e.kind == FsErrorKind::IsADirectory => {
            return Err(unreadable(full, "EISDIR: illegal operation on a directory, read"));
        }
        // Node `readEditTarget`: the failed read's own message (a file held open without sharing is EBUSY;
        // a denied read is EPERM on Windows, as libuv names ERROR_ACCESS_DENIED, and EACCES elsewhere).
        Err(e) => return Err(unreadable(full, &read_message(&e, abs.as_path()))),
    };
    let (content, codec) = decode_text(&bytes).map_err(|reason| {
        fail(
            ToolErrorCode::NotText { reason },
            format!(
                "Error: cannot edit {}: its bytes are not decidable text (invalid UTF-8, malformed UTF-16 with an odd trailing byte, or NUL bytes without a consistent UTF-16 pattern), so any edit would alter bytes outside the replacement. Convert the encoding first.",
                fwd(abs.as_path())
            ),
        )
    })?;
    Ok((bytes, content, codec))
}

/// The identity on disk of `abs` now.
async fn version_now(ctx: &ToolContext, abs: &AbsPath) -> Option<FileVersion> {
    ctx.files.stat(ctx.io.interactive, abs.clone()).await.ok().and_then(|stat| FileVersion::of(&stat))
}

/// The stat of `abs`, refused as `edit` refuses a target it cannot read.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn stat_target(ctx: &ToolContext, abs: &AbsPath, full: &str) -> Result<FileStat, ToolError> {
    match guarded(ctx, "edit", ctx.files.stat(ctx.io.interactive, abs.clone())).await? {
        Ok(stat) => Ok(stat),
        Err(e) if e.kind == FsErrorKind::NotFound => Err(missing_file(full)),
        Err(e) => Err(unreadable(full, &read_message(&e, abs.as_path()))),
    }
}

/// The stat of `abs`, which an op needs to be an existing regular file.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn existing_file(ctx: &ToolContext, abs: &AbsPath, full: &str) -> Result<FileStat, ToolError> {
    let stat = stat_target(ctx, abs, full).await?;
    if stat.kind == EntryKind::File { Ok(stat) } else { Err(unreadable(full, "not a regular file")) }
}

impl EditTool {
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    fn asked<'a>(&self, args: &'a JsonValue) -> Result<Asked<'a>, ToolError> {
        if let Some(items) = text_edits(args)? {
            return Ok(Asked::Texts { items, listed: true });
        }
        if self.views().is_some() {
            if let Some(edits) = line_edits(args)? {
                return Ok(Asked::Lines(edits));
            }
        } else {
            if any_given(args, &["edits"]) {
                if any_given(args, &TEXT_KEYS) || any_given(args, &["replace_all", "op", "to"]) {
                    return Err(edits_beside(args));
                }
                let by_lines = |item: &JsonValue| any_given(item, &LINE_KEYS) || any_given(item, &["text"]);
                if !args["edits"].as_array().is_some_and(|items| items.iter().any(by_lines)) {
                    return Err(edits_shape("needs edits: [{old_string, new_string, replace_all?}]".to_owned()));
                }
            }
            if any_given(args, &["edits", "view"]) && !any_given(args, &["old_string", "old_str", "op"]) {
                return Err(invalid(
                    "edits",
                    "off",
                    "Error: edit by lines is off (setting agent.lineEdit.enabled; a change applies once Mixdog restarts); change the file with old_string/new_string",
                ));
            }
        }
        if let Some(op) = op_arg(args)? {
            return Ok(Asked::Op(op));
        }
        let (old, new) = string_args(args)?;
        Ok(Asked::Texts { items: vec![TextEdit { old, new, replace_all: replace_all_arg(args) }], listed: false })
    }

    /// The call's `file_path`; an empty one is no target (Node tests the argument's truthiness).
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    fn target<'a>(&self, ctx: &ToolContext, args: &'a JsonValue) -> Result<&'a str, ToolError> {
        target_arg(args).ok_or_else(|| invalid("file_path", "required", crate::foreign::refusal(ctx.options.called_as.as_deref().unwrap_or(&self.spec.name))))
    }

    /// The file deleted, moved to `to`, or overwritten with `new_string`. A delete or a move runs as `apply_patch` runs one.
    async fn call_op(&self, ctx: &ToolContext, args: &JsonValue, op: Op) -> ToolOutcome {
        let abs = resolve_write_target(ctx, self.target(ctx, args)?).await?;
        let shown = display_path(abs.as_path(), &ctx.cwd);
        let full = abs.as_path().display().to_string();
        let (text, warnings, locked) = match op {
            Op::Overwrite => return self.overwrite(ctx, abs, shown, &full, arg_str(args, "new_string").unwrap_or_default()).await,
            Op::Delete => {
                let locked = lock_edit_target(ctx, &abs).await?;
                existing_file(ctx, &abs, &full).await?;
                let warnings = super::patch::delete_or_move(ctx, self.state.clone(), &abs, None).await?;
                (format!("Deleted {shown}"), warnings, locked)
            }
            Op::Move => {
                let dest = resolve_write_target(ctx, arg_str(args, "to").unwrap_or_default()).await?;
                // Both paths are held before either changes, as `apply_patch` holds a rename's.
                let locked = lock_patch_targets(ctx, &[abs.clone(), dest.clone()]).await?;
                existing_file(ctx, &abs, &full).await?;
                let warnings = super::patch::delete_or_move(ctx, self.state.clone(), &abs, Some(&dest)).await?;
                (format!("Moved {shown} → {}", display_path(dest.as_path(), &ctx.cwd)), warnings, locked)
            }
        };
        drop(locked);
        Ok(with_card_diff(ctx, text_output(format!("{text}{warnings}"))))
    }

    /// The identity on disk of `abs` before an edit (`was`) and now, by which the rows searches showed of it are kept;
    /// neither while line edits are off.
    async fn versions(&self, ctx: &ToolContext, abs: &AbsPath, was: Option<FileVersion>) -> (Option<FileVersion>, Option<FileVersion>) {
        if self.views().is_none() {
            return (None, None);
        }
        (was, version_now(ctx, abs).await)
    }

    /// `new_string` as the whole content of an existing file, committed as an `edit` that matched all of it.
    async fn overwrite(&self, ctx: &ToolContext, abs: AbsPath, shown: String, full: &str, new: &str) -> ToolOutcome {
        let locked = lock_edit_target(ctx, &abs).await?;
        let stat = stat_target(ctx, &abs, full).await?;
        let was = FileVersion::of(&stat);
        let pre = self.state.as_ref().and(was);
        let (bytes, content, codec) = read_text(ctx, &abs, full).await?;
        let next = super::edit_plan::whole_file_eol(&content, new);
        let after = encode_text(&next, codec);
        let written = self.written_digest(&after);
        let before = std::sync::Arc::new(content);
        let mut output = text_output(format!("Updated {shown} (whole file)"));
        output.edit_before = Some(std::sync::Arc::clone(&before));
        let mut out = commit_replacement(ctx, self.state.as_deref(), &abs, full, Observed { stat, bytes, pre }, after, output).await?;
        let versions = self.versions(ctx, &abs, was).await;
        drop(locked);
        self.tag_written(ctx, &abs, &shown, Some(before.as_str()), &next, written, versions, None, &mut out);
        Ok(finish_edit_syntax(ctx, abs, shown, Some(before), next, out).await)
    }
}

#[async_trait]
impl Tool for EditTool {
    fn spec(&self) -> &ToolSpec {
        if self.views().is_some() { &self.line_spec } else { &self.spec }
    }

    /// What the edit refuses is judged as it was sent.
    fn settled_args(&self, args: &JsonValue) -> JsonValue {
        let Ok(asked) = self.asked(args) else { return args.clone() };
        let text = |edit: &TextEdit<'_>| serde_json::json!({ "old_string": edit.old, "new_string": edit.new, "replace_all": edit.replace_all });
        let mut settled = match asked {
            Asked::Texts { items, listed: true } => serde_json::json!({ "edits": items.iter().map(text).collect::<Vec<_>>() }),
            Asked::Texts { items, .. } => text(&items[0]),
            Asked::Op(op) => {
                let (name, key) = match op {
                    Op::Delete => ("delete", None),
                    Op::Move => ("move", Some("to")),
                    Op::Overwrite => ("overwrite", Some("new_string")),
                };
                let mut settled = serde_json::json!({ "op": name });
                if let Some(key) = key {
                    settled[key] = args[key].clone();
                }
                settled
            }
            Asked::Lines(edits) => {
                let items: Vec<JsonValue> = edits.ops.iter().map(LineOp::argument).collect();
                let mut settled = serde_json::json!({ "edits": items });
                if let Some(view) = edits.view {
                    settled["view"] = view.unwrap_or_else(|given| given).into();
                }
                settled
            }
        };
        if let Some(target) = target_arg(args) {
            settled["file_path"] = target.into();
        }
        settled
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let (items, in_list) = match self.asked(&args)? {
            Asked::Lines(edits) => {
                let views = self.views().expect("line edits are read only while views are kept");
                return self.call_lines(ctx, &args, views, edits).await;
            }
            Asked::Op(op) => return self.call_op(ctx, &args, op).await,
            Asked::Texts { items, listed } => (items, listed),
        };
        // Empty only in a call without `edits`.
        let TextEdit { old, new, .. } = items[0];
        let abs = resolve_write_target(ctx, self.target(ctx, &args)?).await?;
        let shown = display_path(abs.as_path(), &ctx.cwd);
        let full = abs.as_path().display().to_string();

        let locked = lock_edit_target(ctx, &abs).await?;
        let stat = match guarded(ctx, "edit", ctx.files.stat(ctx.io.interactive, abs.clone())).await? {
            Ok(stat) => stat,
            Err(e) if e.kind == FsErrorKind::NotFound && old.is_empty() => {
                let mut out = create(ctx, self.state.as_deref(), &abs, &shown, &full, new).await?;
                drop(locked);
                self.tag_written(ctx, &abs, &shown, None, new, self.written_digest(new.as_bytes()), (None, None), None, &mut out);
                return Ok(finish_edit_syntax(ctx, abs, shown, None, new.to_owned(), out).await);
            }
            Err(e) if e.kind == FsErrorKind::NotFound => return Err(missing_file(&full)),
            Err(e) => return Err(unreadable(&full, &read_message(&e, abs.as_path()))),
        };
        let was = FileVersion::of(&stat);
        let pre = self.state.as_ref().and(was);
        let (bytes, content, codec) = read_text(ctx, &abs, &full).await?;
        if old.is_empty() {
            if !content.is_empty() {
                return Err(fail(
                    ToolErrorCode::Conflict { matches: 0 },
                    format!(
                        "Error: cannot create {full}: file exists: to replace it entirely pass its current content as old_string (read it first); to change part, pass that part as old_string with the replacement as new_string"
                    ),
                ));
            }
            if new.is_empty() {
                return Err(fail(ToolErrorCode::Conflict { matches: 0 }, format!("Error: cannot create {full}: file exists (already empty)")));
            }
            let after = encode_text(new, codec);
            let written = self.written_digest(&after);
            let observed = Observed { stat, bytes, pre };
            let mut out =
                commit_replacement(ctx, self.state.as_deref(), &abs, &full, observed, after, text_output(format!("Updated {shown} (filled empty file)")))
                    .await?;
            let versions = self.versions(ctx, &abs, was).await;
            drop(locked);
            self.tag_written(ctx, &abs, &shown, Some(content.as_str()), new, written, versions, None, &mut out);
            return Ok(finish_edit_syntax(ctx, abs, shown, Some(std::sync::Arc::new(content)), new.to_owned(), out).await);
        }
        let utf8 = codec.encoding == Encoding::Utf8;
        let occurrence = ctx.options.edit_occurrence;
        let replaced = replace_each(&content, preserves_trailing_blanks(&abs), &items, in_list, utf8, occurrence, Some(&shown), self.views().is_some())?;
        if in_list && replaced.text == content {
            return Err(fail(ToolErrorCode::Conflict { matches: 0 }, format!("Error: the edits leave {full} unchanged")));
        }
        let (next, applied) = (replaced.text, replaced.count);
        let after = encode_text(&next, codec);
        let written = self.written_digest(&after);
        let observed = Observed { stat, bytes, pre };
        let note = if replaced.typographic { " (matched after typographic normalization)" } else { "" };
        let text = format!("Updated {shown} ({applied} replacement{}){note}", if applied == 1 { "" } else { "s" });
        let before_arc = std::sync::Arc::new(content);
        let mut output = text_output(text);
        output.edit_before = Some(std::sync::Arc::clone(&before_arc));
        let mut out = commit_replacement(ctx, self.state.as_deref(), &abs, &full, observed, after, output).await?;
        let versions = self.versions(ctx, &abs, was).await;
        drop(locked);
        self.tag_written(ctx, &abs, &shown, Some(before_arc.as_str()), &next, written, versions, Some(&replaced.splices), &mut out);
        Ok(finish_edit_syntax(ctx, abs, shown, Some(before_arc), next, out).await)
    }
}

/// Runs or defers the post-edit syntax check after the edit lock has been dropped.
async fn finish_edit_syntax(
    ctx: &ToolContext,
    path: AbsPath,
    shown: String,
    before: Option<std::sync::Arc<String>>,
    after: String,
    mut output: ToolOutput,
) -> ToolOutput {
    if ctx.options.defer_edit_syntax_check {
        if output.edit_before.is_none() {
            output.edit_before = Some(before.unwrap_or_else(|| std::sync::Arc::new(String::new())));
        }
        if mixdog_graph::syntax::is_supported_path(path.as_path()) && after.len() <= mixdog_graph::syntax::MAX_SYNTAX_CHECK_BYTES {
            output.edit_syntax = Some(EditSyntaxCheck { path, shown, after: std::sync::Arc::new(after) });
        }
        return output;
    }
    let before_str = before.map(|arc| (*arc).clone());
    if let Some(warning) = check_edit_syntax(ctx, path, shown, before_str, after).await {
        append_syntax_warning(&mut output, &warning);
    }
    output
}

struct Observed {
    stat: FileStat,
    bytes: Vec<u8>,
    pre: Option<FileVersion>,
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn commit_replacement(
    ctx: &ToolContext,
    state: Option<&ReadState>,
    abs: &AbsPath,
    full: &str,
    observed: Observed,
    after: Vec<u8>,
    output: ToolOutput,
) -> ToolOutcome {
    let Observed { stat, bytes, pre } = observed;
    let before_mode = if ctx.review.is_some() { super::patch_review::file_mode(ctx, abs).await } else { None };
    write_checked(ctx, abs, full, after.clone(), WritePrecondition::FileEquals { stat, bytes: bytes.clone() }).await?;
    if let Some(state) = state {
        note_edit(ctx, state, abs, pre, &after).await;
    }
    Ok(committed_edit(ctx, abs, ReviewContent::bytes(bytes), before_mode, after, Vec::new(), output).await)
}

fn missing_file(full: &str) -> ToolError {
    fail(ToolErrorCode::NotFound { target: full.to_owned() }, format!("Error: cannot read {full} (file does not exist; pass an empty old_string to create it)"))
}

fn unreadable(full: &str, why: &str) -> ToolError {
    fail(ToolErrorCode::Io { os_code: None }, format!("Error: cannot read {full} ({why})"))
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn write_checked(ctx: &ToolContext, abs: &AbsPath, full: &str, content: Vec<u8>, precondition: WritePrecondition) -> Result<(), ToolError> {
    let created = matches!(precondition, WritePrecondition::Absent);
    let request = WriteRequest { path: abs.clone(), content, precondition };
    match write_guarded(ctx, "edit", request).await? {
        Ok(_) => Ok(()),
        Err(e) if matches!(e.kind, FsErrorKind::PreconditionFailed { .. }) => {
            let why = if created { "was created concurrently; read it before editing" } else { STALE_DURING_EDIT };
            Err(fail(ToolErrorCode::Stale { expected: full.to_owned(), actual: "changed".to_owned() }, format!("Error: {full} {why}")))
        }
        // Node `createEditTarget` writes with the in-process `atomicWrite`, whose message the adapter
        // wraps as `edit failed (…)` (`tryExecuteExternalToolAdapter`).
        Err(e) if created => Err(fs_failure_worded(&e, full, format!("Error: edit failed ({})", write_message(&e, abs.as_path())))),
        Err(e) => Err(fs_failure(&e, full)),
    }
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn create(ctx: &ToolContext, state: Option<&ReadState>, abs: &AbsPath, shown: &str, full: &str, new: &str) -> ToolOutcome {
    let created_dirs = if ctx.review.is_some() { super::patch_review::missing_ancestor_dirs(ctx, abs).await } else { Vec::new() };
    if let Some(parent) = abs.as_path().parent().and_then(|p| AbsPath::new(p.to_path_buf())) {
        // Node `createEditTarget`: a parent that cannot be made is surfaced by the write.
        let _ = guarded(ctx, "edit", ctx.files.create_dir(ctx.io.durability, parent, true)).await?;
    }
    write_checked(ctx, abs, full, new.as_bytes().to_vec(), WritePrecondition::Absent).await?;
    if let Some(state) = state {
        note_edit(ctx, state, abs, None, new.as_bytes()).await;
    }
    Ok(committed_edit(
        ctx,
        abs,
        ReviewContent::Absent,
        None,
        new.as_bytes().to_vec(),
        created_dirs,
        text_output(format!("Created {shown} ({} bytes)", new.len())),
    )
    .await)
}

/// The tool names of other agent CLIs that [`WriteTool`] answers to (`WRITE_NAMES`).
const WRITE_ALIASES: [&str; 2] = ["create_file", "createfile"];

/// `write` and its foreign spellings (`adaptWrite`): the whole content of a file, written where it is or created. It is not in
/// any tool list: a model trained on another CLI calls it by that CLI's name, and Node's executor answers the call.
pub struct WriteTool {
    spec: ToolSpec,
    state: Option<std::sync::Arc<ReadState>>,
}

impl WriteTool {
    pub fn new() -> Self {
        let spec = ToolSpec {
            name: "write".to_owned(),
            title: None,
            aliases: WRITE_ALIASES.iter().map(|name| (*name).to_owned()).collect(),
            description: "Write the whole content of one file, creating it when it is missing.".to_owned(),
            trigger: None,
            public: false,
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "file_path": { "type": "string" },
                    "contents": { "type": "string" },
                    "content": { "type": "string" },
                    "file_text": { "type": "string" }
                }
            }),
            annotations: mixdog_core_api::domain::tool::ToolAnnotations {
                read_only_hint: Some(false),
                destructive_hint: Some(true),
                idempotent_hint: Some(false),
                open_world_hint: Some(false),
                ..Default::default()
            },
            parallel_safe: false,
            exclusive_with: vec![mixdog_core_api::domain::tool::ToolGroup("fs-write".to_owned())],
        };
        Self { spec, state: None }
    }

    /// The read state shared with `read`, keyed by the call's thread.
    #[must_use]
    pub fn with_state(mut self, state: std::sync::Arc<ReadState>) -> Self {
        self.state = Some(state);
        self
    }
}

impl Default for WriteTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for WriteTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let not_adapted = || invalid("path", "required", crate::foreign::refusal(ctx.options.called_as.as_deref().unwrap_or(&self.spec.name)));
        let contents = ["contents", "content", "file_text"]
            .iter()
            .find_map(|key| args.get(*key).filter(|v| !v.is_null()))
            .and_then(JsonValue::as_str)
            .ok_or_else(not_adapted)?;
        let raw = args
            .get("path")
            .filter(|v| !v.is_null())
            .or_else(|| args.get("file_path"))
            .and_then(JsonValue::as_str)
            .filter(|p| !p.is_empty())
            .ok_or_else(not_adapted)?;
        let abs = resolve_write_target(ctx, raw).await?;
        let full = abs.as_path().display().to_string();
        let _locked = lock_edit_target(ctx, &abs).await?;
        let stat = ctx.files.stat(ctx.io.interactive, abs.clone()).await.ok();
        // Node tests existence (existsSync), not readability: a target that cannot be read is still "Updated".
        let existed = stat.is_some();
        let size = stat.as_ref().map(|s| s.len);
        let pre = self.state.as_ref().and(stat.and_then(|s| FileVersion::of(&s)));
        // A file that exists but could not be read has no pre-image: the review lists it as changed and offers no undo.
        let before = if ctx.review.is_some() {
            match (ctx.files.read(ctx.io.interactive, abs.clone(), ReadRange::default()).await, size) {
                (Ok(read), _) => ReviewContent::bytes(read.bytes),
                (Err(_), Some(size)) => ReviewContent::Omitted { size, reason: Some("unreadable".to_owned()) },
                (Err(_), None) => ReviewContent::Absent,
            }
        } else {
            ReviewContent::Absent
        };
        let before_mode = if ctx.review.is_some() && existed { super::patch_review::file_mode(ctx, &abs).await } else { None };
        let created_dirs = if ctx.review.is_some() && !existed { super::patch_review::missing_ancestor_dirs(ctx, &abs).await } else { Vec::new() };
        if let Some(parent) = abs.as_path().parent().and_then(|p| AbsPath::new(p.to_path_buf())) {
            let _ = guarded(ctx, "write", ctx.files.create_dir(ctx.io.durability, parent, true)).await?;
        }
        let request = WriteRequest { path: abs.clone(), content: contents.as_bytes().to_vec(), precondition: WritePrecondition::Unconditional };
        write_guarded(ctx, "write", request)
            .await?
            .map_err(|e| fs_failure_worded(&e, &full, format!("Error: write failed ({})", write_message(&e, abs.as_path()))))?;
        if let Some(state) = &self.state {
            note_edit(ctx, state, &abs, pre, contents.as_bytes()).await;
        }
        let text = format!("{} {full} ({} bytes)", if existed { "Updated" } else { "Created" }, contents.len());
        Ok(committed_edit(ctx, &abs, before, before_mode, contents.as_bytes().to_vec(), created_dirs, text_output(text)).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_trailing_blanks_for_markdown_and_diff_extensions() {
        let base = std::env::temp_dir();
        for name in ["README.md", "doc.mdx", "change.diff", "change.patch", "CHANGE.DIFF"] {
            let abs = AbsPath::new(base.join(name)).unwrap();
            assert!(preserves_trailing_blanks(&abs), "{name}");
        }
        for name in ["main.rs", "app.ts", "notes.txt"] {
            let abs = AbsPath::new(base.join(name)).unwrap();
            assert!(!preserves_trailing_blanks(&abs), "{name}");
        }
    }
}
