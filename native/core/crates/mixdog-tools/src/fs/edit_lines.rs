//! `edit` by lines: replacements and inserts named by line numbers of a view (`view`), placed in the file as it is now.
//! The writing, review and checks are `edit`'s own (`edit.rs`).

use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;

use super::common::given_keys;
use super::common::invalid;
use super::common::output_max_bytes;
use super::edit_plan::Side;
use super::edit_plan::unnumbered;
use super::view::CONTEXT_ROWS;
use super::view::Lines;
use super::view::Place;
use super::view::View;
use super::view::estimate;
use super::view::is_view_header;
use super::view::locate;

/// What `edit`'s description adds while the line-edit setting is on.
const EDIT_NOTE: &str = " By lines: edits=[{lines:[first,last]|before:n|after:n, text}], inclusive numbers of whole rows shown by read, grep, code_graph bodies or edit in an earlier response; pass view for [path#TAG]. Text replaces those lines (\"\" deletes).";
/// What `read`'s description adds while the line-edit setting is on.
pub const READ_NOTE: &str = " `[path#TAG]` names the view edit takes line numbers from.";

/// `edit`'s definition while the line-edit setting is on.
pub(super) fn edit_line_spec(base: &ToolSpec) -> ToolSpec {
    let mut spec = ToolSpec { description: format!("{}{EDIT_NOTE}", base.description), ..base.clone() };
    if let Some(properties) = spec.input_schema.get_mut("properties").and_then(JsonValue::as_object_mut) {
        properties.insert(
            "view".to_owned(),
            serde_json::json!({ "type": "string", "description": "The TAG of the [path#TAG] line the line numbers come from (an edit's or refusal's stands below its rows); with it the lines are followed through this session's own edits and, after the file changed otherwise, found again where their text or the lines right beside them still tell which they are. Without it the numbers are those earlier responses' reads, searches and edits showed, and a line that has moved or changed since is refused." }),
        );
        // An item is of one form or the other; which keys it needs is told by the call's own refusal, as not every
        // provider takes a schema of alternatives.
        if let Some(item) = properties.get_mut("edits").and_then(|edits| edits.get_mut("items")).and_then(JsonValue::as_object_mut) {
            item.shift_remove("required");
            if let Some(keys) = item.get_mut("properties").and_then(JsonValue::as_object_mut) {
                let line = |minimum: u64| serde_json::json!({ "type": "integer", "minimum": minimum });
                keys.insert("lines".to_owned(), serde_json::json!({ "type": "array", "items": line(1), "minItems": 1, "maxItems": 2 }));
                keys.insert("before".to_owned(), line(1));
                keys.insert("after".to_owned(), line(0));
                keys.insert("text".to_owned(), serde_json::json!({ "type": "string" }));
            }
        }
    }
    spec
}

/// `read`'s definition while the line-edit setting is on.
pub(super) fn read_line_spec(base: &ToolSpec) -> ToolSpec {
    ToolSpec { description: format!("{}{READ_NOTE}", base.description), ..base.clone() }
}

/// What one entry of `edits` does, in the view's line numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Lines `start..=end` become the text.
    Replace { start: u64, end: u64 },
    /// The text goes before or after line `anchor`; after line 0 is the top of the file.
    Insert { anchor: u64, after: bool },
}

impl Kind {
    /// The gap after which this entry writes, for an insert (0 is the top).
    fn gap(self) -> Option<u64> {
        match self {
            Self::Insert { anchor, after: true } => Some(anchor),
            Self::Insert { anchor, after: false } => Some(anchor - 1),
            Self::Replace { .. } => None,
        }
    }

    /// The view lines the entry names: its range, or its anchor.
    pub(super) fn span(self) -> (u64, u64) {
        match self {
            Self::Replace { start, end } => (start, end),
            Self::Insert { anchor, .. } => (anchor, anchor),
        }
    }

    fn describe(self) -> String {
        match self {
            Self::Replace { start, end } if start == end => format!("line {start}"),
            Self::Replace { start, end } => format!("lines {start}-{end}"),
            Self::Insert { anchor: 0, .. } => "the top".to_owned(),
            Self::Insert { anchor, after: true } => format!("after line {anchor}"),
            Self::Insert { anchor, after: false } => format!("before line {anchor}"),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct LineOp {
    pub kind: Kind,
    /// The new lines, without line breaks.
    pub text: Vec<String>,
}

impl LineOp {
    /// The entry of `edits` this is read from, in the form the schema declares.
    pub(super) fn argument(&self) -> JsonValue {
        let text = self.text.join("\n");
        match self.kind {
            Kind::Replace { start, end } => serde_json::json!({ "lines": [start, end], "text": text }),
            Kind::Insert { anchor, after: true } => serde_json::json!({ "after": anchor, "text": text }),
            Kind::Insert { anchor, after: false } => serde_json::json!({ "before": anchor, "text": text }),
        }
    }
}

/// A call's `view` (`None` when it names none; `Err` holds one that is not a tag) and its `edits`.
pub(super) struct LineEdits {
    pub view: Option<Result<String, String>>,
    pub ops: Vec<LineOp>,
}

fn int(value: &JsonValue) -> Option<u64> {
    value.as_u64().or_else(|| value.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f < 9.007_199_254_740_992e15).map(|f| f as u64))
}

/// The lines of an entry's `text`: `""` is none; one final line break ends the last line instead of adding an empty one.
fn text_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    body.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned()).collect()
}

fn shape(message: String) -> ToolError {
    invalid("edits", "shape", format!("Error: edit {message}"))
}

/// The call's line edits, or `None` when it names neither `view` nor `edits`.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) fn line_edits(args: &JsonValue) -> Result<Option<LineEdits>, ToolError> {
    let present = |key: &str| args.get(key).is_some_and(|v| !v.is_null());
    if !present("view") && !present("edits") {
        return Ok(None);
    }
    if ["old_string", "old_str", "new_string", "new_str", "replace_all", "op", "to"].into_iter().any(present) {
        return Err(shape(format!("takes either view and edits or old_string/new_string/op, not both (got keys: {})", given_keys(args))));
    }
    let Some(items) = args.get("edits").and_then(JsonValue::as_array).filter(|items| !items.is_empty()) else {
        return Err(shape("needs edits: [{lines:[a,b]|before:n|after:n, text}] or [{old_string, new_string}]".to_owned()));
    };
    let view = match args.get("view") {
        None | Some(JsonValue::Null) => None,
        Some(given) => {
            let raw = given.as_str().map_or_else(|| given.to_string(), str::to_owned);
            Some(super::view::parse_tag(&raw).ok_or(raw))
        }
    };
    let mut ops = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let wrong = || shape(format!("edits[{i}] needs one of lines:[a,b], before:n or after:n, and text; or old_string and new_string"));
        let Some(text) = item.get("text").and_then(JsonValue::as_str) else { return Err(wrong()) };
        let named: Vec<&str> = ["lines", "before", "after"].into_iter().filter(|key| item.get(*key).is_some_and(|v| !v.is_null())).collect();
        let kind = match named.as_slice() {
            ["lines"] => {
                let (start, end) = match &item["lines"] {
                    JsonValue::Array(pair) if pair.len() == 1 => (int(&pair[0]), int(&pair[0])),
                    JsonValue::Array(pair) if pair.len() == 2 => (int(&pair[0]), int(&pair[1])),
                    single => (int(single), int(single)),
                };
                match (start, end) {
                    (Some(start), Some(end)) if start >= 1 && end >= start => Kind::Replace { start, end },
                    (Some(start), Some(end)) if end >= 1 => {
                        return Err(shape(format!(
                            "edits[{i}].lines [{start}, {end}]: the second number is the last line, not a count; for {end} lines from {start} use [{start}, {}]",
                            start + end - 1
                        )));
                    }
                    _ => return Err(shape(format!("edits[{i}].lines must be [first, last] with 1 <= first <= last"))),
                }
            }
            ["before"] => match int(&item["before"]).filter(|n| *n >= 1) {
                Some(anchor) => Kind::Insert { anchor, after: false },
                None => return Err(shape(format!("edits[{i}].before must be a line number >= 1"))),
            },
            ["after"] => match int(&item["after"]) {
                Some(anchor) => Kind::Insert { anchor, after: true },
                None => return Err(shape(format!("edits[{i}].after must be a line number >= 0"))),
            },
            _ => return Err(wrong()),
        };
        let text = text_lines(text);
        if matches!(kind, Kind::Insert { .. }) && text.is_empty() {
            return Err(shape(format!("edits[{i}] inserts no text")));
        }
        ops.push(LineOp { kind, text });
    }
    if let Some(message) = overlap(ops.iter().map(|op| op.kind).collect::<Vec<_>>().as_slice(), |k| k.describe()) {
        return Err(shape(message));
    }
    Ok(Some(LineEdits { view, ops }))
}

/// Two entries that write the same lines, or an insert inside a replaced range, in the coordinates `kinds` share.
fn overlap(kinds: &[Kind], describe: impl Fn(Kind) -> String) -> Option<String> {
    let mut replaced: Vec<(u64, u64, Kind)> =
        kinds.iter().filter_map(|k| if let Kind::Replace { start, end } = *k { Some((start, end, *k)) } else { None }).collect();
    replaced.sort_by_key(|(start, end, _)| (*start, *end));
    for pair in replaced.windows(2) {
        if pair[1].0 <= pair[0].1 {
            return Some(format!("edits overlap: {} and {}", describe(pair[0].2), describe(pair[1].2)));
        }
    }
    for kind in kinds {
        let Some(gap) = kind.gap() else { continue };
        if let Some((_, _, range)) = replaced.iter().find(|(start, end, _)| *start <= gap && gap < *end) {
            return Some(format!("edits overlap: {} falls inside {}", describe(*kind), describe(*range)));
        }
    }
    None
}

/// One entry placed in the current file: lines `start..end` (0-based, half-open; `start == end` for an insert) become
/// `text`.
#[derive(Clone, Debug)]
pub(super) struct Mapped {
    pub start: usize,
    pub end: usize,
    pub insert: bool,
    pub text: Vec<String>,
}

/// A call's entries placed in the current file, or why it is refused and the current rows that let a resend succeed
/// (`whole`: the runs among them shown unclipped).
pub(super) enum Planned {
    Apply(Vec<Mapped>),
    Refuse { reasons: Vec<String>, spans: Vec<(u64, u64)>, whole: Vec<(u64, u64)>, known: bool },
}

/// Why a call has no view to take its line numbers from.
#[derive(Clone, Copy)]
pub(super) enum NoView<'a> {
    /// The call names none, and the file's newest read view is not of the file's bytes now; its tag, if there is one.
    Missing(Option<&'a str>),
    /// The call names none, and the session holds no read view of the file, only views of edits' results or refusals.
    NotRead,
    /// The call names none, and its caller does not number its responses, so no read is known to have reached the model
    /// before it; the tag of the file's newest read view.
    Unnumbered(&'a str),
    /// Its `view` is not a tag.
    NotATag(&'a str),
    /// The session holds no view under the tag.
    Unknown(&'a str),
    /// The view was evicted for later ones and the file has changed since it showed that text.
    Changed(&'a str),
}

/// Places `ops`, numbered in `view`, in `cur`. `by_name`: the call named the view; otherwise it is the file as it is now,
/// holding only the rows earlier responses delivered that still stand at their numbers, and only those may be named.
/// `via`: where the view's lines stand in `cur` as the session's own edits left them ([`ViewStore::via`]).
pub(super) fn plan(view: Result<&View, NoView<'_>>, by_name: bool, path: &str, cur: &Lines, via: Option<&[Option<usize>]>, ops: &[LineOp]) -> Planned {
    let last = cur.len() as u64;
    let clamp = |a: u64, b: u64| (a.min(last.max(1)), b.min(last).max(a.min(last.max(1)).saturating_sub(1)));
    let view = match view {
        Ok(view) => view,
        Err(why) => {
            let reason = no_view_reason(why, path);
            let spans: Vec<(u64, u64)> = ops
                .iter()
                .map(|op| match op.kind {
                    Kind::Replace { start, end } => clamp(start, end),
                    Kind::Insert { anchor, .. } => clamp(anchor.max(1), anchor.max(1)),
                })
                .collect();
            let whole = whole_within(cur, &spans, output_max_bytes());
            return Planned::Refuse { reasons: vec![reason], spans, whole, known: false };
        }
    };
    let tag = &view.tag;
    let len = view.lines.len() as u64;
    let mut reasons = Vec::new();
    let mut spans = Vec::new();
    // The current lines each entry names (its range, or its anchor), which a refusal shows whole.
    let mut named = Vec::new();
    let mut clipped = Vec::new();
    let mut mapped = Vec::new();
    let mut moved = Vec::new();
    // How far each run told apart only by the lines beside it moved: they are taken where they moved together.
    let mut shifts = Vec::new();
    // The output budget the rows of a refusal share.
    let mut room = output_max_bytes();
    for op in ops {
        let describe = op.kind.describe();
        // The view lines the entry names (empty for the top) and the gap side of an insert.
        let (a, b) = match op.kind {
            Kind::Replace { start, end } => (start, end),
            Kind::Insert { anchor: 0, .. } => (1, 0),
            Kind::Insert { anchor, .. } => (anchor, anchor),
        };
        if b > len {
            reasons.push(format!("{describe} of #{tag} is past its end ({len} lines)"));
            spans.push(clamp(a, b));
            named.push(clamp(a, b));
            continue;
        }
        let place = if a > b { Place::At(a as usize - 1) } else { locate(&view.lines, cur, via, a as usize, b as usize) };
        let count = (b + 1 - a) as usize;
        // Where the named lines stand now: their place, each place they may be (as many as the budget shows), or a guess.
        let guess = || {
            let begin = estimate(&view.lines, cur, via, a as usize, b as usize).map_or(a, |p| p as u64 + 1);
            clamp(begin, begin + (b - a))
        };
        let heres: Vec<(u64, u64)> = match &place {
            Place::At(p) | Place::Near(p) => vec![((p + 1) as u64, (p + count) as u64)],
            Place::Gone | Place::Edited => vec![guess()],
            Place::Ambiguous(at) => {
                let mut runs = Vec::new();
                for &p in at {
                    let run = ((p + 1) as u64, (p + count) as u64);
                    let cost = rows_cost(cur, run);
                    if cost > room {
                        break;
                    }
                    room -= cost;
                    runs.push(run);
                }
                // The place the view had them is shown too: the lines meant may be the ones that changed there.
                let old = guess();
                if !runs.contains(&old) {
                    runs.push(old);
                }
                runs
            }
        };
        let here = heres[0];
        if a <= b {
            named.extend(heres.iter().copied());
        }
        let unshown = |what: String, one: bool| {
            if view.changed {
                return format!(
                    "without view the line numbers are those of {path}'s newest read view, #{tag}, and the file has changed since it showed that text so that {what} is no longer the line shown: name the view they come from (a named view's lines are followed through this session's edits), or take them from the rows below"
                );
            }
            let (was, at) = if one { ("was", "that number") } else { ("were", "those numbers") };
            let newest = if by_name { String::new() } else { format!(", {path} as earlier responses delivered it,") };
            let by = "a read, a search or an edit";
            format!(
                "{what} of #{tag}{newest} {was} not shown at {at} by {by} (for a line an edit moved since, name the view its number comes from); check the rows below"
            )
        };
        match op.kind {
            Kind::Replace { start, end } if !view.shows(start, end) => reasons.push(unshown(describe.clone(), start == end)),
            Kind::Insert { anchor, .. } if anchor >= 1 && !view.shows(anchor, anchor) => reasons.push(unshown(format!("line {anchor}"), true)),
            // The anchor's text is what places the insert, so a truncated anchor is refused as a truncated range is.
            Kind::Replace { .. } | Kind::Insert { .. } if a <= b => {
                if let Some(n) = view.clipped_in(a, b) {
                    clipped.push((n, here));
                }
            }
            Kind::Replace { .. } | Kind::Insert { .. } => {}
        }
        if let Place::Near(p) = place {
            shifts.push(p as i64 + 1 - a as i64);
        }
        match place {
            Place::At(p) | Place::Near(p) => {
                let (start, end) = match op.kind {
                    Kind::Replace { .. } => (p, p + count),
                    Kind::Insert { anchor: 0, .. } => (0, 0),
                    Kind::Insert { after: true, .. } => (p + 1, p + 1),
                    Kind::Insert { after: false, .. } => (p, p),
                };
                if a <= b && p + 1 != a as usize {
                    moved.push(if a == b {
                        format!("line {a} of #{tag} is now line {}", p + 1)
                    } else {
                        format!("lines {a}-{b} of #{tag} are now lines {}-{}", p + 1, p + count)
                    });
                }
                spans.push(((start + 1) as u64, end as u64));
                mapped.push(Mapped { start, end, insert: matches!(op.kind, Kind::Insert { .. }), text: op.text.clone() });
            }
            Place::Gone => {
                reasons.push(format!("{describe} of #{tag}: that text is no longer in the file"));
                spans.push(here);
            }
            Place::Edited => {
                reasons.push(format!(
                    "{describe} of #{tag}: an edit of this session since that view changed or removed it; the rows below show the file there now"
                ));
                spans.push(here);
            }
            Place::Ambiguous(at) => {
                let times = at.len();
                let rows = if heres.len() < times { format!("the rows below show the first {}", heres.len()) } else { "the rows below show each".to_owned() };
                reasons.push(format!(
                    "{describe} of #{tag}: the file was changed since that view by other than this session's edits, that text repeats (it is in the file {times} time{} now) and the lines right above and below it do not tell which copy the view showed there; {rows}: take the number from them",
                    if times == 1 { "" } else { "s" }
                ));
                spans.extend(heres);
            }
        }
    }
    if shifts.windows(2).any(|pair| pair[0] != pair[1]) {
        reasons.push(format!(
            "since #{tag} the file was changed by other than this session's edits, and lines of it whose text repeats are placed only where they moved together, which the ones named did not: take the numbers from the rows below"
        ));
    }
    let whole = whole_within(cur, &named, room);
    for (n, here) in clipped {
        reasons.push(if whole.contains(&here) {
            format!("line {n} of #{tag} was shown truncated; the rows below show it whole, so the same call can be resent")
        } else {
            format!("line {n} of #{tag} was shown truncated and is too long to show whole here; change it with old_string/new_string")
        });
    }
    if reasons.is_empty() {
        let kinds: Vec<Kind> =
            mapped
                .iter()
                .map(|m| {
                    if m.insert { Kind::Insert { anchor: m.start as u64, after: true } } else { Kind::Replace { start: m.start as u64 + 1, end: m.end as u64 } }
                })
                .collect();
        match overlap(&kinds, |k| match k {
            Kind::Insert { anchor, .. } => format!("the insert after current line {anchor}"),
            Kind::Replace { start, end } => format!("current lines {start}-{end}"),
        }) {
            None => return Planned::Apply(mapped),
            Some(message) => reasons.push(format!("since #{tag} the file changed so that the {message}")),
        }
    }
    reasons.extend(moved);
    Planned::Refuse { reasons, spans, whole, known: true }
}

/// Why a call without a view to take its line numbers from is refused.
fn no_view_reason(why: NoView<'_>, path: &str) -> String {
    match why {
        NoView::Missing(Some(latest)) => format!(
            "without view the line numbers are those of {path}'s newest read view, #{latest}, and the file has changed since it showed that text: name the view they come from (a named view's lines are followed through this session's edits), or take them from the rows below"
        ),
        NoView::Missing(None) => format!(
            "no line of {path} is held as a read, a search or an edit showed it to you: none was shown, the line shown has changed since, or its result reached you in part; take the numbers from the rows below"
        ),
        NoView::NotRead => format!(
            "without view the line numbers are those a read, a search or an edit's result showed you whole, and of {path} only results that may have reached you in part are held: name the view the numbers come from, or take them from the rows below"
        ),
        NoView::Unnumbered(read) => format!(
            "without view the line numbers are taken only from a read an earlier response delivered, and this caller does not number its responses: name the view they come from ({path}'s newest read view is #{read}), or take them from the rows below"
        ),
        NoView::NotATag(raw) => format!("view {raw:?} is not a tag: give the eight hex digits of a [path#TAG] line"),
        NoView::Unknown(tag) => {
            format!("#{tag} is not a view of {path} this session holds: no result of this session showed it, or it is no longer kept")
        }
        NoView::Changed(tag) => {
            format!("#{tag} was evicted for later views of {path}, and the file has changed since it showed that text; its line numbers cannot be placed")
        }
    }
}

/// The bytes the rows around `run` (1-based, inclusive) take in a refusal, about.
fn rows_cost(cur: &Lines, (a, b): (u64, u64)) -> usize {
    let first = a.saturating_sub(CONTEXT_ROWS).max(1) as usize;
    let last = ((b + CONTEXT_ROWS) as usize).min(cur.len());
    cur.rows(first - 1..last).map(|line| super::read::clip_line(line).len() + 16).sum()
}

/// The runs of `named` a refusal shows unclipped, in order, while they fit the `room` left of the output budget.
fn whole_within(cur: &Lines, named: &[(u64, u64)], mut room: usize) -> Vec<(u64, u64)> {
    let mut whole = Vec::new();
    for &(a, b) in named.iter().filter(|(a, b)| 1 <= *a && a <= b && *b as usize <= cur.len()) {
        let size = cur.rows(a as usize - 1..b as usize).map(|line| line.len() + 16).sum::<usize>();
        if size <= room {
            room -= size;
            whole.push((a, b));
        }
    }
    whole
}

/// Each entry's `text` read as `edit` reads a `new_string` copied with `<n>\t` gutters, against the view's rows of the
/// lines it names and their neighbours: a line copying one of them loses its prefix, any other numbered line is refused.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) fn ungutter(view: &View, ops: Vec<LineOp>) -> Result<Vec<LineOp>, ToolError> {
    let len = view.lines.len() as u64;
    ops.into_iter()
        .map(|mut op| {
            let (a, b) = op.kind.span();
            let rows: Vec<String> = (a.saturating_sub(1).max(1)..=(b + 1).min(len))
                .map(|n| format!("{n}\t{}", view.lines.get(n as usize - 1).expect("row within the view")))
                .collect();
            // A `[path#TAG]` line above copied rows goes with their prefixes, as in `old_string`.
            let headed = usize::from(op.text.len() > 1 && op.text.first().is_some_and(|line| is_view_header(line)));
            let lines: Vec<(Side, &str)> =
                rows.iter().map(|row| (Side::Old, row.as_str())).chain(op.text[headed..].iter().map(|line| (Side::New, line.as_str()))).collect();
            match unnumbered(&lines, |_| false) {
                None => {}
                Some(Err(why)) => return Err(invalid("edits", "line_numbers", format!("Error: {why}"))),
                Some(Ok(texts)) if texts[rows.len()..] == op.text[headed..] => {}
                Some(Ok(texts)) => op.text = texts[rows.len()..].iter().map(|line| (*line).to_owned()).collect(),
            }
            Ok(op)
        })
        .collect()
}

/// A short note naming each line an edit wrote that repeats the unchanged line beside it, as when the new text took in a
/// neighbour as context; `None` when there is none.
pub(super) fn echo_note(next: &Lines, changed: &[(u64, u64)]) -> Option<String> {
    let twin = |n: u64| {
        let (above, below) = (next.get(n as usize - 1)?, next.get(n as usize)?);
        (above == below && !above.trim().is_empty()).then(|| format!("lines {n}-{} (\"{}\")", n + 1, above.chars().take(60).collect::<String>()))
    };
    let mut twins: Vec<String> = Vec::new();
    for &(first, last) in changed.iter().filter(|(first, last)| first <= last) {
        for pair in [first.checked_sub(1).filter(|n| *n >= 1).and_then(twin), twin(last)].into_iter().flatten() {
            if !twins.contains(&pair) {
                twins.push(pair);
            }
        }
    }
    (!twins.is_empty())
        .then(|| format!("Note: the same line now stands twice at {}; if the edit repeated a neighbour as context, delete one copy.", twins.join(", ")))
}

/// The new text, the map from current line index to new line index of the lines kept, and the new 1-based spans each
/// entry wrote (`(n, n - 1)` for a deletion before line `n`).
pub(super) struct Applied {
    pub text: String,
    pub map: Vec<Option<usize>>,
    pub changed: Vec<(u64, u64)>,
}

fn eol_of(segment: &str) -> Option<&'static str> {
    if segment.ends_with("\r\n") {
        Some("\r\n")
    } else if segment.ends_with('\n') {
        Some("\n")
    } else {
        None
    }
}

/// Writes `mapped` (non-overlapping) into `content`. Untouched lines keep their bytes; a new line ends as the line it
/// replaces does (past the last one replaced, as that one), an inserted one as the line it stands beside, and the file
/// keeps whether it ends with a line break.
pub(super) fn apply(content: &str, mapped: &[Mapped]) -> Applied {
    let segments: Vec<&str> = content.split_inclusive('\n').collect();
    let file_eol = segments.iter().find_map(|s| eol_of(s)).unwrap_or("\n");
    let eol_near = |i: usize| segments.get(i).and_then(|s| eol_of(s)).or_else(|| i.checked_sub(1).and_then(|j| eol_of(segments[j]))).unwrap_or(file_eol);
    let mut inserts: std::collections::BTreeMap<usize, Vec<&Mapped>> = std::collections::BTreeMap::new();
    let mut replaces: std::collections::BTreeMap<usize, &Mapped> = std::collections::BTreeMap::new();
    for m in mapped {
        if m.insert {
            inserts.entry(m.start).or_default().push(m);
        } else {
            replaces.insert(m.start, m);
        }
    }
    let mut pieces: Vec<String> = Vec::with_capacity(segments.len());
    let mut map = vec![None; segments.len()];
    let mut changed = Vec::new();
    let mut write = |pieces: &mut Vec<String>, m: &Mapped| {
        let last = if m.insert { m.start } else { m.end.saturating_sub(1).max(m.start) };
        let first = pieces.len() as u64 + 1;
        pieces.extend(m.text.iter().enumerate().map(|(k, line)| format!("{line}{}", eol_near((m.start + k).min(last)))));
        changed.push((first, first + m.text.len() as u64 - 1));
    };
    let mut i = 0;
    loop {
        for &m in inserts.get(&i).into_iter().flatten() {
            write(&mut pieces, m);
        }
        if let Some(&m) = replaces.get(&i) {
            write(&mut pieces, m);
            i = m.end;
            continue;
        }
        let Some(segment) = segments.get(i) else { break };
        map[i] = Some(pieces.len());
        pieces.push((*segment).to_owned());
        i += 1;
    }
    let final_break = content.is_empty() || content.ends_with('\n');
    let count = pieces.len();
    for (at, piece) in pieces.iter_mut().enumerate() {
        if at + 1 < count && !piece.ends_with('\n') {
            piece.push_str(file_eol);
        } else if at + 1 == count && !final_break {
            // Only the break that ends a line drops; a CR that is the last line's own text stays.
            let kept = piece.strip_suffix("\r\n").or_else(|| piece.strip_suffix('\n')).map_or(piece.len(), str::len);
            piece.truncate(kept);
        }
    }
    Applied { text: pieces.concat(), map, changed }
}

/// The model text of a refused call: why, and the current rows above the view line of the file's current view
/// (`tag_now`; `None` when the file is too large to keep one), which only this refusal prints.
pub(super) fn refusal(reasons: &[String], shown: &str, tag_now: Option<&str>, rows: &str, known: bool) -> String {
    let why = reasons.iter().map(|r| format!("- {r}")).collect::<Vec<_>>().join("\n");
    let Some(tag_now) = tag_now else {
        return format!(
            "Error: edit by lines rejected; nothing was applied.\n{why}\n{shown} has no view to resend under; change it with old_string/new_string.\n{rows}"
        );
    };
    let next = if known {
        format!("{shown} is now the view on the line above: resend under it with line numbers from these rows.")
    } else {
        format!("{shown} is now the view on the line above: if these are the rows you meant, resend under it; otherwise read the file again.")
    };
    super::view::tag_below(&format!("Error: edit by lines rejected; nothing was applied.\n{why}\n{rows}"), &super::view::header(shown, tag_now), &next)
}
