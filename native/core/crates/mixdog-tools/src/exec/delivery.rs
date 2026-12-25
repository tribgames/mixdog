//! One shape for every piece of shell output handed to an agent: ANSI stripped, `\r` frames folded
//! and counted, harness-shaped tags escaped. Output up to [`delivery_full_chars`] is whole. Longer
//! output folds its repeated and progress lines; what still does not fit [`CUT_MAX_CHARS`] is a
//! head, the lines between that decide the outcome (`outcome.rs`) and a tail, with every gap named
//! by its lines and the full log. Lengths and cut points count UTF-16 units, as Node does.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write;
use std::sync::LazyLock;

use mixdog_js::utf16_len;

use super::benign::is_line_ending_warning;
use super::outcome::Kind;
use super::outcome::Progress;
use super::outcome::is_total;
use super::outcome::outcome_of;
use super::text::CarriageReturnFolder;
use super::text::count_hidden_frames;
use super::text::count_newlines;
use super::text::escape_harness_tags;
use super::text::format_kb;
use super::text::strip_ansi;

/// Where delivering the whole costs what asking for the rest does, measured over 12,894 cut results:
/// up to this length the extra text, carried through the session, costs no more than the avoided
/// second reads and the context each one sends again. Also Codex's default (10,000 bytes).
const FULL_MAX_CHARS: f64 = 10_000.0;
/// The most a cut delivery holds, all streams together.
const CUT_MAX_CHARS: f64 = 6_000.0;
const HEAD_LINES: usize = 10;
const HEAD_MAX_CHARS: f64 = 1_000.0;
const TAIL_CHARS: f64 = 2_000.0;
const LINE_MAX_CHARS: usize = 2_000;
/// One outcome line shown out of the omitted middle.
const OUTCOME_LINE_MAX_CHARS: usize = 500;
/// The outcome lines shown for what precedes a tail replay.
const EARLIER_OUTCOME_CHARS: usize = 1_500;
/// Lines after a failure that carry its message or place.
pub(super) const DETAIL_LINES: usize = 2;
/// Fewest lines in a run of repeated or progress lines that folds: the first, the marker, the last.
const RUN_LINES_FOLDED: usize = 4;

pub use mixdog_js::parse_int_prefix;

/// What an omission marker reports.
pub struct Omitted<'a> {
    pub lines: usize,
    pub bytes: usize,
    /// Which lines, in the log's own numbering; empty when marked elsewhere or not known.
    pub place: &'a str,
    pub path: &'a str,
}

/// The omission marker, identical on every delivery path, the log path last.
pub fn omission_marker(omitted: &Omitted<'_>) -> String {
    format!(
        "[… {} lines, {} omitted{} — read with offset/limit or grep, full log: {}]",
        omitted.lines,
        format_kb(omitted.bytes as u64),
        omitted.place,
        omitted.path
    )
}

/// Log lines `first` to `last`, 1-based.
fn line_range(first: usize, last: usize) -> String {
    if last > first { format!("lines {first}-{last}") } else { format!("line {first}") }
}

/// Fewest line-ending warnings that give way to a count, as a run of identical lines folds
/// (`fold_consecutive_duplicate_lines`).
const LINE_ENDING_WARNINGS_FOLDED: usize = 3;

/// Stderr's git line-ending warnings, when there are enough to fold, shown as one count line where
/// the first stood; the other lines keep their order and the log keeps every warning.
pub fn collapse_line_ending_warnings(text: Cow<'_, str>) -> Cow<'_, str> {
    let count = text.lines().filter(|line| is_line_ending_warning(line)).count();
    if count < LINE_ENDING_WARNINGS_FOLDED {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut marked = false;
    for chunk in text.split_inclusive('\n') {
        if !is_line_ending_warning(chunk.strip_suffix('\n').unwrap_or(chunk)) {
            out.push_str(chunk);
        } else if !marked {
            marked = true;
            let _ = writeln!(out, "... [{count} git line-ending warnings omitted]");
        }
    }
    Cow::Owned(out)
}

/// Step 1 for one chunk: ANSI stripped, then `\r` frames folded.
pub fn prepare_shell_text(text: &str, fold: &mut CarriageReturnFolder) -> String {
    fold.fold(&strip_ansi(text))
}

pub(super) fn ansi_stripped(text: &str) -> Cow<'_, str> {
    if text.contains(['\u{1b}', '\u{9b}']) { Cow::Owned(strip_ansi(text)) } else { Cow::Borrowed(text) }
}

/// A UTF-16 cut in UTF-8 text. When it divides a surrogate pair, `byte` points at
/// the scalar and each nonempty side containing a half emits U+FFFD.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Cut {
    byte: usize,
    split: bool,
}

impl Cut {
    fn after(self) -> usize {
        self.byte + if self.split { 4 } else { 0 }
    }

    fn head(self, text: &str) -> String {
        let mut head = text[..self.byte].to_owned();
        if self.split {
            head.push('\u{fffd}');
        }
        head
    }

    fn tail(self, text: &str) -> String {
        let mut tail = String::new();
        if self.split {
            tail.push('\u{fffd}');
        }
        tail.push_str(&text[self.after()..]);
        tail
    }
}

fn head_cut(text: &str, scale: f64) -> (Cut, usize) {
    let limit = (HEAD_MAX_CHARS * scale).floor() as usize;
    let (mut units, mut lines) = (0, 0);
    for (byte, ch) in text.char_indices() {
        if units + ch.len_utf16() > limit {
            return (Cut { byte, split: units < limit }, limit);
        }
        units += ch.len_utf16();
        if ch == '\n' {
            lines += 1;
            if lines == HEAD_LINES {
                return (Cut { byte: byte + 1, split: false }, units);
            }
        }
    }
    (Cut { byte: text.len(), split: false }, units)
}

fn tail_cut(text: &str, total_units: usize, floor: Cut, floor_units: usize, scale: f64) -> Cut {
    let mut want = (TAIL_CHARS * scale).floor() as usize;
    if want >= total_units - floor_units {
        return floor;
    }
    let mut cut = Cut { byte: text.len(), split: false };
    for (byte, ch) in text.char_indices().rev() {
        if want == 0 {
            break;
        }
        cut = Cut { byte, split: want < ch.len_utf16() };
        want = want.saturating_sub(ch.len_utf16());
    }
    if let Some(nl) = text[cut.after()..].find('\n')
        && cut.after() + nl + 1 < text.len()
        && utf16_len(&text[cut.after()..cut.after() + nl]) + usize::from(cut.split) < 200
    {
        return Cut { byte: cut.after() + nl + 1, split: false };
    }
    cut
}

/// The start and the end of a line of which `max` UTF-16 units may be shown; a character that does not fit whole is left out.
fn line_ends(line: &str, end: &str, max: usize) -> (usize, usize) {
    let within = |chars: &mut dyn Iterator<Item = char>, max: usize| {
        let (mut units, mut bytes) = (0, 0);
        for ch in chars {
            units += ch.len_utf16();
            if units > max {
                break;
            }
            bytes += ch.len_utf8();
        }
        bytes
    };
    let head = within(&mut line.chars(), max / 2);
    (head, end.len() - within(&mut end.chars().rev(), max - max / 2))
}

/// A line within `max` UTF-16 units, else its start and end around how much is cut; the bytes cut.
fn clip_line(line: &str, max: usize) -> (Cow<'_, str>, usize) {
    if line.len() <= max || utf16_len(line) <= max {
        return (Cow::Borrowed(line), 0);
    }
    let (head, tail) = line_ends(line, line, max);
    let cut = &line[head..tail];
    (Cow::Owned(format!("{} … [{} chars cut] … {}", &line[..head], utf16_len(cut), &line[tail..])), cut.len())
}

/// `\r` frames folded to the last of each line, with how many were overwritten.
fn fold_frames(text: Cow<'_, str>) -> (Cow<'_, str>, usize) {
    if !text.contains('\r') {
        return (text, 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut hidden = 0;
    for chunk in text.split_inclusive('\n') {
        let (line, newline) = chunk.strip_suffix('\n').map_or((chunk, ""), |line| (line.strip_suffix('\r').unwrap_or(line), "\n"));
        hidden += count_hidden_frames(line);
        out.push_str(line.rsplit('\r').find(|frame| !frame.is_empty()).unwrap_or(""));
        out.push_str(newline);
    }
    (Cow::Owned(out), hidden)
}

/// One stream's delivery.
pub struct Piece<'a> {
    body: Body<'a>,
    path: String,
    /// The shown parts fold git's line-ending warnings ([`collapse_line_ending_warnings`]).
    stderr: bool,
}

enum Body<'a> {
    Empty,
    Text {
        text: Cow<'a, str>,
        /// The log's lines before this text; `None` when its lines are not the log's.
        base: Option<usize>,
        redraws: usize,
    },
    Edges(Edges),
}

/// A range of which only the two ends and the outcome lines between were kept.
pub struct Edges {
    pub head: String,
    pub tail: String,
    pub total_bytes: usize,
    pub total_lines: usize,
    /// The log's lines before the range.
    pub base: usize,
    pub outcomes: Vec<Candidate<'static>>,
    /// The failure lines in the range, kept or not.
    pub failures: usize,
}

/// A line of the omitted middle that may be shown: an outcome line, or the detail after a failure.
pub struct Candidate<'a> {
    /// Its 1-based line in the log.
    pub line: usize,
    pub text: Cow<'a, str>,
    /// Of a line too long to keep, what `text` does not reach.
    pub rest: Option<LineRest>,
    pub kind: Kind,
}

pub struct LineRest {
    pub end: String,
    /// The whole line's bytes.
    pub line_bytes: usize,
}

impl Candidate<'_> {
    /// The line as it is shown within `max` UTF-16 units, and how many of its bytes that shows.
    fn shown(&self, max: usize) -> (Cow<'_, str>, usize) {
        let Some(rest) = &self.rest else {
            let (text, cut) = clip_line(&self.text, max);
            return (text, self.text.len() - cut);
        };
        let (head, tail) = line_ends(&self.text, &rest.end, max);
        let (head, tail) = (&self.text[..head], &rest.end[tail..]);
        let shown = head.len() + tail.len();
        (Cow::Owned(format!("{head} … [{} bytes cut] … {tail}", rest.line_bytes.saturating_sub(shown))), shown)
    }
}

impl Piece<'_> {
    pub fn empty() -> Self {
        Self { body: Body::Empty, path: String::new(), stderr: false }
    }

    pub fn is_empty(&self) -> bool {
        match &self.body {
            Body::Empty => true,
            Body::Text { text, redraws, .. } => text.is_empty() && *redraws == 0,
            Body::Edges(_) => false,
        }
    }

    /// Its length whole; infinite when only its ends were kept.
    fn natural(&self) -> f64 {
        match &self.body {
            Body::Empty => 0.0,
            Body::Text { text, redraws, .. } => (utf16_len(text) + utf16_len(&redraw_note(text, *redraws))) as f64,
            Body::Edges(_) => f64::INFINITY,
        }
    }
}

fn redraw_note(text: &str, redraws: usize) -> String {
    if redraws == 0 {
        return String::new();
    }
    let sep = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
    format!("{sep}... [{redraws} overwritten progress frames omitted]\n")
}

/// A line of reduced text, or the marker that stands for a folded run.
struct Row<'a> {
    /// The source line, uncut; empty for a marker.
    source: &'a str,
    /// The bytes cut from it.
    removed: usize,
    start: usize,
    end: usize,
    /// The 1-based source line, of a marker the first it hides.
    line: usize,
    /// The source lines and bytes a marker hides.
    hidden: Option<(usize, usize)>,
    kind: Option<Kind>,
}

impl Row<'_> {
    fn last_line(&self) -> usize {
        self.line + self.hidden.map_or(0, |(lines, _)| lines - 1)
    }
}

/// Text over the whole limit: runs of repeated and progress lines folded, long lines cut.
struct Reduced<'a> {
    text: String,
    rows: Vec<Row<'a>>,
    numbered: bool,
    hidden_lines: usize,
    hidden_bytes: usize,
    cut: usize,
    redraws: usize,
}

fn reduce(text: &str, base: Option<usize>, redraws: usize) -> Reduced<'_> {
    let mut out = Reduced { text: String::new(), rows: Vec::new(), numbered: base.is_some(), hidden_lines: 0, hidden_bytes: 0, cut: 0, redraws };
    let first_line = base.unwrap_or(0) + 1;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let kinds: Vec<Option<Kind>> = lines.iter().map(|line| outcome_of(line)).collect();
    let steps: Vec<Option<Progress>> = lines.iter().zip(&kinds).map(|(line, kind)| if kind.is_none() { Progress::of(line) } else { None }).collect();
    let run_end = |from: usize, stepping: bool| {
        let mut end = from + 1;
        if kinds[from].is_none() && !lines[from].trim().is_empty() {
            while end < lines.len()
                && (lines[end] == lines[end - 1]
                    || (stepping && matches!((&steps[end - 1], &steps[end]), (Some(before), Some(after)) if before.advances_to(after))))
            {
                end += 1;
            }
        }
        end
    };
    // Lines already read as steps that lead nowhere: percentages that never reach the whole.
    let mut unfinished = 0;
    let mut i = 0;
    while i < lines.len() {
        let mut end = run_end(i, i >= unfinished);
        if i >= unfinished && lines[end - 1] != lines[i] && steps[end - 1].as_ref().is_some_and(|step| !step.finished()) {
            unfinished = end;
            end = run_end(i, false);
        }
        let hidden = if end - i >= RUN_LINES_FOLDED { i + 1..end - 1 } else { end..end };
        let bytes: usize = lines[hidden.clone()].iter().map(|line| line.len()).sum();
        let mut at = i;
        while at < end {
            if at == hidden.start && !hidden.is_empty() {
                let count = hidden.len();
                let what = if out.numbered { line_range(first_line + at, first_line + hidden.end - 1) } else { format!("{count} lines") };
                let marker = format!("[… {what} omitted: repeats or progress of the line above]\n");
                if marker.len() < bytes {
                    out.push_row(&marker, "", 0, first_line + at, Some((count, bytes)), None);
                    at = hidden.end;
                    continue;
                }
            }
            let (line, newline) = lines[at].strip_suffix('\n').map_or((lines[at], ""), |line| (line, "\n"));
            let (line, removed) = clip_line(line, LINE_MAX_CHARS);
            out.cut += removed;
            out.push_row(&format!("{line}{newline}"), lines[at], removed, first_line + at, None, kinds[at]);
            at += 1;
        }
        i = end;
    }
    out
}

impl<'a> Reduced<'a> {
    fn push_row(&mut self, text: &str, source: &'a str, removed: usize, line: usize, hidden: Option<(usize, usize)>, kind: Option<Kind>) {
        let start = self.text.len();
        self.text.push_str(text);
        if let Some((lines, bytes)) = hidden {
            self.hidden_lines += lines;
            self.hidden_bytes += bytes;
        }
        self.rows.push(Row { source, removed, start, end: self.text.len(), line, hidden, kind });
    }

    /// What follows it when it is shown to its end.
    fn suffix(&self, path: &str) -> String {
        let note = redraw_note(&self.text, self.redraws);
        if self.hidden_lines + self.cut == 0 {
            return note;
        }
        let sep = if note.is_empty() && !self.text.ends_with('\n') { "\n" } else { "" };
        format!("{note}{sep}{}\n", omission_marker(&Omitted { lines: self.hidden_lines, bytes: self.hidden_bytes + self.cut, place: "", path }))
    }

    fn cut(&self, share: f64, path: &str, stderr: bool) -> String {
        let scale = share / CUT_MAX_CHARS;
        let text = &self.text;
        let (head, head_units) = head_cut(text, scale);
        let tail = tail_cut(text, utf16_len(text), head, head_units, scale);
        let (from, to) = (head.after(), tail.byte.max(head.after()));
        let partial = usize::from(head.split) + usize::from(tail.split);
        let mut middle = Middle {
            first: 0,
            last: 0,
            lines: 0,
            bytes: to - from + partial * '\u{fffd}'.len_utf8(),
            numbered: self.numbered,
            outcomes: Vec::new(),
            failures: 0,
        };
        let mut detail = 0;
        for row in &self.rows {
            if row.end <= from || row.start >= to + usize::from(tail.split) {
                if let Some((lines, bytes)) = row.hidden {
                    middle.lines += lines;
                    middle.bytes += bytes;
                }
                middle.bytes += row.removed;
                continue;
            }
            if middle.first == 0 {
                middle.first = row.line;
            }
            middle.last = row.last_line();
            let line = &text[row.start..row.end];
            if let Some((lines, bytes)) = row.hidden {
                middle.lines += lines;
                middle.bytes = (middle.bytes + bytes).saturating_sub(line.len());
                detail = 0;
                continue;
            }
            middle.lines += usize::from(row.end <= to && line.ends_with('\n'));
            let inside = row.start >= from && row.end <= to;
            middle.bytes = if inside { (middle.bytes + row.source.len()).saturating_sub(line.len()) } else { middle.bytes + row.removed };
            let kind = row.kind.or((detail > 0 && !line.trim().is_empty()).then_some(Kind::Detail));
            detail = match kind {
                Some(Kind::Failure) => DETAIL_LINES,
                Some(Kind::Detail) => detail - 1,
                _ => 0,
            };
            if let Some(kind) = kind
                && inside
            {
                middle.failures += usize::from(kind == Kind::Failure);
                middle.outcomes.push(Candidate { line: row.line, text: Cow::Borrowed(row.source.trim_end_matches('\n')), rest: None, kind });
            }
        }
        let note = redraw_note(text, self.redraws);
        let shown = displayed(&head.head(text), stderr).into_owned();
        let shown_tail = format!("{}{note}", displayed(&tail.tail(text), stderr));
        let room = (share as usize).saturating_sub(utf16_len(&shown) + utf16_len(&shown_tail));
        middle.between(shown, &shown_tail, room, path)
    }
}

/// What the head and the tail leave out.
struct Middle<'a> {
    /// Its first and last log lines, 1-based, partly shown ones included.
    first: usize,
    last: usize,
    lines: usize,
    bytes: usize,
    numbered: bool,
    outcomes: Vec<Candidate<'a>>,
    /// The failure lines it has, among `outcomes` or not.
    failures: usize,
}

impl Middle<'_> {
    /// The UTF-16 units each outcome line gets of `room`, 0 for one not shown. The first failure and
    /// the last summary come before all else; then the failures and the summaries in their order, a
    /// repeated line once, each failure's detail only where it still fits.
    fn choose(&self, mut room: usize) -> Vec<usize> {
        /// A gap marker's length, at most.
        const GAP_CHARS: usize = 45;
        /// What cutting a line adds to it, at most.
        const CLIP_CHARS: usize = 35;
        /// The least a line that must be shown gets.
        const LEAST_CHARS: usize = 80;
        let cost = |at: usize, width: usize| utf16_len(&self.outcomes[at].shown(width).0) + 1;
        let mut widths = vec![0; self.outcomes.len()];
        let mut seen = HashSet::new();
        let first = self.outcomes.iter().position(|c| c.kind == Kind::Failure);
        // The total of a run that failed is a failure line too.
        let last = self.outcomes.iter().rposition(|c| match c.kind {
            Kind::Summary => true,
            Kind::Failure => is_total(&c.text),
            Kind::Detail => false,
        });
        let kept: Vec<usize> = [first, last.filter(|at| Some(*at) != first)].into_iter().flatten().collect();
        let each = (room / kept.len().max(1)).saturating_sub(GAP_CHARS + CLIP_CHARS).clamp(LEAST_CHARS, OUTCOME_LINE_MAX_CHARS);
        for at in kept {
            widths[at] = each;
            room = room.saturating_sub(cost(at, each) + GAP_CHARS);
            seen.insert(self.outcomes[at].text.as_ref());
        }
        for kind in [Kind::Failure, Kind::Summary] {
            for at in 0..self.outcomes.len() {
                if self.outcomes[at].kind != kind {
                    continue;
                }
                if widths[at] == 0 {
                    let cost = cost(at, OUTCOME_LINE_MAX_CHARS) + GAP_CHARS;
                    if cost > room || !seen.insert(self.outcomes[at].text.as_ref()) {
                        continue;
                    }
                    room -= cost;
                    widths[at] = OUTCOME_LINE_MAX_CHARS;
                }
                for (i, detail) in self.outcomes[at + 1..].iter().enumerate() {
                    if detail.kind != Kind::Detail || detail.line != self.outcomes[at].line + i + 1 {
                        break;
                    }
                    let cost = cost(at + i + 1, OUTCOME_LINE_MAX_CHARS);
                    if cost > room {
                        break;
                    }
                    room -= cost;
                    widths[at + i + 1] = OUTCOME_LINE_MAX_CHARS;
                }
            }
        }
        widths
    }

    fn between(self, head: String, tail: &str, room: usize, path: &str) -> String {
        let final_marker = |lines, bytes, place: &str| omission_marker(&Omitted { lines, bytes, place, path });
        let longest = format!(" in all; here {}; {} more failure lines among them", line_range(self.last, self.last + 1), self.failures);
        let widths = self.choose(room.saturating_sub(utf16_len(&final_marker(self.lines, self.bytes, &longest)) + 2));
        let mut out = head;
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        let (mut lines, mut bytes, mut next, mut gaps) = (self.lines, self.bytes, self.first, 0);
        let mut missed = self.failures;
        for (candidate, width) in self.outcomes.iter().zip(widths).filter(|(_, width)| *width > 0) {
            missed = missed.saturating_sub(usize::from(candidate.kind == Kind::Failure));
            if candidate.line > next {
                gaps += 1;
                let what = if self.numbered { line_range(next, candidate.line - 1) } else { format!("{} lines", candidate.line - next) };
                let _ = writeln!(out, "[… {what} omitted]");
            }
            let (text, shown) = candidate.shown(width);
            let _ = writeln!(out, "{text}");
            lines = lines.saturating_sub(1);
            bytes = bytes.saturating_sub(shown + 1);
            next = candidate.line + 1;
        }
        let mut place = String::new();
        if gaps > 0 {
            place.push_str(" in all");
        }
        if self.numbered && next <= self.last {
            place.push_str(if gaps > 0 { "; here " } else { ": " });
            place.push_str(&line_range(next, self.last));
        }
        if missed > 0 {
            let _ = write!(place, "; {missed} more failure lines among them");
        }
        let _ = write!(out, "{}\n{tail}", final_marker(lines, bytes, &place));
        out
    }
}

/// What precedes a tail replay: its outcome lines and the marker of the rest.
pub fn earlier_output(lines: usize, bytes: usize, failures: usize, outcomes: Vec<Candidate<'_>>, path: &str) -> String {
    let outcomes = outcomes.into_iter().filter(|c| c.line <= lines).collect();
    Middle { first: 1, last: lines, lines, bytes, numbered: true, outcomes, failures }.between(String::new(), "", EARLIER_OUTCOME_CHARS, path)
}

/// Max-min fair split of `budget` over the streams' natural lengths.
fn share_budget(lengths: &[f64], budget: f64) -> Vec<f64> {
    let mut shares = vec![0.0; lengths.len()];
    let mut open: Vec<usize> = (0..lengths.len()).collect();
    let mut left = budget.max(0.0);
    while !open.is_empty() {
        let fair = left / open.len() as f64;
        let fits: Vec<usize> = open.iter().copied().filter(|&i| lengths[i] <= fair).collect();
        if fits.is_empty() {
            for &i in &open {
                shares[i] = fair;
            }
            break;
        }
        for &i in &fits {
            shares[i] = lengths[i];
            left -= lengths[i];
        }
        open.retain(|i| !fits.contains(i));
    }
    shares
}

/// Delivers streams within one shared budget, each escaped: all whole, or within the cut budget.
/// `fixed` is what the result spends beside them.
pub fn fit_pieces(pieces: &[Piece<'_>], fixed: usize) -> Vec<String> {
    let full = delivery_full_chars();
    fit_pieces_at(pieces, full - fixed as f64, full.min(CUT_MAX_CHARS) - fixed as f64)
}

fn fit_pieces_at(pieces: &[Piece<'_>], whole_budget: f64, cut_budget: f64) -> Vec<String> {
    let escaped = |text: String| if text.contains('<') { escape_harness_tags(&text) } else { text };
    if pieces.iter().map(Piece::natural).sum::<f64>() <= whole_budget {
        return pieces
            .iter()
            .map(|piece| match &piece.body {
                Body::Text { text, redraws, .. } => escaped(format!("{}{}", displayed(text, piece.stderr), redraw_note(text, *redraws))),
                Body::Empty | Body::Edges(_) => String::new(),
            })
            .collect();
    }
    let reduced: Vec<Option<Reduced>> = pieces
        .iter()
        .map(|piece| match &piece.body {
            Body::Text { text, base, redraws } => Some(reduce(text, *base, *redraws)),
            Body::Empty | Body::Edges(_) => None,
        })
        .collect();
    let lengths: Vec<f64> = pieces
        .iter()
        .zip(&reduced)
        .map(|(piece, reduced)| reduced.as_ref().map_or_else(|| piece.natural(), |r| (utf16_len(&r.text) + utf16_len(&r.suffix(&piece.path))) as f64))
        .collect();
    let shares = share_budget(&lengths, cut_budget);
    pieces
        .iter()
        .zip(reduced)
        .zip(lengths.into_iter().zip(shares))
        .map(|((piece, reduced), (length, share))| {
            escaped(match (&piece.body, reduced) {
                (Body::Edges(edges), _) => edges.cut(share, &piece.path, piece.stderr),
                (_, Some(text)) if length <= share => format!("{}{}", displayed(&text.text, piece.stderr), text.suffix(&piece.path)),
                (_, Some(text)) => text.cut(share, &piece.path, piece.stderr),
                (_, None) => String::new(),
            })
        })
        .collect()
}

/// `renderShellOutputBody`: stdout, a break when it lacks one, stderr; `(no output)` when empty.
pub fn render_shell_output_body(stdout: &str, stderr: &str) -> String {
    let gap = if !stdout.is_empty() && !stderr.is_empty() && !stdout.ends_with('\n') { "\n" } else { "" };
    let body = format!("{stdout}{gap}{stderr}");
    if body.is_empty() { "(no output)".to_owned() } else { body }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_share_one_budget_fairly() {
        assert_eq!(share_budget(&[10.0, 100.0], 60.0), vec![10.0, 50.0]);
        assert_eq!(share_budget(&[f64::INFINITY, 20.0], 60.0), vec![40.0, 20.0]);
    }

    #[test]
    fn the_body_joins_streams_with_a_break_and_names_empty_output() {
        assert_eq!(render_shell_output_body("a", "b"), "a\nb");
        assert_eq!(render_shell_output_body("a\n", "b"), "a\nb");
        assert_eq!(render_shell_output_body("", ""), "(no output)");
    }

    #[test]
    fn parse_int_follows_javascript() {
        assert_eq!(parse_int_prefix("123abc"), Some(123));
        assert_eq!(parse_int_prefix("  -4"), Some(-4));
        assert_eq!(parse_int_prefix("abc"), None);
    }

    fn deliver(text: &str) -> String {
        fit_pieces(&[stripped_shell_piece(Cow::Borrowed(text), "/log/out", false)], 0).remove(0)
    }

    #[test]
    fn output_somewhat_over_the_old_limit_is_whole_and_longer_output_is_not() {
        let whole: String = (0..140).map(|i| format!("row {i} {}\n", "y".repeat(60))).collect();
        assert!((6_001..=10_000).contains(&whole.len()), "{}", whole.len());
        assert_eq!(deliver(&whole), whole);
        let json = format!("{{\"a\":\"{}\"}}\n", "z".repeat(7_000));
        assert_eq!(deliver(&json), json);

        let body: String = (0..3000).map(|i| format!("line {i}\n")).collect();
        let delivered = deliver(&body);
        assert!(delivered.starts_with("line 0\nline 1\n"));
        assert!(delivered.ends_with("line 2999\n"));
        let marker = delivered.lines().find(|line| line.starts_with("[… ")).unwrap();
        let first_in_tail: usize = delivered.split_once(marker).unwrap().1.lines().nth(1).unwrap().trim_start_matches("line ").parse().unwrap();
        assert!(marker.contains(&format!(" omitted: lines 11-{first_in_tail} — read with offset/limit or grep, full log: /log/out]")), "{marker}");
        assert!(utf16_len(&delivered) < 3_500);
    }

    /// The failure sits in the middle of a long log: it is delivered with its detail, and every gap names its lines.
    #[test]
    fn a_failure_in_the_middle_is_delivered_with_its_place() {
        let mut lines: Vec<String> = (1..=2_000).map(|i| format!("   Compiling crate-{} v0.{i}.0 (some/long/path/{i})", i * 7)).collect();
        lines[699] = "error[E0308]: mismatched types".into();
        lines[700] = "  --> src/lib.rs:4:5".into();
        lines[1_199] = "test result: ok. 40 passed; 0 failed; 0 ignored".into();
        let delivered = deliver(&(lines.join("\n") + "\n"));
        assert!(delivered.contains("\n[… lines 11-699 omitted]\nerror[E0308]: mismatched types\n  --> src/lib.rs:4:5\n"), "{delivered}");
        assert!(delivered.contains("\n[… lines 703-1199 omitted]\ntest result: ok. 40 passed; 0 failed; 0 ignored\n[… "), "{delivered}");
        assert!(delivered.contains(" omitted in all; here lines 1201-"), "{delivered}");
        assert!(utf16_len(&delivered) <= 6_000);
    }

    #[test]
    fn more_failures_than_fit_are_counted_and_the_bound_holds() {
        let body: String = (0..5_000).map(|i| format!("FAIL suite/case_{i} {}\nerror: 가나다 {i}\n", "p".repeat(80))).collect();
        let delivered = deliver(&body);
        assert!(delivered.contains(" more failure lines among them — read with"), "{delivered}");
        assert!(utf16_len(&delivered) <= 6_000, "{}", utf16_len(&delivered));
        let two = fit_pieces(&[stripped_shell_piece(Cow::Borrowed(&body), "/o", false), stripped_shell_piece(Cow::Borrowed(&body), "/e", true)], 1);
        assert!(two.iter().map(|text| utf16_len(text)).sum::<usize>() < 6_000);
    }

    #[test]
    fn repeats_and_progress_go_first_and_are_named() {
        let mut body = String::from("start\n");
        for i in 1..=600 {
            let _ = writeln!(body, "[{i}/600] downloading the archive");
        }
        body.push_str("Error: checksum mismatch\n");
        body.push_str(&"waiting for the lock\n".repeat(100));
        body.push_str("end\n");
        assert_eq!(
            deliver(&body),
            "start\n[1/600] downloading the archive\n[… lines 3-600 omitted: repeats or progress of the line above]\n[600/600] downloading the archive\n\
             Error: checksum mismatch\nwaiting for the lock\n[… lines 604-701 omitted: repeats or progress of the line above]\nwaiting for the lock\nend\n\
             [… 696 lines, 21.8 KB omitted — read with offset/limit or grep, full log: /log/out]\n"
        );
        // Rows that differ only in their numbers are data, not progress.
        let table: String = (0..2_000).map(|i| format!("{i} {} 12/24\n", i * 3)).collect();
        assert!(!deliver(&table).contains("repeats or progress"));
        for measured in [|i: usize| 100.0 - i as f64 / 30.0, |i: usize| i as f64 / 30.0] {
            let rows: String = (0..2_000).map(|i| format!("coverage {:.2}% of all\n", measured(i))).collect();
            assert!(!deliver(&rows).contains("repeats or progress"));
        }
    }

    #[test]
    fn redrawn_frames_are_said_to_be_left_out() {
        assert_eq!(deliver("a\r\n10%\r50%\r100%\r\ndone"), "a\n100%\ndone\n... [2 overwritten progress frames omitted]\n");
    }

    #[test]
    fn compacted_text_names_no_log_lines() {
        let body: String = (0..3000).map(|i| format!("line {i}\n")).collect();
        let delivered = fit_pieces(&[compacted_piece(&body, "/log/out", false)], 0).remove(0);
        assert!(delivered.contains(" KB omitted — read with"), "{delivered}");
    }

    #[test]
    fn an_over_long_line_keeps_its_start_and_its_end() {
        let json = format!("{{\"first\":1,{}\"last\":2}}", "x".repeat(12_480));
        let delivered = deliver(&json);
        assert!(delivered.starts_with("{\"first\":1,xxx") && delivered.contains("xxx\"last\":2}\n[… 0 lines, "), "{delivered}");
        let (head, rest) = delivered.split_once(&format!(" … [{} chars cut] … ", json.len() - 2_000)).unwrap();
        assert_eq!((head.len(), rest.find('\n')), (1_000, Some(1_000)));
        // In an omitted middle too, and the omitted total counts what was cut.
        let body = format!("{}{json}\n{}", "a line of text\nanother\n".repeat(10), (0..500).map(|i| format!("row {i}\n")).collect::<String>());
        let delivered = deliver(&body);
        let shown: usize = delivered.lines().filter(|line| !line.starts_with("[… ")).map(|line| line.len() + 1).sum();
        assert!(delivered.contains(&format!(", {} omitted", format_kb((body.len() - shown) as u64))), "{delivered}");
    }

    fn two_streams(body: &str) -> Vec<String> {
        fit_pieces(&[stripped_shell_piece(Cow::Borrowed(body), "/o", false), stripped_shell_piece(Cow::Borrowed(body), "/e", true)], 1)
    }

    #[test]
    fn a_failure_outlives_details_that_do_not_fit() {
        let row = |i: usize| format!("row {i} {}\n", "r".repeat(40));
        let rows: String = (0..200).map(row).collect();
        let body = format!("{rows}error: the cause {}\n  {}\n  {}\n{rows}", "c".repeat(400), "d".repeat(498), "e".repeat(498));
        for text in two_streams(&body) {
            assert!(text.contains("\nerror: the cause ccc"), "{text}");
            assert!(text.contains("ddd") && !text.contains("eee"), "{text}");
            assert!(utf16_len(&text) < 3_000);
        }
    }

    #[test]
    fn the_last_summary_outlives_earlier_failures_and_a_long_cleanup() {
        let failures: String = (0..300).map(|i| format!("error: case {i} {}\n", "f".repeat(300))).collect();
        let cleanup: String = (0..200).map(|i| format!("removing temporary folder {i}\n")).collect();
        for total in ["40 passed, 7 skipped in 9s", "test result: FAILED. 40 passed; 1 failed", "Found 300 errors.", "# fail 300"] {
            let body = format!("{failures}12 passed in 3s\n{total}\n{cleanup}");
            for text in [deliver(&body)].into_iter().chain(two_streams(&body)) {
                assert!(text.contains(&format!("\n{total}\n")), "{text}");
                assert!(text.starts_with("error: case 0 "), "{text}");
                assert!(utf16_len(&text) <= 6_000);
            }
        }
    }

    #[test]
    fn omitted_bytes_include_the_replacement_for_each_split_surrogate() {
        let head = "a".repeat(999);
        let tail = format!("{}\n{}", "c".repeat(999), "d".repeat(999));
        let body = format!("{head}😀{}\n{}\n{}😀{tail}", "b".repeat(999), "m".repeat(1040), ("m".repeat(999) + "\n").repeat(2));
        let delivered = fit_pieces_at(&[stripped_shell_piece(Cow::Borrowed(&body), "/l", false)], 6000.0, 6000.0).remove(0);
        // Each cut leaves half an emoji in the omitted middle. Each half weighs three
        // UTF-8 bytes there and is a replacement character on the visible side as well.
        assert_eq!(delivered, format!("{head}�\n[… 4 lines, 4.0 KB omitted: lines 1-5 — read with offset/limit or grep, full log: /l]\n�{tail}"),);
    }
}

/// `MIXDOG_SHELL_DELIVERY_MAX_CHARS`: the longest delivery that is not cut (a positive integer, else [`FULL_MAX_CHARS`]).
pub fn delivery_full_chars() -> f64 {
    static FULL: LazyLock<f64> = LazyLock::new(|| {
        std::env::var("MIXDOG_SHELL_DELIVERY_MAX_CHARS").ok().and_then(|raw| parse_int_prefix(&raw)).filter(|n| *n > 0).map_or(FULL_MAX_CHARS, |n| n as f64)
    });
    *FULL
}
/// A range of which only its ends and outcome lines were kept.
pub fn edges_piece(edges: Edges, path: &str, stderr: bool) -> Piece<'static> {
    Piece { body: Body::Edges(edges), path: path.to_owned(), stderr }
}

impl Edges {
    fn cut(&self, share: f64, path: &str, stderr: bool) -> String {
        let scale = share / CUT_MAX_CHARS;
        let head_text = escape_harness_tags(&self.head);
        let tail_text = escape_harness_tags(&self.tail);
        let head = head_cut(&head_text, scale).0.head(&head_text);
        let tail_at = tail_cut(&tail_text, utf16_len(&tail_text), Cut { byte: 0, split: false }, 0, scale);
        let tail = tail_at.tail(&tail_text);
        let first = self.base + count_newlines(&head) + 1;
        let tail_first = self.base + self.total_lines - count_newlines(&tail).min(self.total_lines) + 1;
        let tail_starts_a_line = !tail_at.split && tail_text[..tail_at.byte].ends_with('\n');
        let last = (tail_first - usize::from(tail_starts_a_line)).max(first);
        let whole_from = first + usize::from(!head.ends_with('\n'));
        let outcomes = self
            .outcomes
            .iter()
            .filter(|c| (whole_from..tail_first).contains(&c.line))
            .map(|c| Candidate {
                line: c.line,
                text: Cow::Owned(escape_harness_tags(&c.text)),
                rest: c.rest.as_ref().map(|rest| LineRest { end: escape_harness_tags(&rest.end), line_bytes: rest.line_bytes }),
                kind: c.kind,
            })
            .collect();
        // The failures the head and the tail show, a line shown in part included.
        let failures = |text: &str| {
            text.split_inclusive('\n').filter(|line| line.ends_with('\n') && outcome_of(&line.replace("&lt;", "<")) == Some(Kind::Failure)).count()
        };
        let head_lines: usize = head_text.split_inclusive('\n').take(whole_from - self.base - 1).map(str::len).sum();
        let tail_line = tail_text[..tail_at.byte].rfind('\n').map_or(0, |at| at + 1);
        let shown_failures = failures(&head_text[..head_lines]) + failures(&tail_text[tail_line..]);
        let middle = Middle {
            first,
            last,
            lines: self.total_lines.saturating_sub(count_newlines(&head)).saturating_sub(count_newlines(&tail)),
            bytes: self.total_bytes.saturating_sub(head.len()).saturating_sub(tail.len()),
            numbered: true,
            outcomes,
            failures: self.failures.saturating_sub(shown_failures),
        };
        let (head, tail) = (displayed(&head, stderr).into_owned(), displayed(&tail, stderr));
        let room = (share as usize).saturating_sub(utf16_len(&head) + utf16_len(&tail));
        middle.between(head, &tail, room, path)
    }
}

/// What a shown part of a piece displays: a `stderr` part folds its line-ending warnings, after the
/// cut, so markers and counts still describe the raw text.
fn displayed(part: &str, stderr: bool) -> Cow<'_, str> {
    if stderr { collapse_line_ending_warnings(Cow::Borrowed(part)) } else { Cow::Borrowed(part) }
}

/// Prepared text that starts after `base` lines of the log at `path`, `redraws` of its frames already folded.
pub fn text_piece(text: &str, base: usize, redraws: usize, path: &str, stderr: bool) -> Piece<'static> {
    piece_of(Cow::Owned(text.to_owned()), Some(base), redraws, path, stderr)
}

fn piece_of<'a>(text: Cow<'a, str>, base: Option<usize>, redraws: usize, path: &str, stderr: bool) -> Piece<'a> {
    let text = if text.contains('<') { Cow::Owned(escape_harness_tags(&text)) } else { text };
    Piece { body: Body::Text { text, base, redraws }, path: path.to_owned(), stderr }
}

/// A whole stripped stream, its lines the log's.
pub(super) fn stripped_shell_piece<'a>(text: Cow<'a, str>, path: &str, stderr: bool) -> Piece<'a> {
    let (text, redraws) = fold_frames(text);
    piece_of(text, Some(0), redraws, path, stderr)
}

/// A compacted stream: its lines are not those of the log that recovers it.
pub(super) fn compacted_piece<'a>(text: &'a str, path: &str, stderr: bool) -> Piece<'a> {
    let (text, redraws) = fold_frames(ansi_stripped(text));
    piece_of(text, None, redraws, path, stderr)
}
