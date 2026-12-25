//! Which output lines decide how a command ended, and which only show progress. A wrong guess costs
//! room, never knowledge: every line a delivery leaves out is named there.

use std::collections::VecDeque;
use std::sync::LazyLock;

use regex::Regex;

use super::delivery::DETAIL_LINES;
use super::text::count_newlines;
use super::text::strip_ansi;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Failure,
    /// A count of what passed.
    Summary,
    /// A line after a failure, with its message or place.
    Detail,
}

/// Every line [`FAILURE`] or [`SUMMARY`] can match contains one of these.
static MAYBE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(r"(?i-u)err|fail|panic|fatal|critical|exception|traceback|uncaught|unhandled|segmentation|not ok|not found|not recognized|pass|exit|\xe2\x9c[\x96-\x98]").expect("static pattern")
});

static FAILURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)
        ^\W*(?i:error|fatal(?:\ error)?|panic|traceback|failures?|failed)(?:\s*[:\[!]|\s\(|\s+[A-Z]+\d+:|\s*$)
        |^\W*(?:npm\ (?i:err!|error)|(?i:uncaught|unhandled)\s)
        |^(?:\S+\s+){0,3}\[?(?:ERROR|FATAL|PANIC|CRITICAL)\]?(?:[\s:]|$)
        |^(?:\S[^:]*(?::\d+){1,2}:|\S+\(\d+(?:,\d+)*\)\s?:|[\w./\\-]+:)\s*(?i:fatal\ )?(?i:error)\s*(?:[:\[]|[A-Z]+\d+)
        |^\W*[\w.]*(?:Error|Exception)(?:\s*\[\w+\])?:
        |panicked\ at\s
        |^\s*not\ ok\s
        |^\s*[✖✗✘]\s
        |(?:^|[^\w-])FAIL(?:ED|URE)?(?:[^\w-]|$)
        |(?:^|[^\w.])[1-9]\d*\ (?:tests?\ )?(?i:failed|failures?|errors?)(?:\W|$)
        |^\W*(?i:failed|failures?|fail|errors?)\s*[:=]?\s+[1-9]\d*\s*$
        |(?i:exit(?:ed)?(?:\ with)?(?:\ exit)?\ (?:code|status)[:=\s]+[1-9])
        |(?i:segmentation\ fault|command\ not\ found|is\ not\ recognized\ as)",
    )
    .expect("static pattern")
});

static SUMMARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:^|\W)\d+ (?:tests? )?pass(?:ed|ing)(?:\W|$)|^# pass \d").expect("static pattern"));

static FAILED_TOTAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^\w.])\d+ (?:\w+ )?(?:failed|failures?|errors?)(?:\W|$)|^\W*(?:failed|failures?|fail|errors?)\s*[:=]?\s+\d+\s*$")
        .expect("static pattern")
});

/// Whether a line, its colours stripped, sums a run up: how many passed or failed.
pub fn is_total(line: &str) -> bool {
    SUMMARY.is_match(line) || FAILED_TOTAL.is_match(line)
}

/// Whether a line, its colours stripped, reports a failure or a result.
pub fn outcome_of(line: &str) -> Option<Kind> {
    if !MAYBE.is_match(line.as_bytes()) {
        return None;
    }
    if FAILURE.is_match(line) {
        Some(Kind::Failure)
    } else if SUMMARY.is_match(line) {
        Some(Kind::Summary)
    } else {
        None
    }
}

/// What a progress line counts, and the words around it.
pub struct Progress {
    /// Its letters and digits but for the counts: a bar's fill is no difference.
    rest: String,
    /// Each count with its total, `None` for a percentage.
    counts: Vec<(f64, Option<f64>)>,
}

impl Progress {
    pub fn of(line: &str) -> Option<Self> {
        static COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\s*/\s*(\d+)|(\d+(?:\.\d+)?)\s?%").expect("static pattern"));
        if !line.contains(['/', '%']) {
            return None;
        }
        let number = |m: regex::Match<'_>| m.as_str().parse::<f64>().ok();
        let counts = COUNT
            .captures_iter(line)
            .map(|m| match (m.get(1), m.get(2), m.get(3)) {
                (Some(at), Some(of), _) => Some((number(at)?, Some(number(of)?))),
                (_, _, percent) => Some((number(percent?)?, None)),
            })
            .collect::<Option<Vec<_>>>()?;
        let rest = COUNT.replace_all(line, "").chars().filter(|c| c.is_alphanumeric()).collect();
        (!counts.is_empty()).then_some(Self { rest, counts })
    }

    /// `next` says the same further along: no count went back or changed its total, and one grew.
    pub fn advances_to(&self, next: &Self) -> bool {
        self.rest == next.rest
            && self.counts.len() == next.counts.len()
            && self.counts.iter().zip(&next.counts).all(|(a, b)| a.0 <= b.0 && a.1 == b.1)
            && self.counts.iter().zip(&next.counts).any(|(a, b)| a.0 < b.0)
    }

    /// Whether what led here was progress: percentages alone are only when they reach the whole,
    /// else they may be measurements.
    pub fn finished(&self) -> bool {
        self.counts.iter().any(|(at, of)| of.is_some() || *at == 100.0)
    }
}

/// Bytes of one line that are read to judge it.
const LINE_BYTES: usize = 2_048;
/// Bytes kept of the end of a line longer than that.
const END_BYTES: usize = 2_048;
/// Bytes kept of the first failures, and again of the last outcome lines.
const KEEP_BYTES: usize = 8 * 1024;

pub struct Kept {
    /// The 1-based line of the stream.
    pub line: usize,
    pub bytes: Vec<u8>,
    /// Of a line longer than `bytes`, its last bytes and its whole length.
    pub end: Option<(Vec<u8>, usize)>,
    pub kind: Kind,
}

impl Kept {
    fn size(&self) -> usize {
        self.bytes.len() + self.end.as_ref().map_or(0, |(end, _)| end.len())
    }
}

fn judge(line: &[u8]) -> Option<Kind> {
    let line = &line[..line.len().min(LINE_BYTES)];
    if MAYBE.is_match(line) { outcome_of(strip_ansi(&String::from_utf8_lossy(line)).trim_end()) } else { None }
}

/// The failures among the complete lines of `bytes`, which start a line, as the scan counts them.
pub fn failures_in(bytes: &[u8]) -> usize {
    if !MAYBE.is_match(bytes) {
        return 0;
    }
    bytes.split_inclusive(|b| *b == b'\n').filter_map(|line| line.strip_suffix(b"\n")).filter(|line| judge(line) == Some(Kind::Failure)).count()
}

/// Keeps outcome lines of a stream as it passes, the first failures, the last outcomes and the last
/// summary, and counts every failure.
#[derive(Default)]
pub struct OutcomeScan {
    /// The start of the line still open.
    open: Vec<u8>,
    /// Its last bytes past those, and its length.
    open_end: Vec<u8>,
    open_len: usize,
    lines: usize,
    pub failures: usize,
    summary: Option<Kept>,
    detail: usize,
    first: Vec<Kept>,
    first_bytes: usize,
    first_full: bool,
    last: VecDeque<Kept>,
    last_bytes: usize,
}

impl OutcomeScan {
    pub fn push(&mut self, bytes: &[u8]) {
        if self.open.is_empty() && self.detail == 0 && !MAYBE.is_match(bytes) {
            self.lines += count_newlines(bytes);
            let open = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
            self.extend_open(&bytes[open..]);
            return;
        }
        for chunk in bytes.split_inclusive(|b| *b == b'\n') {
            match chunk.strip_suffix(b"\n") {
                Some(end) => {
                    self.extend_open(end);
                    self.lines += 1;
                    self.close_line();
                    self.open.clear();
                    self.open_end.clear();
                    self.open_len = 0;
                }
                None => self.extend_open(chunk),
            }
        }
    }

    fn extend_open(&mut self, bytes: &[u8]) {
        self.open_len += bytes.len();
        let (start, rest) = bytes.split_at(bytes.len().min(LINE_BYTES - self.open.len()));
        self.open.extend_from_slice(start);
        self.open_end.extend_from_slice(&rest[rest.len().saturating_sub(END_BYTES)..]);
        if self.open_end.len() > 2 * END_BYTES {
            self.open_end.drain(..self.open_end.len() - END_BYTES);
        }
    }

    fn close_line(&mut self) {
        let kind = judge(&self.open).or((self.detail > 0 && !self.open.trim_ascii().is_empty()).then_some(Kind::Detail));
        self.detail = match kind {
            Some(Kind::Failure) => DETAIL_LINES,
            Some(Kind::Detail) => self.detail - 1,
            Some(Kind::Summary) | None => 0,
        };
        if let Some(kind) = kind {
            self.failures += usize::from(kind == Kind::Failure);
            let end = &self.open_end[self.open_end.len().saturating_sub(END_BYTES)..];
            let (bytes, end) = if self.open_len == self.open.len() + end.len() {
                ([self.open.as_slice(), end].concat(), None)
            } else {
                (self.open.clone(), Some((end.to_vec(), self.open_len)))
            };
            self.keep(Kept { line: self.lines, bytes, end, kind });
        }
    }

    fn keep(&mut self, row: Kept) {
        if row.kind == Kind::Summary {
            if let Some(before) = self.summary.replace(row) {
                self.keep_last(before);
            }
            return;
        }
        if !self.first_full && self.first_bytes + row.size() <= KEEP_BYTES {
            self.first_bytes += row.size();
            self.first.push(row);
            return;
        }
        self.first_full = true;
        self.keep_last(row);
    }

    fn keep_last(&mut self, row: Kept) {
        self.last_bytes += row.size();
        self.last.push_back(row);
        while self.last_bytes > KEEP_BYTES {
            let Some(dropped) = self.last.pop_front() else { break };
            self.last_bytes -= dropped.size();
        }
    }

    /// The kept lines in their order.
    pub fn rows(&self) -> Vec<&Kept> {
        let mut rows: Vec<&Kept> = self.first.iter().chain(&self.last).chain(&self.summary).collect();
        rows.sort_by_key(|row| row.line);
        rows
    }

    #[cfg(test)]
    pub fn retained_bytes(&self) -> usize {
        self.open.capacity() + self.open_end.capacity() + self.first_bytes + self.last_bytes + self.summary.as_ref().map_or(0, Kept::size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_of_common_tools_are_recognised_and_plain_code_is_not() {
        for line in [
            "error[E0308]: mismatched types",
            "src/a.ts(4,5): error TS2322: Type 'x'",
            "main.c:3:4: fatal error: x.h: No such file",
            "thread 'a' panicked at src/lib.rs:4:5:",
            "test result: FAILED. 3 passed; 1 failed; 0 ignored",
            "--- FAIL: TestX (0.00s)",
            "not ok 4 - parses",
            "✖ parses (3ms)",
            "npm ERR! code ELIFECYCLE",
            "Traceback (most recent call last):",
            "ValueError: 잘못된 값",
            "2026-01-01 10:00:00 ERROR worker stopped",
            "fatal: not a git repository",
            "# fail 2",
            "Process exited with code 3",
            "Found 2 errors.",
        ] {
            assert_eq!(outcome_of(line), Some(Kind::Failure), "{line}");
        }
        for line in ["12 passed in 0.4s", "# pass 40", "test result: ok. 4 passed; 0 failed; 0 ignored"] {
            assert_eq!(outcome_of(line), Some(Kind::Summary), "{line}");
        }
        for line in ["    let error = read()?;", "src/error.rs", "0 errors, 0 warnings", "# fail 0", "pub fn failed(code: u8)", "throw new Error('x')"] {
            assert_eq!(outcome_of(line), None, "{line}");
        }
    }

    #[test]
    fn progress_is_the_same_line_with_a_count_that_grows() {
        let advances = |a: &str, b: &str| matches!((Progress::of(a), Progress::of(b)), (Some(a), Some(b)) if a.advances_to(&b));
        assert!(advances("[3/90] build a", "[4/90] build a"));
        assert!(advances("[##   ]  9.5% of 10 MB", "[###  ] 12% of 10 MB"));
        assert!(!advances("[3/90] build a", "[4/90] build b"));
        assert!(!advances("cpu 40% mem 10%", "cpu 38% mem 11%"));
        assert!(!advances("run 1: 45% faster", "run 2: 47% faster"));
        assert!(!advances("12/24 05:00 7", "12/25 05:00 9"));
        assert!(!advances("10 20 30", "11 21 31"));
        assert!(!Progress::of("cpu 40%").unwrap().finished() && Progress::of("done 100%").unwrap().finished());
    }

    #[test]
    fn a_scan_keeps_the_last_summary_and_the_end_of_a_long_line() {
        let mut scan = OutcomeScan::default();
        scan.push(b"9 passed\n");
        scan.push(format!("error: {} the end\n", "x".repeat(9_000)).as_bytes());
        scan.push("error: later\n".repeat(4_000).as_bytes());
        let rows = scan.rows();
        assert_eq!((rows[0].line, rows[0].kind), (1, Kind::Summary));
        let (end, len) = rows[1].end.as_ref().unwrap();
        assert!(end.ends_with(b" the end") && *len == 9_015);
        assert_eq!(scan.failures, 4_001);
    }

    /// The scan keeps the same lines however the stream is split, within its bound.
    #[test]
    fn a_scan_keeps_first_and_last_outcomes_across_any_split() {
        let mut text = String::new();
        for i in 1..=4_000 {
            let _ = std::fmt::Write::write_fmt(
                &mut text,
                format_args!("{}\n", if i % 10 == 0 { format!("\x1b[31merror\x1b[0m: case {i}") } else { format!("step {i}") }),
            );
        }
        let kept = |size: usize| {
            let mut scan = OutcomeScan::default();
            text.as_bytes().chunks(size).for_each(|chunk| scan.push(chunk));
            assert!(scan.first_bytes + scan.last_bytes <= 2 * KEEP_BYTES);
            scan.rows().iter().map(|row| (row.line, row.kind, row.bytes.clone())).collect::<Vec<_>>()
        };
        let whole = kept(text.len());
        assert_eq!((whole[0].0, whole[0].1), (10, Kind::Failure));
        assert_eq!((whole[1].0, whole[1].1), (11, Kind::Detail));
        assert_eq!(whole.last().unwrap().0, 4_000);
        assert_eq!(kept(7), whole);
        let mut scan = OutcomeScan::default();
        text.as_bytes().chunks(7).for_each(|chunk| scan.push(chunk));
        assert_eq!((scan.failures, failures_in(text.as_bytes())), (400, 400), "every failure counts, kept or not");
    }
}
