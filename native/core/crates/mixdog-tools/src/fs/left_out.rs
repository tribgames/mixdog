//! Rows a `read` leaves out of its answer because the model has them in its context already, unchanged.

use std::collections::BTreeMap;

use mixdog_protocol::SharedText;

use super::read_batch::rows_for_model;
use super::read_batch::text_incomplete;
use super::view::body_row;
use super::view::is_view_header;

/// The least text, in bytes, a part of a wanted range takes before it is left out: ten times the note that stands for it.
const MIN_PART_BYTES: usize = 1_000;
/// The most parts a range is given in once rows are left out of it.
const MAX_PIECES: usize = 2;
const LEFT_OUT: &str = " left out: unchanged since shown above in #";

/// A result that showed the file as it is now: its view's tag, and whether its rows stand below the view's line (a
/// read's) or above it (an edit's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Showing {
    pub tag: String,
    pub read: bool,
}

/// A read's body without the rows left out of it.
pub(super) struct Shortened {
    pub text: String,
    /// The rows left out, as inclusive runs.
    pub rows: Vec<(u64, u64)>,
    /// Every row was: the text is one line, which names the file itself.
    pub all: bool,
}

/// Whether a line of a read's answer says rows were left out of it.
fn is_note(line: &str) -> bool {
    line.starts_with("[lines ") && line.ends_with(']') && line.contains(LEFT_OUT)
}

/// Whether a read's answer leaves out rows it was asked for.
pub fn leaves_rows_out(text: &str) -> bool {
    text.contains(LEFT_OUT) && text.lines().any(is_note)
}

/// The rows `result` shows under or above the line that names the view of `showing`.
fn rows_of<'a>(result: &'a str, showing: &Showing, into: &mut dyn FnMut(u64, &'a str)) {
    let ends = format!("#{}]", showing.tag);
    if !result.contains(&ends) {
        return;
    }
    let lines: Vec<&str> = result.split('\n').collect();
    for (at, _) in lines.iter().enumerate().filter(|(_, line)| line.ends_with(&ends) && is_view_header(line)) {
        let mut take = |line: &'a str| match body_row(line) {
            Some((n, text)) => {
                into(n, text);
                true
            }
            None => line == "..." || is_note(line),
        };
        if showing.read {
            let _ = lines[at + 1..].iter().copied().all(&mut take);
        } else {
            let _ = lines[..at].iter().rev().copied().all(&mut take);
        }
    }
}

fn runs_of(rows: impl Iterator<Item = u64>) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    for n in rows {
        match out.last_mut() {
            Some((_, end)) if n == *end + 1 => *end = n,
            _ => out.push((n, n)),
        }
    }
    out
}

fn within(runs: &[(u64, u64)], n: u64) -> bool {
    runs.iter().any(|&(a, b)| a <= n && n <= b)
}

/// `body`, what a read of the file `path` is about to answer, without the rows that `results` (the tool results in the
/// model's context) still show word for word through one of `showings`; `asked` are rows left out before, which are
/// given. `None` leaves nothing out.
pub(super) fn shorten(path: &str, body: &str, results: &[SharedText], showings: &[Showing], asked: &[(u64, u64)]) -> Option<Shortened> {
    if showings.is_empty() || leaves_rows_out(body) {
        return None;
    }
    let body = rows_for_model(body);
    let rows: BTreeMap<u64, &str> = body.split('\n').filter_map(body_row).collect();
    let mut shown: BTreeMap<u64, usize> = BTreeMap::new();
    for result in results {
        for (which, showing) in showings.iter().enumerate() {
            rows_of(result, showing, &mut |n, text| {
                if rows.get(&n) == Some(&text) && !within(asked, n) {
                    shown.insert(n, which);
                }
            });
        }
    }
    let bytes = |&(a, b): &(u64, u64)| rows.range(a..=b).map(|(n, text)| n.to_string().len() + text.len() + 2).sum::<usize>();
    let all = !rows.is_empty() && shown.len() == rows.len();
    let mut parts = runs_of(shown.keys().copied());
    if !all {
        parts.retain(|part| bytes(part) >= MIN_PART_BYTES);
        parts.sort_by_key(|part| std::cmp::Reverse(bytes(part)));
        let mut chosen: Vec<(u64, u64)> = Vec::new();
        for part in parts {
            chosen.push(part);
            if runs_of(rows.keys().copied().filter(|&n| !within(&chosen, n))).len() > MAX_PIECES {
                chosen.pop();
            }
        }
        chosen.sort_unstable();
        parts = chosen;
    }
    if parts.is_empty() {
        return None;
    }
    let mut tags: Vec<&str> = Vec::new();
    for (_, &which) in shown.iter().filter(|&(&n, _)| within(&parts, n)) {
        let tag = showings[which].tag.as_str();
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    let spans = parts.iter().map(|(a, b)| format!("{a}-{b}")).collect::<Vec<_>>().join(", ");
    // A body cut at the output budget keeps the line that says what it still owes.
    let one_line = all && !text_incomplete(&body);
    let of = if one_line { format!(" of {path}") } else { String::new() };
    let note = format!("[lines {spans}{of}{LEFT_OUT}{}]", tags.join(", #"));
    if parts.iter().map(bytes).sum::<usize>() <= note.len() {
        return None;
    }
    let text = if one_line {
        note
    } else {
        let kept = body.split('\n').filter(|line| body_row(line).is_none_or(|(n, _)| !within(&parts, n)));
        std::iter::once(note.as_str()).chain(kept).collect::<Vec<_>>().join("\n")
    };
    Some(Shortened { text, rows: parts, all: one_line })
}
