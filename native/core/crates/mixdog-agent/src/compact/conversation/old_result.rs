//! An old tool result as an isolated summary reads it: its start, its end and, of what is left out between them, the lines
//! that say where the whole of it is, what failed and what the result was of.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use mixdog_js::utf16_len;
use mixdog_tools::exec::DETAIL_LINES;
use mixdog_tools::exec::OutcomeKind;
use mixdog_tools::exec::outcome_of;
use regex::Regex;

use super::BodyKind;
use super::SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS;
use super::batch_read::is_batch_entry_header;
use super::batch_read::reports_failure;
use super::batch_read::trim_batch_read_body;
use super::batch_read::trim_search_body;
use super::omitted_before;
use super::split_points;
use crate::compact::sizes::{QUOTE_HEAD_CHARS, QUOTE_MAX_CHARS, QUOTE_TAIL_CHARS};

/// UTF-16 units an old result keeps, beside its kept lines.
pub const SUMMARY_OLD_RESULT_MAX_CHARS: usize = 2_000;
const OLD_RESULT_HEAD_CHARS: usize = 1_200;
const OLD_RESULT_TAIL_CHARS: usize = 700;
/// The same of what an agent or explorer reports, the only record of its work.
pub(super) const REPORT_MAX_CHARS: usize = 6_000;
pub(super) const REPORT_HEAD_CHARS: usize = 4_000;
pub(super) const REPORT_TAIL_CHARS: usize = 1_900;
/// What a quoted result keeps between its ends: the note naming its log and its last failure.
const QUOTE_LINES_CHARS: usize = 600;
/// A longer line is kept around the words that tell why it is.
const LINE_MAX_CHARS: usize = 300;
/// A note naming a file, whose path must be whole.
const NOTE_MAX_CHARS: usize = 600;
const LINE_LEAD_CHARS: usize = 100;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    max: usize,
    head: usize,
    tail: usize,
    /// The kept lines, in all.
    lines: usize,
}

impl Limits {
    fn of(kind: BodyKind) -> Self {
        // With its lines a result is still no longer than a cut read or search was.
        let lines = |max: usize| SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS - max;
        match kind {
            BodyKind::Report => Self { max: REPORT_MAX_CHARS, head: REPORT_HEAD_CHARS, tail: REPORT_TAIL_CHARS, lines: lines(REPORT_MAX_CHARS) },
            _ => {
                Self { max: SUMMARY_OLD_RESULT_MAX_CHARS, head: OLD_RESULT_HEAD_CHARS, tail: OLD_RESULT_TAIL_CHARS, lines: lines(SUMMARY_OLD_RESULT_MAX_CHARS) }
            }
        }
    }
}

/// A note in brackets that names the file holding the whole output; [`names_output_file`] finds the one without.
static WHOLE_OUTPUT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(r"(?i)^\s*\[.*?\bfull (?:log|output)(?:: | saved at )\S|^\s*\[full \w+: \S|^\s*\[tool output offloaded: ", r"|^\s*<output-file>\S",))
        .expect("static pattern")
});

static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w ]*$").expect("static pattern"));

/// What stands for a picture, PDF or file part of the result.
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\[(?:image|pdf|file|video|audio|document)\b[^\]]*\]$").expect("static pattern"));

/// A Windows tool that answers in Korean opens its failure like this.
static KOREAN_FAILURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\W*(?:오류|실패)\s*:").expect("static pattern"));

/// The two sides of a failed comparison, which a long message leaves past the detail of its failure.
static COMPARED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:left|right|expected|actual|received):\s").expect("static pattern"));

/// A row of a diff, of a numbered listing or of a search, or a line that ends as only code does.
static CODE_ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-]|^\d+(?:\t|:\D)|^\S*[A-Za-z]\S*:\d+:|[,;{}()]\s*$").expect("static pattern"));

/// A command that prints what files hold. A reader behind a `|` only filters what another command says.
static READS_FILES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:^|[;\n(]|&&|\|\|)\s*(?:git\s+(?:-[cC]\s+\S+\s+|--no-pager\s+)*(?:diff|show|log|blame|grep)",
        r"|cat|bat|type|gc|get-content|sed|head|tail|awk|rg|grep|findstr|select-string|sls)(?:\s|$)",
    ))
    .expect("static pattern")
});

pub(super) fn reads_files(command: &str) -> bool {
    READS_FILES.is_match(command)
}

/// `None` where the cut would not make `body` shorter.
pub(super) fn cut_old_result(body: &str, kind: BodyKind) -> Option<String> {
    cut_to(body, kind, Limits::of(kind))
}

/// The same for a step a compaction quotes, whose failures are the summary's to tell.
pub(super) fn quote_result(body: &str, kind: BodyKind) -> Option<String> {
    cut_to(body, kind, Limits { max: QUOTE_MAX_CHARS, head: QUOTE_HEAD_CHARS, tail: QUOTE_TAIL_CHARS, lines: QUOTE_LINES_CHARS })
}

fn cut_to(body: &str, kind: BodyKind, limits: Limits) -> Option<String> {
    if utf16_len(body) <= limits.max {
        return None;
    }
    let shared = match kind {
        BodyKind::BatchRead => trim_batch_read_body(body, limits.max),
        BodyKind::Search => trim_search_body(body, limits.max, limits.head, limits.tail),
        BodyKind::Output { .. } | BodyKind::Report => None,
    };
    shared.filter(|cut| body.split('\n').all(|line| !must_stay(line) || cut.contains(line))).or_else(|| cut_around_kept_lines(body, kind, limits))
}

fn must_stay(line: &str) -> bool {
    is_placeholder(line) || names_whole_output(line).is_some()
}

fn is_placeholder(line: &str) -> bool {
    line.starts_with('[') && PLACEHOLDER.is_match(line.trim_end())
}

/// Where the note that names the file holding the whole output ends in `line`.
fn names_whole_output(line: &str) -> Option<usize> {
    if line.trim_start().starts_with(['[', '<']) { WHOLE_OUTPUT.find(line).map(|note| note.end()) } else { names_output_file(line) }
}

/// `^\s*(?:[\w ]{0,30}\s)?(?:log|output)(?: file)?: \S*[/\\]\S` in any case, by hand: the counted repeat of `\w` made a matcher
/// of megabytes for each thread that ran it.
fn names_output_file(line: &str) -> Option<usize> {
    let without = |text: &'_ str, end: &str| {
        let at = text.len().checked_sub(end.len()).filter(|&at| text.is_char_boundary(at) && text[at..].eq_ignore_ascii_case(end))?;
        Some(at)
    };
    let (name, path) = line.trim_start().split_once(": ")?;
    let name = &name[..without(name, " file").unwrap_or(name.len())];
    let lead = &name[..without(name, "log").or_else(|| without(name, "output"))?];
    if let Some(space) = lead.chars().next_back() {
        let words = &lead[..lead.len() - space.len_utf8()];
        if !space.is_whitespace() || words.chars().count() > 30 || !WORDS.is_match(words) {
            return None;
        }
    }
    let path = path.split(char::is_whitespace).next().unwrap_or_default();
    let named = path.char_indices().skip(1).filter(|&(at, _)| path[..at].ends_with(['/', '\\'])).last();
    named.map(|(at, first)| line.len() - line.trim_start().split_once(": ").map_or(0, |(_, rest)| rest.len()) + at + first.len_utf8())
}

/// What two ranges share, empty where they do not meet.
fn overlap(a: &Range<usize>, b: &Range<usize>) -> Range<usize> {
    let start = a.start.max(b.start);
    start..a.end.min(b.end).max(start)
}

fn cut_around_kept_lines(body: &str, kind: BodyKind, limits: Limits) -> Option<String> {
    let units: Vec<u16> = body.encode_utf16().collect();
    let (head_end, tail_start) = split_points(&units, limits.head, limits.tail);
    let gap = String::from_utf16_lossy(&units[..head_end]).len()..body.len() - String::from_utf16_lossy(&units[tail_start..]).len();
    let kept = kept_lines(body, &gap, kind, limits.lines);
    let (head, dropped, tail) = (&body[..gap.start], &body[gap.clone()], &body[gap.end..]);
    let shown: usize = kept.iter().map(|line| utf16_len(&body[overlap(line, &gap)])).sum();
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

/// The lines reaching into `gap` that are worth `room` UTF-16 units, in the order they stand in `body`. First come those that
/// must stay, then the failures each with its detail, the counts of what passed and the headers of the result's parts, each
/// from the end back: the last failures are what the command ended on.
fn kept_lines(body: &str, gap: &Range<usize>, kind: BodyKind, room: usize) -> Vec<Range<usize>> {
    let (mut notes, mut failures, mut counts, mut headers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut start = 0;
    // The lines after a failure that may still be its detail; `None` once another line came between.
    let mut detail: Option<usize> = None;
    for line in body.split('\n') {
        let at = start;
        start += line.len() + 1;
        let around = |found: usize, max: usize| {
            let part = around(line, found, max);
            at + part.start..at + part.end
        };
        let outcome = outcome(line, kind);
        if is_placeholder(line) {
            notes.push(vec![around(0, NOTE_MAX_CHARS)]);
        } else if let Some(end) = names_whole_output(line) {
            notes.push(vec![around(end, NOTE_MAX_CHARS)]);
        } else if outcome == Some(OutcomeKind::Failure) {
            let max = if matches!(kind, BodyKind::Output { .. }) { LINE_MAX_CHARS } else { usize::MAX };
            failures.push(vec![around(0, max)]);
            detail = matches!(kind, BodyKind::Output { .. }).then_some(DETAIL_LINES);
            continue;
        } else if outcome.is_some() {
            counts.push(vec![around(0, LINE_MAX_CHARS)]);
        } else if let Some(left) = detail.filter(|left| if *left > 0 { !line.trim().is_empty() } else { COMPARED.is_match(line) }) {
            detail = Some(left.saturating_sub(1));
            if let Some(failure) = failures.last_mut() {
                failure.push(around(0, LINE_MAX_CHARS));
            }
            continue;
        } else if is_header(line, kind) {
            headers.push(vec![around(0, LINE_MAX_CHARS)]);
        }
        detail = None;
    }
    let mut room = room;
    let mut kept: Vec<Range<usize>> = Vec::new();
    let mut seen = HashSet::new();
    for group in [notes, failures, counts, headers].iter().flat_map(|lines| lines.iter().rev()) {
        // A failure said again adds nothing; its detail is of the same one.
        if !seen.insert(group.iter().map(|line| &body[line.clone()]).collect::<Vec<_>>()) {
            continue;
        }
        for line in group {
            let line = line.start..line.start + first_units(&body[line.clone()], room).len();
            if !overlap(&line, gap).is_empty() {
                room = room.saturating_sub(utf16_len(&body[line.clone()]) + 1);
                kept.push(line);
            }
        }
    }
    kept.sort_by_key(|line| line.start);
    kept
}

fn outcome(line: &str, kind: BodyKind) -> Option<OutcomeKind> {
    match kind {
        BodyKind::Output { reads_files } if reads_files && CODE_ROW.is_match(line) => None,
        BodyKind::Output { .. } if KOREAN_FAILURE.is_match(line) => Some(OutcomeKind::Failure),
        BodyKind::Output { .. } => outcome_of(line.trim_end()),
        BodyKind::BatchRead | BodyKind::Search => reports_failure(line).then_some(OutcomeKind::Failure),
        BodyKind::Report => None,
    }
}

fn is_header(line: &str, kind: BodyKind) -> bool {
    match kind {
        BodyKind::BatchRead => is_batch_entry_header(line),
        BodyKind::Search => line.starts_with("# "),
        BodyKind::Output { .. } | BodyKind::Report => false,
    }
}

/// `line`, or where it is over `max` UTF-16 units the part of it around the byte `at`.
fn around(line: &str, at: usize, max: usize) -> Range<usize> {
    if utf16_len(line) <= max {
        return 0..line.len();
    }
    let start = line[..at].char_indices().rev().take(LINE_LEAD_CHARS).last().map_or(at, |(start, _)| start);
    start..start + first_units(&line[start..], max).len()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_that_names_an_output_file_is_found_as_its_pattern_finds_it() {
        let whole = Regex::new(&format!(r"{}|^\s*(?:[\w ]{{0,30}}\s)?(?:log|output)(?: file)?: \S*[/\\]\S", WHOLE_OUTPUT.as_str())).unwrap();
        let spaces = ["", " ", "\t ", "\u{3000}", "\u{feff}"];
        let starts = [
            "[",
            "[… 3 lines — ",
            "[3 lines ",
            "<output-file>",
            "<other>",
            "the build ",
            "Build\t",
            "빌드 ",
            "",
            "a-b ",
            "x: ",
            "very long words that are over the ",
            "twenty nine letters and spaces",
            "thirty letters and spaces here ",
            "thirty letters and  spaces here ",
            "a\u{a0}",
            "²",
        ];
        let names =
            ["full log", "FULL OUTPUT saved at ", "full text", "log", "Output", "LOG file", "output\u{a0}file", "tool output offloaded", "syslog", "file", ""];
        let ends = [": C:\\a.txt", ": /tmp/a", ": a/", ":/tmp/a", ": word", "x", "]", " /tmp/a: /b/c", ": /", ": a//b c/d", ": 가/나 /x", ": \\\\pc\\a"];
        let mut found = 0;
        for (space, start) in spaces.iter().flat_map(|space| starts.map(|start| (space, start))) {
            for (name, end) in names.iter().flat_map(|name| ends.map(|end| (name, end))) {
                let line = format!("{space}{start}{name}{end}");
                let note = whole.find(&line).map(|note| note.end());
                assert_eq!(names_whole_output(&line), note, "{line:?}");
                found += usize::from(note.is_some());
            }
        }
        assert!(found > 100, "{found}");
    }

    /// Defect caught: a header split by the end of the head and clipped to less than the head shows of it was sliced
    /// backwards, and the compaction ended in a panic.
    #[test]
    fn any_cut_of_any_text_keeps_its_ends_and_counts_what_is_missing() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let starts =
            ["# grep ", "src/a.rs [ok] ", "Error: ", "error: ", "[warning] ", "12 passed ", "[… 3 lines — full log: ", "[image]", "  left: ", "7\t", ""];
        let fills = ["x", "한", "😀", "é ", "a b", ";"];
        let kinds = [BodyKind::BatchRead, BodyKind::Search, BodyKind::Output { reads_files: false }, BodyKind::Output { reads_files: true }, BodyKind::Report];
        for _ in 0..20_000 {
            let body = (0..below(12) + 1)
                .map(|_| format!("{}{}", starts[below(starts.len())], fills[below(fills.len())].repeat(below(40))))
                .collect::<Vec<_>>()
                .join("\n");
            let limits = Limits { max: 0, head: below(120), tail: below(80), lines: below(90) };
            let kind = kinds[below(kinds.len())];
            let units: Vec<u16> = body.encode_utf16().collect();
            let (head, tail) = split_points(&units, limits.head, limits.tail);
            let gap = String::from_utf16(&units[..head]).unwrap().len()..body.len() - String::from_utf16(&units[tail..]).unwrap().len();
            let kept = kept_lines(&body, &gap, kind, limits.lines);
            assert!(kept.iter().all(|line| !overlap(line, &gap).is_empty()), "{body:?}");
            assert!(kept.windows(2).all(|pair| pair[0].end <= pair[1].start), "{body:?}");
            assert!(kept.iter().map(|line| utf16_len(&body[line.clone()])).sum::<usize>() <= limits.lines, "{body:?}");
            let Some(cut) = cut_around_kept_lines(&body, kind, limits) else { continue };
            assert!(cut.starts_with(&body[..gap.start]) && cut.ends_with(&body[gap.end..]), "{body:?}");
            let shown: usize = kept.iter().map(|line| utf16_len(&body[overlap(line, &gap)])).sum();
            assert!(cut.contains(&format!("… [{} chars omitted]", utf16_len(&body[gap.clone()]) - shown)), "{body:?}\n{cut}");
        }
    }
}
