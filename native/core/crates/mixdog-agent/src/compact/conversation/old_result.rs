//! An old tool result as an isolated summary reads it: its start, its end and, of what is left out between them, the lines
//! that say what failed.

use std::ops::Range;
use std::sync::LazyLock;

use mixdog_js::utf16_len;
use regex::Regex;

use super::BodyKind;
use super::SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS;
use super::batch_read::is_batch_entry_header;
use super::batch_read::reports_failure;
use super::batch_read::trim_batch_read_body;
use super::batch_read::trim_search_body;
use super::omitted_before;
use super::split_points;

/// UTF-16 units an old result keeps, beside its kept lines.
pub const SUMMARY_OLD_RESULT_MAX_CHARS: usize = 2_000;
const HEAD_CHARS: usize = 1_200;
const TAIL_CHARS: usize = 700;
/// The kept lines of one result, in all: with them it is still no longer than a cut read or search was.
const KEPT_LINES_MAX_CHARS: usize = SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS - SUMMARY_OLD_RESULT_MAX_CHARS;
/// A longer line is kept around the words that report the failure.
const LINE_MAX_CHARS: usize = 300;
const LINE_LEAD_CHARS: usize = 100;

static FAILURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:^|\W)(?:error|fatal|panic|exception|traceback)(?:\[\w+\])?(?: \([^)]*\))?\s*:",
        r"|\w(?:error|exception)\s*:",
        r"|panicked at|\bfailed\b|npm ERR!|오류|실패",
        r"|^\s*(?:FAIL|not ok|--- FAIL|failures:|[✗✖×]|(?:left|right):)(?:\s|$)",
        r"|\b[1-9]\d*\s+(?:failures?|errors?)\b",
        r"|\bexit(?:ed)?(?: with)? (?:code|status)\s*:?\s*-?\d+|\bexited? (?:with )?[1-9]\d*\b",
    ))
    .expect("static pattern")
});

/// `None` where the cut would not make `body` shorter.
pub(super) fn cut_old_result(body: &str, kind: BodyKind) -> Option<String> {
    if utf16_len(body) <= SUMMARY_OLD_RESULT_MAX_CHARS {
        return None;
    }
    let shared = match kind {
        BodyKind::BatchRead => trim_batch_read_body(body, SUMMARY_OLD_RESULT_MAX_CHARS),
        BodyKind::Search => trim_search_body(body, SUMMARY_OLD_RESULT_MAX_CHARS, HEAD_CHARS, TAIL_CHARS),
        BodyKind::Output => None,
    };
    shared.or_else(|| cut_around_kept_lines(body, kind))
}

fn cut_around_kept_lines(body: &str, kind: BodyKind) -> Option<String> {
    let units: Vec<u16> = body.encode_utf16().collect();
    let (head_end, tail_start) = split_points(&units, HEAD_CHARS, TAIL_CHARS);
    let gap = String::from_utf16_lossy(&units[..head_end]).len()..body.len() - String::from_utf16_lossy(&units[tail_start..]).len();
    let kept = kept_lines(body, &gap, kind);
    let (head, dropped, tail) = (&body[..gap.start], &body[gap.clone()], &body[gap.end..]);
    let shown: usize = kept.iter().map(|line| utf16_len(&body[line.start.max(gap.start)..line.end.min(gap.end)])).sum();
    let omitted = (utf16_len(dropped) + omitted_before(dropped)).saturating_sub(shown);
    let mut cut = format!("{head}\n… [{omitted} chars omitted]\n");
    if !kept.is_empty() {
        cut.push_str("[lines kept from there]\n");
        for line in kept {
            cut.push_str(&body[line]);
            cut.push('\n');
        }
        cut.push_str("…\n");
    }
    cut.push_str(tail);
    (utf16_len(&cut) < units.len()).then_some(cut)
}

/// The lines reaching into `gap` that report a failure, then the headers of the result's parts while there is room, in the
/// order they stand in `body`.
fn kept_lines(body: &str, gap: &Range<usize>, kind: BodyKind) -> Vec<Range<usize>> {
    let (mut failures, mut headers) = (Vec::new(), Vec::new());
    let mut start = 0;
    let mut continues = false;
    for line in body.split('\n') {
        let whole = start..start + line.len();
        start = whole.end + 1;
        let failure = match kind {
            BodyKind::Output => FAILURE.find(line).map(|found| found.start()),
            BodyKind::BatchRead | BodyKind::Search => reports_failure(line).then_some(0),
        };
        let part = match failure {
            Some(at) if kind == BodyKind::Output => around(line, at),
            None if continues => around(line, 0),
            _ => 0..line.len(),
        };
        let part = whole.start + part.start..whole.start + part.end;
        let in_gap = part.start.max(gap.start) < part.end.min(gap.end);
        if in_gap && (failure.is_some() || continues) {
            failures.push(part);
        } else if in_gap && is_header(line, kind) {
            headers.push(part);
        }
        // `panicked at src/a.rs:4:5:` says what went wrong on the line after it.
        continues = kind == BodyKind::Output && failure.is_some() && line.trim_end().ends_with(':');
    }
    let mut room = KEPT_LINES_MAX_CHARS;
    let mut kept: Vec<Range<usize>> = Vec::new();
    for line in failures.into_iter().chain(headers) {
        if room == 0 {
            break;
        }
        let end = line.start + first_units(&body[line.clone()], room).len();
        room = room.saturating_sub(utf16_len(&body[line.start..end]) + 1);
        kept.push(line.start..end);
    }
    kept.sort_by_key(|line| line.start);
    kept
}

fn is_header(line: &str, kind: BodyKind) -> bool {
    match kind {
        BodyKind::BatchRead => is_batch_entry_header(line),
        BodyKind::Search => line.starts_with("# "),
        BodyKind::Output => false,
    }
}

/// `line`, or where it is too long the part of it around the byte `at`.
fn around(line: &str, at: usize) -> Range<usize> {
    if utf16_len(line) <= LINE_MAX_CHARS {
        return 0..line.len();
    }
    let start = line[..at].char_indices().rev().take(LINE_LEAD_CHARS).last().map_or(at, |(start, _)| start);
    start..start + first_units(&line[start..], LINE_MAX_CHARS).len()
}

/// The longest start of `text` within `units` UTF-16 units.
fn first_units(text: &str, units: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find(|(_, c)| {
        used += c.len_utf16();
        used > units
    });
    &text[..end.map_or(text.len(), |(at, _)| at)]
}
