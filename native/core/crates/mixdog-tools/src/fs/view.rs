//! Line views: a file's text as one `read` or `edit` result showed it, kept per session so that `edit` can name lines
//! by number. A read's view is named by a tag hashed from the whole normalized file: eight hex digits; the view of an
//! edit's result or refusal by a tag of its own, which only that result prints.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::tool::ToolContext;
use sha2::Digest as _;

use super::left_out::Showing;
use super::read::clip_line;
use super::read_state::FileVersion;

/// A file larger than this gets no view.
pub(crate) const MAX_VIEW_FILE_BYTES: u64 = 4 * 1024 * 1024;
const VIEWS_PER_FILE: usize = 4;
pub(super) const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
/// The memory what evicted views showed may hold, all sessions together.
const MAX_RETIRED_BYTES: usize = 1024 * 1024;
/// The memory the rows searches showed may hold, all sessions together.
const MAX_SEARCHED_BYTES: usize = 1024 * 1024;
/// Rows shown either side of a changed or refused range.
pub(super) const CONTEXT_ROWS: u64 = 2;
/// Rows an edit's result shows at each end of a longer run it wrote.
const WRITTEN_EDGE_ROWS: u64 = 20;
/// How far from a vanished range a neighbour is looked for to place it in the current file.
const NEIGHBOUR_REACH: u64 = 20;
/// What an offload preview of a long tool result keeps of it, in UTF-16 units: at least its first `PREVIEW_HEAD` and at
/// most its last `PREVIEW_TAIL` (`build_preview` in `mixdog-agent`'s `offload.rs`); text reaches a result only after it.
pub const PREVIEW_HEAD: usize = 185;
pub const PREVIEW_TAIL: usize = 205;
/// The longest answer, in UTF-16 units, that reaches the model whole: `mixdog-agent`'s offload leaves a preview of a
/// longer one (a grep's, and any other tool's).
pub const GREP_INLINE_MAX: usize = 20_000;
pub const RESULT_INLINE_MAX: usize = 50_000;
const TAG_NOTE: &str = "Edit these rows by number by giving the view on the line above as view. A result that reached you cut short, as a preview, names no view to use, and a row it left out is in no view: read those rows before editing them by number.";

/// Offsets address the original UTF-8 text for splices; comparisons and tags see only the numbered rows.
#[derive(Debug, Default)]
pub(super) struct Lines {
    text: Box<str>,
    starts: Box<[u32]>,
}

impl Lines {
    pub(super) fn len(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    pub(super) fn get(&self, i: usize) -> Option<&str> {
        let &[start, end] = self.starts.get(i..)?.first_chunk::<2>()?;
        let line = &self.text[start as usize..end as usize];
        let line = line.strip_suffix('\n').unwrap_or(line);
        Some(line.strip_suffix('\r').unwrap_or(line))
    }

    pub(super) fn rows(&self, range: Range<usize>) -> impl Iterator<Item = &str> {
        range.map(|i| self.get(i).expect("line within the view"))
    }

    pub(super) fn bytes(&self) -> usize {
        size_of::<Self>() + self.text.len() + size_of_val(&*self.starts)
    }

    /// Check the offset budget before splitting a pending view. The last offset ends the last numbered row.
    pub(super) fn within(text: Box<str>, budget: usize) -> Option<Self> {
        let skip = text.len() - text.strip_prefix('\u{feff}').unwrap_or(&text).len();
        let body = &text[skip..];
        let tail = body.rsplit('\n').next().unwrap_or_default();
        let final_row = !matches!(tail, "" | "\r");
        let slots = body.bytes().filter(|&b| b == b'\n').count() + 1 + usize::from(final_row);
        if size_of::<Self>() + text.len() + slots * size_of::<u32>() > budget {
            return None;
        }
        let mut starts = Vec::with_capacity(slots);
        starts.push(skip as u32);
        starts.extend(text.match_indices('\n').map(|(at, _)| u32::try_from(at + 1).expect("view offsets fit in u32")));
        if final_row {
            starts.push(u32::try_from(text.len()).expect("view offsets fit in u32"));
        }
        Some(Self { text, starts: starts.into_boxed_slice() })
    }
}

impl PartialEq for Lines {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && (self.text == other.text || self.rows(0..self.len()).eq(other.rows(0..other.len())))
    }
}

/// A file's lines as `read` numbers them: no BOM, no extra row after the final break.
pub(super) fn text_lines(text: &str) -> Lines {
    Lines::within(text.into(), usize::MAX).expect("unbudgeted view")
}

pub(super) type Hash = [u8; 32];

/// The hash of a file's normalized lines; every line ends in a break, so no two line lists hash the same input.
fn digest_of(lines: &Lines) -> Hash {
    let mut hasher = sha2::Sha256::new();
    for line in lines.rows(0..lines.len()) {
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize().into()
}

/// The hash of a file's bytes as stored: its line ends, BOM, final break and encoding included.
pub(super) fn digest_bytes(bytes: &[u8]) -> Hash {
    sha2::Sha256::digest(bytes).into()
}

/// The tag of a text with hash `digest`: its first four bytes as upper-case hex.
fn tag_of(digest: &Hash) -> String {
    digest[..4].iter().map(|b| format!("{b:02X}")).collect()
}

/// The tag of the text `lines`.
pub(super) fn tag_of_lines(lines: &Lines) -> String {
    tag_of(&digest_of(lines))
}

/// The hash the tag of the `serial`th result's view of the text hashing to `digest` is taken from.
fn salted(digest: &Hash, serial: u64) -> Hash {
    let mut hasher = sha2::Sha256::new();
    hasher.update(digest);
    hasher.update(serial.to_le_bytes());
    hasher.finalize().into()
}

/// What showed a view's rows to the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    /// A read whose answer delivered them, in the model response numbered so ([`CallOptions::response`]; `None` for a caller
    /// that does not number responses).
    ///
    /// [`CallOptions::response`]: mixdog_core_api::domain::tool::CallOptions::response
    Read(Option<u64>),
    /// An edit's result or refusal, which prints the view's own tag below its rows; what it delivers is noted apart
    /// ([`ViewStore::deliver`]).
    Result,
}

/// Which of a view's rows reached the model by which response: `earlier` in responses before `last`, `latest` in
/// response `last`. Rows of a read in no numbered response are in neither.
#[derive(Clone, Debug, Default)]
struct Delivered {
    earlier: Shown,
    latest: Shown,
    last: Option<u64>,
}

impl Delivered {
    fn add(&mut self, shown: &Shown, response: u64) {
        let into = match self.last {
            Some(last) if response < last => &mut self.earlier,
            Some(last) if response == last => &mut self.latest,
            _ => {
                self.earlier = std::mem::take(&mut self.earlier).union(std::mem::take(&mut self.latest));
                self.last = Some(response);
                &mut self.latest
            }
        };
        *into = std::mem::take(into).union(shown.clone());
    }

    /// `older`'s rows joined to these.
    fn join(&mut self, older: &Self) {
        self.earlier = std::mem::take(&mut self.earlier).union(older.earlier.clone());
        if let Some(last) = older.last {
            self.add(&older.latest, last);
        }
    }

    /// The rows that responses before `response` delivered.
    fn before(&self, response: u64) -> Shown {
        match self.last {
            Some(last) if last < response => self.earlier.clone().union(self.latest.clone()),
            _ => self.earlier.clone(),
        }
    }

    fn shrink(&mut self) {
        self.earlier.shrink();
        self.latest.shrink();
    }

    fn bytes(&self) -> usize {
        self.earlier.bytes() + self.latest.bytes()
    }
}

/// Whether `tag` has a tag's shape: eight upper-case hex digits.
fn is_tag(tag: &str) -> bool {
    tag.len() == 8 && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
}

/// The tag a `view` argument names: `AB12CD34`, `#AB12CD34` or a whole `[path#AB12CD34]` line.
pub(super) fn parse_tag(raw: &str) -> Option<String> {
    let tag = raw.trim().trim_end_matches(']').rsplit('#').next()?.trim().to_ascii_uppercase();
    is_tag(&tag).then_some(tag)
}

/// The line that names a view above the rows that show it.
pub(super) fn header(shown_path: &str, tag: &str) -> String {
    // A result opening with `[error` reads as a failure to the result classifiers; `./` names the same file.
    let path = if shown_path.get(..5).is_some_and(|head| head.eq_ignore_ascii_case("error")) { format!("./{shown_path}") } else { shown_path.to_owned() };
    format!("[{path}#{tag}]")
}

/// `above`, then the view line `header` and `below`: a result that reaches the model as an offload preview shows the tag
/// only with everything above it. The tag ends within what any preview keeps of the head, or more follows it than any
/// keeps of the tail, a note after it making up the difference.
pub(super) fn tag_below(above: &str, header: &str, below: &str) -> String {
    let units = |text: &str| text.encode_utf16().count();
    let mut out = format!("{above}\n{header}");
    if !below.is_empty() {
        out.push('\n');
        out.push_str(below);
    }
    // Through the tag's last digit: the line break above the header counts, its closing bracket does not.
    let through_tag = units(above) + units(header);
    if through_tag > PREVIEW_HEAD && units(&out) - through_tag < PREVIEW_TAIL {
        out.push('\n');
        out.push_str(TAG_NOTE);
    }
    out
}

/// Whether `line` is a `[path#TAG]` line naming a view, which is no file text.
pub fn is_view_header(line: &str) -> bool {
    view_header_path(line).is_some()
}

pub fn view_header_path(line: &str) -> Option<&str> {
    line.strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .and_then(|l| l.rsplit_once('#'))
        .filter(|(path, tag)| !path.is_empty() && !path.contains('\n') && is_tag(tag))
        .map(|(path, _)| path)
}

/// Sorted line numbers as inclusive runs.
fn runs(lines: impl IntoIterator<Item = u64>) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    for n in lines {
        match out.last_mut() {
            Some((_, end)) if n <= *end + 1 => *end = (*end).max(n),
            _ => out.push((n, n)),
        }
    }
    out
}

fn merge(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.retain(|(a, b)| a <= b);
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (a, b) in ranges {
        match out.last_mut() {
            Some((_, end)) if a <= *end + 1 => *end = (*end).max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

fn covers(ranges: &[(u64, u64)], a: u64, b: u64) -> bool {
    ranges.iter().any(|&(x, y)| x <= a && b <= y)
}

/// What results showed of a file: the lines shown at their numbers (1-based, inclusive runs), and among them the lines one
/// result showed whole at that number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Shown {
    pub seen: Vec<(u64, u64)>,
    pub whole: Vec<(u64, u64)>,
}

impl Shown {
    fn whole(len: usize) -> Self {
        let all = if len == 0 { Vec::new() } else { vec![(1, len as u64)] };
        Self { seen: all.clone(), whole: all }
    }

    /// What `lines` shows, `whole` the lines among them it shows whole (both sorted).
    fn of(lines: Vec<u64>, whole: Vec<u64>) -> Self {
        Self { seen: runs(lines), whole: runs(whole) }
    }

    /// Both together: a line counts as whole only where one of them showed it whole at that number.
    fn union(self, other: Self) -> Self {
        let mut seen = self.seen;
        seen.extend(other.seen);
        let mut whole = self.whole;
        whole.extend(other.whole);
        Self { seen: merge(seen), whole: merge(whole) }
    }

    /// These, carried onto another text through `map` (line index here to index there): only a line that keeps its number,
    /// since a result showed it at that number.
    pub fn carried(&self, map: &[Option<usize>]) -> Self {
        let stays = |n: &u64| map.get(*n as usize - 1).copied().flatten() == Some(*n as usize - 1);
        let kept = |runs: &[(u64, u64)]| runs.iter().flat_map(|&(a, b)| a..=b).filter(stays).collect::<Vec<u64>>();
        Self::of(kept(&self.seen), kept(&self.whole))
    }

    /// These without `other`'s.
    fn minus(self, other: &Self) -> Self {
        let cut = |mut runs: Vec<(u64, u64)>, cuts: &[(u64, u64)]| {
            for &(x, y) in cuts {
                runs = runs
                    .into_iter()
                    .flat_map(|(a, b)| [(a < x).then(|| (a, b.min(x.saturating_sub(1)))), (b > y).then(|| (a.max(y + 1), b))])
                    .flatten()
                    .collect();
            }
            runs
        };
        Self { seen: cut(self.seen, &other.seen), whole: cut(self.whole, &other.whole) }
    }

    fn shrink(&mut self) {
        self.seen.shrink_to_fit();
        self.whole.shrink_to_fit();
    }

    fn bytes(&self) -> usize {
        (self.seen.capacity() + self.whole.capacity()) * size_of::<(u64, u64)>()
    }
}

/// One view of a file.
#[derive(Clone, Debug)]
pub(super) struct View {
    pub tag: String,
    /// The hash the tag is taken from: the text's [`digest_of`] for a read's view, [`salted`] for a result's.
    key: Hash,
    digest: Hash,
    /// [`digest_bytes`] of the file the view was taken from.
    raw: Hash,
    pub lines: Arc<Lines>,
    shown: Shown,
    /// A read's view; otherwise an edit's result or refusal showed its rows.
    read: bool,
    /// Which responses delivered its rows.
    delivered: Delivered,
    /// The view a call naming none takes its numbers from, when the file's newest read view is of other bytes: `tag` is
    /// that read's, `lines` the file's now.
    pub changed: bool,
}

impl View {
    fn new(key: Hash, digest: Hash, raw: Hash, lines: Arc<Lines>, read: bool) -> Self {
        Self { tag: tag_of(&key), key, digest, raw, lines, shown: Shown::default(), read, delivered: Delivered::default(), changed: false }
    }

    /// Whether a read showed the view's rows; otherwise an edit's result or refusal did.
    pub fn is_read(&self) -> bool {
        self.read
    }

    /// The view with only the rows that responses before `response` delivered.
    #[cfg(test)]
    pub fn delivered_before(&self, response: u64) -> Self {
        Self { shown: self.delivered.before(response), ..self.clone() }
    }

    /// Whether results showed lines `a..=b` at these numbers, whole or truncated.
    pub fn shows(&self, a: u64, b: u64) -> bool {
        covers(&self.shown.seen, a, b)
    }

    /// Whether the view was taken from bytes hashing to `raw` ([`digest_bytes`]).
    pub fn is_of(&self, raw: &Hash) -> bool {
        self.raw == *raw
    }

    /// The first of lines `a..=b` no result showed whole at its number.
    pub fn clipped_in(&self, a: u64, b: u64) -> Option<u64> {
        let mut n = a;
        for &(x, y) in &self.shown.whole {
            if y < n {
                continue;
            }
            if x > n {
                break;
            }
            n = y + 1;
        }
        (n <= b).then_some(n)
    }

    fn add(&mut self, shown: &Shown, source: Source) {
        self.shown = std::mem::take(&mut self.shown).union(shown.clone());
        if let Source::Read(Some(response)) = source {
            self.delivered.add(shown, response);
        }
    }

    /// The memory the view holds: its text and offsets, its runs, itself.
    fn bytes(&self) -> usize {
        self.lines.bytes() + 2 * size_of::<usize>() + self.shown.bytes() + self.delivered.bytes() + self.tag.capacity() + size_of::<Self>()
    }

    /// What this view showed, carried onto another text through `map` ([`Shown::carried`]).
    pub fn carried(&self, map: &[Option<usize>]) -> Shown {
        self.shown.carried(map)
    }
}

#[derive(Default)]
struct Inner {
    files: HashMap<(String, String), FileViews>,
    bytes: usize,
    clock: u64,
    /// Results' views recorded so far, which salts each one's tag.
    results: u64,
    /// What evicted views showed, oldest first.
    retired: VecDeque<Retired>,
    retired_bytes: usize,
    /// The rows searches showed, per session and file.
    searched: HashMap<(String, String), SearchedRows>,
    searched_bytes: usize,
    /// What each call of a session's newest numbered response showed.
    noted: Vec<Noted>,
}

/// What one call's result showed, kept while its response is its session's newest: a result cut short afterwards takes
/// back its own rows and no other call's.
struct Noted {
    scope: String,
    response: u64,
    call: String,
    path: String,
    rows: NotedRows,
}

enum NotedRows {
    /// Rows delivered through the view `tag`.
    View { tag: String, shown: Shown },
    /// Rows a search showed, number and text, of the file whose identity on disk was `version`, and `before`: what
    /// earlier responses' searches had shown at those numbers, which this showing replaced.
    Searched { rows: Vec<(u64, String)>, version: Option<FileVersion>, before: Vec<(u64, Searched)> },
}

/// The memory one call's notes may hold in all; past it the session noted longest ago gives its notes up.
const MAX_NOTED_BYTES: usize = MAX_SEARCHED_BYTES;

impl Noted {
    fn bytes(&self) -> usize {
        let rows = match &self.rows {
            NotedRows::View { tag, shown } => tag.capacity() + shown.bytes(),
            NotedRows::Searched { rows, before, .. } => {
                rows.iter().map(|(_, text)| searched_cost(text)).sum::<usize>() + before.iter().map(|(_, row)| searched_cost(&row.text)).sum::<usize>()
            }
        };
        size_of::<Self>() + self.scope.capacity() + self.call.capacity() + self.path.capacity() + rows
    }
}

/// Notes what `call` of `response` showed `scope`; the calls of the session's earlier responses are past being cut short.
/// Past [`MAX_NOTED_BYTES`] the oldest notes go, another session's before this response's own, and with them the rows
/// they are notes of: a result that can no longer be taken back is not kept as delivered.
fn note(inner: &mut Inner, scope: &str, response: u64, call: &str, path: &str, rows: NotedRows) {
    inner.noted.retain(|noted| noted.scope != scope || noted.response >= response);
    inner.noted.push(Noted { scope: scope.to_owned(), response, call: call.to_owned(), path: path.to_owned(), rows });
    while inner.noted.iter().map(Noted::bytes).sum::<usize>() > MAX_NOTED_BYTES {
        let earlier = &inner.noted[..inner.noted.len() - 1];
        let Some(oldest) = earlier.iter().find(|noted| noted.scope != scope).or_else(|| earlier.first()) else { break };
        let (theirs, of, by) = (oldest.scope.clone(), oldest.response, oldest.call.clone());
        take_back(inner, &theirs, of, (theirs == scope).then_some(std::slice::from_ref(&by)));
    }
}

/// Takes back what `calls` of `scope`'s model response `response` showed (`None`: all its calls); what the response's
/// other calls showed stays.
fn take_back(inner: &mut Inner, scope: &str, response: u64, calls: Option<&[String]>) {
    let of_response = |noted: &Noted| noted.scope == scope && noted.response == response;
    let (cut, kept): (Vec<Noted>, Vec<Noted>) =
        std::mem::take(&mut inner.noted).into_iter().partition(|noted| of_response(noted) && calls.is_none_or(|calls| calls.contains(&noted.call)));
    if cut.is_empty() {
        inner.noted = kept;
        return;
    }
    for gone in &cut {
        let whole = kept.iter().filter(|noted| of_response(noted) && noted.path == gone.path);
        let key = (scope.to_owned(), gone.path.clone());
        match &gone.rows {
            NotedRows::View { tag, shown: theirs } => {
                let rest = whole
                    .filter_map(|noted| match &noted.rows {
                        NotedRows::View { tag: other, shown } if other == tag => Some(shown.clone()),
                        _ => None,
                    })
                    .fold(Shown::default(), Shown::union);
                // The rows are no longer rows the view shows, under its tag or without, unless another delivery showed them.
                let taken = |shown: &Shown, earlier: &Shown| shown.clone().minus(&theirs.clone().minus(&rest.clone().union(earlier.clone())));
                if let Some(file) = inner.files.get_mut(&key) {
                    for view in file.views.iter_mut().filter(|view| view.tag == *tag && view.delivered.last == Some(response)) {
                        view.delivered.latest = rest.clone();
                        view.shown = taken(&view.shown, &view.delivered.earlier);
                    }
                }
                for retired in inner.retired.iter_mut().filter(|r| r.of(scope, &gone.path) && tag_of(&r.key) == *tag && r.delivered.last == Some(response)) {
                    retired.delivered.latest = rest.clone();
                    retired.shown = taken(&retired.shown, &retired.delivered.earlier);
                }
            }
            NotedRows::Searched { rows, before, .. } => {
                let Some(file) = inner.searched.get_mut(&key) else { continue };
                let taken: Vec<u64> = rows.iter().map(|(n, _)| *n).filter(|n| file.rows.get(n).is_some_and(|row| row.response == response)).collect();
                for n in &taken {
                    file.rows.remove(n);
                }
                for noted in whole {
                    let NotedRows::Searched { rows: theirs, version, .. } = &noted.rows else { continue };
                    for (n, text) in theirs.iter().filter(|(n, _)| taken.contains(n)) {
                        file.rows.entry(*n).or_insert_with(|| Searched { text: text.clone(), response, version: *version });
                    }
                }
                // What an earlier response's search showed at a number stands again once this one's showing is gone.
                for (n, earlier) in before.iter().filter(|(n, _)| taken.contains(n)) {
                    file.rows.entry(*n).or_insert_with(|| earlier.clone());
                }
                if file.rows.is_empty() {
                    inner.searched.remove(&key);
                }
            }
        }
    }
    inner.noted = kept;
    inner.bytes = inner.files.values().map(FileViews::bytes).sum();
    inner.retired_bytes = inner.retired.iter().map(Retired::bytes).sum();
    inner.searched_bytes = inner.searched.values().flat_map(|file| file.rows.values()).map(|row| searched_cost(&row.text)).sum();
}

/// The rows searches showed `scope` of `path` before model response `now` (`None`: every row): each number's newest
/// such showing, a number that response searched again counting as the earlier search showed it.
fn searched_before<'a>(inner: &'a Inner, scope: &str, path: &str, now: Option<u64>) -> Vec<(u64, &'a Searched)> {
    let rows = inner.searched.get(&(scope.to_owned(), path.to_owned())).into_iter().flat_map(|file| &file.rows).map(|(&n, row)| (n, row));
    let Some(now) = now else { return rows.collect() };
    let again = inner.noted.iter().filter(|noted| noted.scope == scope && noted.response == now && noted.path == path).flat_map(|noted| match &noted.rows {
        NotedRows::Searched { before, .. } => before.as_slice(),
        NotedRows::View { .. } => &[],
    });
    rows.filter(|(_, row)| row.response < now).chain(again.map(|(n, row)| (*n, row))).collect()
}

/// The runs of `wanted` (1-based, inclusive) whose text stands more than once in `cur`.
fn repeated_runs(cur: &Lines, wanted: &[(u64, u64)]) -> Vec<(u64, u64)> {
    wanted
        .iter()
        .copied()
        .filter(|&(a, b)| {
            let (first, last) = (a as usize, b as usize);
            first >= 1 && first <= last && last <= cur.len() && copies(cur, first - 1..last, cur).nth(1).is_some()
        })
        .collect()
}

/// A row a search showed: its text as shown, the model response whose call it answered, and the identity on disk of the
/// file it is known to be a row of.
#[derive(Clone)]
struct Searched {
    text: String,
    response: u64,
    version: Option<FileVersion>,
}

/// The rows searches showed of one file, by line number: each number's newest showing.
#[derive(Default)]
struct SearchedRows {
    rows: BTreeMap<u64, Searched>,
    touched: u64,
}

fn searched_cost(text: &str) -> usize {
    text.len() + size_of::<(u64, Searched)>()
}

struct FileViews {
    /// Newest first.
    views: Vec<View>,
    touched: u64,
    /// The edits this session made of the file, oldest first: the newest [`STEPS_PER_FILE`], each of at most
    /// [`MAX_STEP_RUNS`] runs, kept while a view of the file is.
    steps: Vec<Step>,
    showings: Showings,
}

impl FileViews {
    fn bytes(&self) -> usize {
        self.views.iter().map(View::bytes).sum()
    }
}

/// The results that showed a file as it was when a result last showed it, and the rows of it reads left out since.
#[derive(Default)]
struct Showings {
    raw: Hash,
    results: Vec<Showing>,
    /// Runs of rows left out and not given since, each with the model response whose read left it out.
    left_out: Vec<(u64, (u64, u64))>,
}

impl Showings {
    fn note(&mut self, raw: Hash, tag: &str, read: bool) {
        if self.raw != raw {
            *self = Self { raw, ..Self::default() };
        }
        if !self.results.iter().any(|showing| showing.tag == tag) {
            self.results.push(Showing { tag: tag.to_owned(), read });
        }
    }
}

const STEPS_PER_FILE: usize = 16;
const MAX_STEP_RUNS: usize = 256;

/// One edit this session made of a file: the hashes of its lines before and after, and where the lines it kept went, as
/// runs (index before, index after, length) in order. An edit that kept more than [`MAX_STEP_RUNS`] runs is held as
/// one that kept no line.
struct Step {
    from: Hash,
    to: Hash,
    runs: Vec<(usize, usize, usize)>,
}

impl Step {
    fn of(from: Hash, to: Hash, map: &[Option<usize>]) -> Self {
        let mut runs: Vec<(usize, usize, usize)> = Vec::new();
        for (old, new) in map.iter().enumerate().filter_map(|(old, new)| new.map(|new| (old, new))) {
            let count = runs.len();
            match runs.last_mut() {
                Some((a, b, len)) if *a + *len == old && *b + *len == new => *len += 1,
                _ if count == MAX_STEP_RUNS => return Self { from, to, runs: Vec::new() },
                _ => runs.push((old, new, 1)),
            }
        }
        Self { from, to, runs }
    }

    /// Where the line at index `old` before the edit stands after it.
    fn at(&self, old: usize) -> Option<usize> {
        let k = self.runs.partition_point(|&(a, _, _)| a <= old).checked_sub(1)?;
        let (a, b, len) = self.runs[k];
        (old < a + len).then(|| b + (old - a))
    }
}

/// Where each of the `len` lines of the text hashing to `from` stands in the text hashing to `to`, as `steps` made the
/// one of the other. `steps` (oldest first) are each made of the text the one before made, so they lead to `to` only if
/// the last made it; a file is its text, so they are followed from the last time the file was `from`. `None`: these
/// edits do not lead from the one to the other.
fn trace(steps: &[Step], from: &Hash, to: &Hash, len: usize) -> Option<Vec<Option<usize>>> {
    if steps.last()?.to != *to {
        return None;
    }
    let first = steps.iter().rposition(|step| step.from == *from)?;
    Some((0..len).map(|line| steps[first..].iter().try_fold(line, |line, step| step.at(line))).collect())
}

/// A view without its text. A graph body arrives with the hash of the indexed bytes but not the normalized file.
struct Retired {
    scope: String,
    path: String,
    key: Hash,
    digest: Option<Hash>,
    raw: Hash,
    shown: Shown,
    read: bool,
    delivered: Delivered,
}

impl Retired {
    fn of(&self, scope: &str, path: &str) -> bool {
        self.scope == scope && self.path == path
    }

    fn bytes(&self) -> usize {
        size_of::<Self>() + self.scope.capacity() + self.path.capacity() + self.shown.bytes() + self.delivered.bytes()
    }

    /// The view it was, its text `lines` again.
    fn view(&self, lines: &Arc<Lines>, digest: Hash) -> View {
        View {
            tag: tag_of(&self.key),
            key: self.key,
            digest,
            raw: self.raw,
            lines: Arc::clone(lines),
            shown: self.shown.clone(),
            read: self.read,
            delivered: self.delivered.clone(),
            changed: false,
        }
    }
}

/// The view a call's tag names.
pub(super) enum Found {
    Held(Box<View>),
    /// The view was evicted and the file is no longer the text it showed.
    Changed,
    Unknown,
}

/// The views each session holds, per file; off until the line-edit setting turns it on.
pub struct ViewStore {
    enabled: AtomicBool,
    inner: Mutex<Inner>,
    /// The memory all views together may hold.
    budget: usize,
}

impl Default for ViewStore {
    fn default() -> Self {
        Self { enabled: AtomicBool::default(), inner: Mutex::default(), budget: MAX_TOTAL_BYTES }
    }
}

impl ViewStore {
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Notes that `shown` of `lines`, the text of `path` read from bytes hashing to `raw` ([`digest_bytes`]), reached
    /// `scope` through `source`; returns the view's tag, or `None` when the view is not kept: it does not fit the store's
    /// budget, or another view of the file, held or evicted, has its tag. A read's rows join the read view of the same
    /// text and bytes; a result's rows make a view of their own, under a tag no other result prints.
    pub(super) fn record(&self, scope: &str, path: &str, lines: Arc<Lines>, raw: Hash, shown: &Shown, source: Source) -> Option<String> {
        let digest = digest_of(&lines);
        let key = (scope.to_owned(), path.to_owned());
        let mut inner = self.lock();
        // The file seen as a text the session's last edit did not make was changed by another writer since: those edits
        // say nothing of the file from here on.
        if let Some(file) = inner.files.get_mut(&key)
            && file.steps.last().is_some_and(|last| last.to != digest)
        {
            file.steps.clear();
        }
        // A read shows a number's line as it is: an earlier search's other text at that number is no longer a row shown.
        if let Source::Read(Some(response)) = source
            && let Some(file) = inner.searched.get_mut(&key)
        {
            let mut freed = 0;
            file.rows.retain(|&n, row| {
                let line = lines.get((n as usize).wrapping_sub(1));
                let keep = row.response > response || !covers(&shown.seen, n, n) || line.is_some_and(|line| row.text == line || clip_line(line) == row.text);
                if !keep {
                    freed += searched_cost(&row.text);
                }
                keep
            });
            inner.searched_bytes = inner.searched_bytes.saturating_sub(freed);
            if inner.searched.get(&key).is_some_and(|file| file.rows.is_empty()) {
                inner.searched.remove(&key);
            }
        }
        let id = match source {
            Source::Read(_) => digest,
            Source::Result => {
                inner.results += 1;
                salted(&digest, inner.results)
            }
        };
        let tag = tag_of(&id);
        let held = inner.files.get(&key).and_then(|file| file.views.iter().position(|v| v.tag == tag));
        if let Some(at) = held
            && inner.files[&key].views[at].key != id
        {
            return None;
        }
        if inner.retired.iter().any(|r| r.of(scope, path) && r.key != id && tag_of(&r.key) == tag) {
            return None;
        }
        let held = held.map(|at| inner.files.get_mut(&key).map(|file| file.views.remove(at)).expect("held view"));
        let before = held.as_ref().map_or(0, View::bytes);
        // What a view showed of other bytes stays with them: a text read from these keeps only rows shown of these.
        let (mut view, revived) = match held {
            Some(view) if view.raw == raw => (view, None),
            _ => (
                View::new(id, digest, raw, lines, matches!(source, Source::Read(_))),
                inner.retired.iter().position(|r| r.of(scope, path) && r.key == id && r.raw == raw),
            ),
        };
        if let Some(at) = revived {
            let old = &inner.retired[at];
            view.shown = std::mem::take(&mut view.shown).union(old.shown.clone());
            view.delivered.join(&old.delivered);
        }
        view.add(shown, source);
        // A view larger than the whole budget is not kept, nor named.
        if view.bytes() > self.budget {
            inner.bytes = inner.bytes.saturating_sub(before);
            inner.files.retain(|_, file| !file.views.is_empty());
            return None;
        }
        if let Some(gone) = revived.and_then(|at| inner.retired.remove(at)) {
            inner.retired_bytes = inner.retired_bytes.saturating_sub(gone.bytes());
        }
        inner.clock += 1;
        let clock = inner.clock;
        let file =
            inner.files.entry(key.clone()).or_insert_with(|| FileViews { views: Vec::new(), touched: clock, steps: Vec::new(), showings: Showings::default() });
        file.showings.note(raw, &tag, matches!(source, Source::Read(_)));
        file.touched = clock;
        let added = view.bytes();
        file.views.insert(0, view);
        let dropped: Vec<View> = file.views.drain(VIEWS_PER_FILE.min(file.views.len())..).collect();
        inner.bytes = inner.bytes.saturating_sub(before + dropped.iter().map(View::bytes).sum::<usize>()) + added;
        for view in dropped {
            retire(&mut inner, &key, view);
        }
        evict(&mut inner, &key, self.budget);
        inner.files.get(&key).and_then(|file| file.views.first()).is_some_and(|view| view.tag == tag).then_some(tag)
    }

    /// The view `tag` of `path` that `scope` holds.
    pub(super) fn find(&self, scope: &str, path: &str, tag: &str) -> Option<View> {
        let mut inner = self.lock();
        inner.clock += 1;
        let clock = inner.clock;
        let file = inner.files.get_mut(&(scope.to_owned(), path.to_owned()))?;
        file.touched = clock;
        file.views.iter().find(|v| v.tag == tag).cloned()
    }

    /// Notes that the result naming view `tag` of `path` reached `scope` whole, answering `call` of model response
    /// `response`, and printed the rows `shown`.
    pub(super) fn deliver(&self, scope: &str, path: &str, tag: &str, shown: &Shown, response: u64, call: &str) {
        let mut inner = self.lock();
        let Some(view) = inner.files.get_mut(&(scope.to_owned(), path.to_owned())).and_then(|file| file.views.iter_mut().find(|v| v.tag == tag)) else {
            return;
        };
        let before = view.bytes();
        view.delivered.add(shown, response);
        let after = view.bytes();
        inner.bytes = inner.bytes.saturating_sub(before) + after;
        note(&mut inner, scope, response, call, path, NotedRows::View { tag: tag.to_owned(), shown: shown.clone() });
    }

    /// Notes that the rows `shown`, recorded as delivered through view `tag` of `path` by model response `response`, are
    /// those of `call`'s result.
    pub(super) fn note_delivery(&self, scope: &str, path: &str, tag: &str, shown: &Shown, response: u64, call: &str) {
        note(&mut self.lock(), scope, response, call, path, NotedRows::View { tag: tag.to_owned(), shown: shown.clone() });
    }

    /// Notes that an edit by `scope` made the text `new` of `path` out of `old`, keeping the lines `map` names (line index
    /// before to index after). Edits noted before of a file that was not `old` when they ended say nothing of it now.
    pub(super) fn record_step(&self, scope: &str, path: &str, old: &Lines, new: &Lines, map: &[Option<usize>]) {
        let step = Step::of(digest_of(old), digest_of(new), map);
        let mut inner = self.lock();
        let Some(file) = inner.files.get_mut(&(scope.to_owned(), path.to_owned())) else { return };
        if file.steps.last().is_some_and(|last| last.to != step.from) {
            file.steps.clear();
        }
        file.steps.push(step);
        let extra = file.steps.len().saturating_sub(STEPS_PER_FILE);
        file.steps.drain(..extra);
    }

    /// The results that showed `scope` the file at `path` as the bytes hashing to `raw`, when no result showed it as
    /// other bytes since, and the rows a response before `now` left out of its answer and none gave again.
    pub(super) fn showings(&self, scope: &str, path: &str, raw: &Hash, now: u64) -> (Vec<Showing>, Vec<(u64, u64)>) {
        let inner = self.lock();
        let file = inner.files.get(&(scope.to_owned(), path.to_owned())).filter(|file| file.showings.raw == *raw);
        file.map(|file| {
            let asked = file.showings.left_out.iter().filter(|(response, _)| *response < now).map(|(_, run)| *run).collect();
            (file.showings.results.clone(), asked)
        })
        .unwrap_or_default()
    }

    /// Notes that a read of model response `now` gave the rows `shown` of `path` but for the runs `left_out`.
    pub(super) fn note_left_out(&self, scope: &str, path: &str, shown: &Shown, left_out: &[(u64, u64)], now: u64) {
        let mut inner = self.lock();
        let Some(file) = inner.files.get_mut(&(scope.to_owned(), path.to_owned())) else { return };
        let runs = |runs: &[(u64, u64)]| Shown { seen: runs.to_vec(), whole: Vec::new() };
        let given = runs(&shown.seen).minus(&runs(left_out));
        let owed = std::mem::take(&mut file.showings.left_out);
        file.showings.left_out =
            owed.into_iter().flat_map(|(response, run)| runs(&[run]).minus(&given).seen.into_iter().map(move |run| (response, run))).collect();
        file.showings.left_out.extend(left_out.iter().map(|&run| (now, run)));
    }

    /// After `scope`'s context was compacted: no row a result showed before is one a read leaves out.
    pub(super) fn forget_showings(&self, scope: &str) {
        for (_, file) in self.lock().files.iter_mut().filter(|((of, _), _)| of == scope) {
            file.showings = Showings::default();
        }
    }

    /// After `scope` wrote `path` whole: no line of the text before is a line of it, whatever edits made that text.
    pub(super) fn forget_steps(&self, scope: &str, path: &str) {
        if let Some(file) = self.lock().files.get_mut(&(scope.to_owned(), path.to_owned())) {
            file.steps.clear();
        }
    }

    /// Where each line of `view` stands in `cur`, the text of `path` now, as far as `scope` knows it: at its own index
    /// while the text is the view's, else where this session's own edits since left it. `None`: the file was changed in
    /// a way those edits do not account for.
    pub(super) fn via(&self, scope: &str, path: &str, view: &View, cur: &Lines) -> Option<Vec<Option<usize>>> {
        if view.lines.as_ref() == cur {
            return Some((0..cur.len()).map(Some).collect());
        }
        let inner = self.lock();
        let file = inner.files.get(&(scope.to_owned(), path.to_owned()))?;
        trace(&file.steps, &view.digest, &digest_of(cur), view.lines.len())
    }

    /// After an edit of `path` replaced the text `old` and made view `tag`: the rows results delivered to `scope` through
    /// views of `old`, held or evicted, are rows of the new view where `map` (line index before to index after) leaves
    /// the line at its number. Those of responses before `now` stay delivered whatever becomes of the edit's result;
    /// those of `now` itself stay the rows of the calls that showed them, taken back with them.
    pub(super) fn carry(&self, scope: &str, path: &str, old: &Lines, tag: &str, map: &[Option<usize>], now: u64) {
        let digest = digest_of(old);
        let key = (scope.to_owned(), path.to_owned());
        let mut inner = self.lock();
        let held = inner.files.get(&key).into_iter().flat_map(|file| &file.views).filter(|view| view.digest == digest && view.tag != tag);
        let evicted = inner.retired.iter().filter(|r| r.of(scope, path) && r.digest == Some(digest));
        let sources: Vec<(String, Shown)> =
            held.map(|view| (view.tag.clone(), view.delivered.before(now))).chain(evicted.map(|r| (tag_of(&r.key), r.delivered.before(now)))).collect();
        let earlier = sources.iter().map(|(_, shown)| shown.clone()).fold(Shown::default(), Shown::union).carried(map);
        let own: Vec<(String, Shown)> = inner
            .noted
            .iter()
            .filter(|noted| noted.scope == scope && noted.response == now && noted.path == path)
            .filter_map(|noted| match &noted.rows {
                NotedRows::View { tag: theirs, shown } if sources.iter().any(|(source, _)| source == theirs) => Some((noted.call.clone(), shown.carried(map))),
                _ => None,
            })
            .filter(|(_, shown)| !shown.seen.is_empty())
            .collect();
        let Some(view) = inner.files.get_mut(&key).and_then(|file| file.views.iter_mut().find(|v| v.tag == tag)) else { return };
        let before = view.bytes();
        view.shown = std::mem::take(&mut view.shown).union(earlier.clone());
        view.delivered.earlier = std::mem::take(&mut view.delivered.earlier).union(earlier);
        for (_, shown) in &own {
            view.add(shown, Source::Read(Some(now)));
        }
        let after = view.bytes();
        inner.bytes = inner.bytes.saturating_sub(before) + after;
        for (call, shown) in own {
            note(&mut inner, scope, now, &call, path, NotedRows::View { tag: tag.to_owned(), shown });
        }
    }

    /// The view `tag` of `path` that `scope` holds, or one it evicted that was taken from `raw`, the hash of the file's bytes
    /// now, whose text is `cur`.
    pub(super) fn lookup(&self, scope: &str, path: &str, tag: &str, cur: &Arc<Lines>, raw: Hash) -> Found {
        if let Some(view) = self.find(scope, path, tag) {
            return Found::Held(Box::new(view));
        }
        let digest = digest_of(cur);
        let inner = self.lock();
        let mut named = inner.retired.iter().filter(|r| r.of(scope, path) && tag_of(&r.key) == tag).peekable();
        if named.peek().is_none() {
            return Found::Unknown;
        }
        match named.find(|r| r.raw == raw && r.digest.is_none_or(|d| d == digest)) {
            Some(r) => Found::Held(Box::new(r.view(cur, digest))),
            None => Found::Changed,
        }
    }

    /// The newest view of `path` that `scope` holds.
    pub(super) fn latest(&self, scope: &str, path: &str) -> Option<View> {
        self.lock().files.get(&(scope.to_owned(), path.to_owned())).and_then(|f| f.views.first().cloned())
    }

    /// The newest view of `path` that `scope` holds from a read.
    pub(super) fn latest_read(&self, scope: &str, path: &str) -> Option<View> {
        self.lock().files.get(&(scope.to_owned(), path.to_owned())).and_then(|f| f.views.iter().find(|view| view.is_read()).cloned())
    }

    /// The newest read view of `path` that `scope` holds or evicted: `Ok` while the file is the bytes it was taken from
    /// (`raw`, its text `cur`), else `Err` with its tag. Views of results recorded after it do not hide it.
    pub(super) fn newest_read(&self, scope: &str, path: &str, cur: &Arc<Lines>, raw: Hash) -> Option<Result<View, String>> {
        if let Some(view) = self.latest_read(scope, path) {
            return Some(if view.is_of(&raw) { Ok(view) } else { Err(view.tag) });
        }
        let inner = self.lock();
        let r = inner.retired.iter().rev().find(|r| r.of(scope, path) && r.read)?;
        Some(if r.raw == raw { Ok(r.view(cur, r.digest.expect("read views have a normalized digest"))) } else { Err(tag_of(&r.key)) })
    }

    /// Outside agents have no response numbers. Only a tag printed after the body can name the rows, and only
    /// against the exact file the graph verified.
    pub(crate) fn tag_graph_bodies<'a>(&self, ctx: &ToolContext, answer: &mut String, files: impl Iterator<Item = (&'a str, Hash, Vec<u64>)>, cap: usize) {
        let scope = ctx.thread_id.as_str();
        let mut headers = Vec::new();
        let mut pending = Vec::new();
        let mut inner = self.lock();
        for (path, raw, rows) in files {
            let Ok(abs) = super::common::resolve_path(&ctx.cwd, path) else { continue };
            let path = super::read_state::canonical_key(&super::common::fwd(abs.as_path()));
            inner.results += 1;
            let key = salted(&raw, inner.results);
            let tag = tag_of(&key);
            if inner.files.get(&(scope.to_owned(), path.clone())).is_some_and(|f| f.views.iter().any(|v| v.tag == tag))
                || inner.retired.iter().any(|r| r.of(scope, &path) && tag_of(&r.key) == tag)
            {
                continue;
            }
            let shown = Shown::of(rows.clone(), rows);
            headers.push(header(&super::common::display_path(abs.as_path(), &ctx.cwd), &tag));
            pending.push(Retired { scope: scope.to_owned(), path, key, raw, digest: None, shown, read: false, delivered: Delivered::default() });
        }
        if !headers.is_empty() {
            let tagged = tag_below(answer, &headers.join("\n"), "");
            if tagged.len() <= cap {
                for entry in pending {
                    keep_retired(&mut inner, entry);
                }
                *answer = tagged;
            }
        }
    }

    pub(crate) async fn note_search_rows(&self, ctx: &ToolContext, path: &str, rows: Vec<(u64, String)>, response: u64) {
        let Ok(abs) = super::common::resolve_path(&ctx.cwd, path) else { return };
        let key = super::read_state::canonical_key(&super::common::fwd(abs.as_path()));
        let version = ctx.files.stat(ctx.io.interactive, abs).await.ok().and_then(|stat| FileVersion::of(&stat));
        self.note_searched(ctx.thread_id.as_str(), &key, rows, version, response, ctx.call_id.as_str());
    }

    /// Notes that a search answering `call` of model response `response` showed `rows` (number, text as shown) of `path`,
    /// whose identity on disk was `version`, to `scope`. Past [`MAX_SEARCHED_BYTES`] the file searched longest ago loses
    /// its rows.
    fn note_searched(&self, scope: &str, path: &str, rows: Vec<(u64, String)>, version: Option<FileVersion>, response: u64, call: &str) {
        let key = (scope.to_owned(), path.to_owned());
        let mut inner = self.lock();
        inner.clock += 1;
        let clock = inner.clock;
        let mut delta = 0isize;
        let mut before = Vec::new();
        let file = inner.searched.entry(key.clone()).or_default();
        file.touched = clock;
        for (n, text) in rows.iter().cloned() {
            delta += searched_cost(&text) as isize;
            if let Some(old) = file.rows.insert(n, Searched { text, response, version }) {
                delta -= searched_cost(&old.text) as isize;
                if old.response < response {
                    before.push((n, old));
                }
            }
        }
        // A number this response's calls showed twice keeps what the first of them replaced.
        for noted in inner.noted.iter().filter(|noted| noted.scope == scope && noted.response == response && noted.path == path) {
            let NotedRows::Searched { before: theirs, .. } = &noted.rows else { continue };
            let more: Vec<(u64, Searched)> =
                theirs.iter().filter(|(n, _)| rows.iter().any(|(m, _)| m == n) && !before.iter().any(|(m, _)| m == n)).cloned().collect();
            before.extend(more);
        }
        inner.searched_bytes = inner.searched_bytes.saturating_add_signed(delta);
        note(&mut inner, scope, response, call, path, NotedRows::Searched { rows, version, before });
        while inner.searched_bytes > MAX_SEARCHED_BYTES {
            let victim = inner.searched.iter().filter(|(k, _)| **k != key).min_by_key(|(_, f)| f.touched).map_or_else(|| key.clone(), |(k, _)| k.clone());
            let Some(gone) = inner.searched.remove(&victim) else { break };
            inner.searched_bytes = inner.searched_bytes.saturating_sub(gone.rows.values().map(|row| searched_cost(&row.text)).sum());
        }
    }

    /// After an edit of `path` by `scope`, whose lines went where `map` says (index before to index after; empty for a
    /// file written whole): a row a search showed of the file as it was (`pre`) is a row of the file as written (`post`)
    /// where its line kept its number, and no row shown where it did not. So with what this response's calls noted of
    /// such rows.
    pub(super) fn keep_searched(&self, scope: &str, path: &str, map: &[Option<usize>], pre: Option<FileVersion>, post: Option<FileVersion>) {
        if pre.is_none() {
            return;
        }
        let kept = |n: u64| {
            let at = (n as usize).wrapping_sub(1);
            map.get(at).copied().flatten() == Some(at)
        };
        let key = (scope.to_owned(), path.to_owned());
        let mut inner = self.lock();
        for noted in inner.noted.iter_mut().filter(|noted| noted.scope == scope && noted.path == path) {
            let NotedRows::Searched { rows, version, before } = &mut noted.rows else { continue };
            if *version == pre {
                rows.retain(|(n, _)| kept(*n));
                *version = post;
            }
            before.retain_mut(|(n, row)| {
                if row.version != pre {
                    return true;
                }
                row.version = post;
                kept(*n)
            });
        }
        let Some(file) = inner.searched.get_mut(&key) else { return };
        let mut freed = 0;
        file.rows.retain(|&n, row| {
            if row.version != pre {
                return true;
            }
            if kept(n) {
                row.version = post;
            } else {
                freed += searched_cost(&row.text);
            }
            kept(n)
        });
        let empty = file.rows.is_empty();
        inner.searched_bytes = inner.searched_bytes.saturating_sub(freed);
        if empty {
            inner.searched.remove(&key);
        }
    }

    /// The view a call of model response `now` that names none takes its line numbers from: `cur`, the text of `path`
    /// now (its bytes hashing to `raw`, its identity on disk `version`), showing each number whose showings by earlier
    /// responses still stand there. A read's row stands while the line it showed is still that line; a search's row
    /// while the text it showed is still that line's (one this response searched again counts as the earlier search
    /// showed it); the rows edits' results printed while the file is the bytes they wrote. Where the newest read view
    /// is of other bytes, a number it showed as another line is taken from a search only when that search answered a
    /// later response than every row of the read, and a number a search showed as other text is no row shown. The same
    /// text at a number can be another occurrence of it, so a row of a read of other bytes stands only where this
    /// session's own edits left its line at its number or, after any other change, where [`locate`] places the run of
    /// `wanted` (the lines the call names) it is in at its numbers; a row of a search of a file changed since, only where
    /// its run stands once. `None`: no read view of the file is held and no other row stands.
    #[allow(clippy::too_many_arguments, reason = "the file as it is now and what the call names of it")]
    pub(super) fn unnamed(
        &self,
        scope: &str,
        path: &str,
        cur: &Arc<Lines>,
        raw: Hash,
        version: Option<FileVersion>,
        now: u64,
        wanted: &[(u64, u64)],
    ) -> Option<View> {
        let read = match self.newest_read(scope, path, cur, raw) {
            Some(Ok(view)) => Some(view),
            _ => self.latest_read(scope, path),
        };
        let changed = read.as_ref().is_some_and(|view| !view.is_of(&raw));
        let via = read.as_ref().filter(|_| changed).and_then(|view| self.via(scope, path, view, cur));
        let elsewhere = match &read {
            Some(view) if changed && via.is_none() => misplaced(&view.lines, cur, None, wanted),
            _ => Vec::new(),
        };
        let stands = |view: &View, n: u64| {
            let at = n as usize - 1;
            match &via {
                Some(via) => via.get(at).copied().flatten() == Some(at),
                None => !elsewhere.iter().any(|&(a, b)| a <= n && n <= b) && view.lines.get(at).is_some_and(|line| cur.get(at) == Some(line)),
            }
        };
        let (mut seen, mut whole, other, last) = match &read {
            Some(view) => {
                let shown = view.delivered.before(now);
                let numbers = |runs: &[(u64, u64)]| runs.iter().flat_map(|&(a, b)| a..=b).collect::<Vec<u64>>();
                let (seen, other): (Vec<u64>, Vec<u64>) = numbers(&shown.seen).into_iter().partition(|&n| stands(view, n));
                let whole = numbers(&shown.whole).into_iter().filter(|&n| stands(view, n)).collect::<Vec<u64>>();
                (seen, whole, other, view.delivered.last.unwrap_or(0))
            }
            None => (Vec::new(), Vec::new(), Vec::new(), 0),
        };
        let inner = self.lock();
        let key = (scope.to_owned(), path.to_owned());
        let rows = searched_before(&inner, scope, path, Some(now));
        // A search keeps no text of the file: once the file is no longer the one it searched, a run it showed is taken
        // only where that text stands once in the file, since elsewhere it can be another occurrence.
        let current = |row: &Searched| row.version.is_some() && row.version == version;
        let repeated = if rows.iter().any(|(_, row)| !current(row)) { repeated_runs(cur, wanted) } else { Vec::new() };
        for (n, row) in rows {
            let Some(line) = cur.get((n as usize).wrapping_sub(1)) else { continue };
            let exact = row.text == line;
            if !exact && clip_line(line) != row.text {
                if changed {
                    seen.retain(|&m| m != n);
                    whole.retain(|&m| m != n);
                }
                continue;
            }
            if other.contains(&n) && row.response <= last {
                continue;
            }
            if !current(row) && repeated.iter().any(|&(a, b)| a <= n && n <= b) {
                continue;
            }
            seen.push(n);
            if exact {
                whole.push(n);
            }
        }
        // What edits' results printed, whatever reads and refusals followed them, while the file is the bytes they wrote.
        for view in inner.files.get(&key).into_iter().flat_map(|file| &file.views).filter(|view| !view.read && view.is_of(&raw)) {
            let shown = view.delivered.before(now);
            seen.extend(shown.seen.iter().flat_map(|&(a, b)| a..=b));
            whole.extend(shown.whole.iter().flat_map(|&(a, b)| a..=b));
        }
        drop(inner);
        if read.is_none() && seen.is_empty() {
            return None;
        }
        seen.sort_unstable();
        seen.dedup();
        whole.sort_unstable();
        whole.dedup();
        let digest = digest_of(cur);
        let tag = read.as_ref().map_or_else(|| tag_of(&digest), |view| view.tag.clone());
        Some(View {
            tag,
            key: digest,
            digest,
            raw,
            lines: Arc::clone(cur),
            shown: Shown::of(seen, whole),
            read: true,
            delivered: Delivered::default(),
            changed,
        })
    }

    /// `view`, a view a call named, with the rows searches showed `scope` of `path` before model response `now` (every
    /// one for a caller that numbers no response) among `wanted`, the lines the call names. A search showed the file's
    /// line at a number, so its row is the view's only where the text shown is the line of `cur` (the file now, its bytes
    /// hashing to `raw`, its identity on disk `version`) at that number and the view's run it is in stands at its
    /// numbers; a search of a file changed since counts only where its run stands once.
    #[allow(clippy::too_many_arguments, reason = "the file as it is now and what the call names of it")]
    pub(super) fn with_searched(
        &self,
        scope: &str,
        path: &str,
        mut view: View,
        cur: &Lines,
        raw: Hash,
        version: Option<FileVersion>,
        now: Option<u64>,
        wanted: &[(u64, u64)],
    ) -> View {
        let moved = !view.is_of(&raw);
        // Placed before the store is locked, each run once: the runs that do not stand at their numbers, whose rows a
        // search's showing at those numbers is not.
        let elsewhere = if moved { misplaced(&view.lines, cur, self.via(scope, path, &view, cur).as_deref(), wanted) } else { Vec::new() };
        let inner = self.lock();
        let named = |n: u64| wanted.iter().any(|&(a, b)| a <= n && n <= b);
        let rows: Vec<(u64, &Searched)> = searched_before(&inner, scope, path, now).into_iter().filter(|&(n, _)| named(n)).collect();
        let current = |row: &Searched| row.version.is_some() && row.version == version;
        let repeated = if rows.iter().any(|(_, row)| !current(row)) { repeated_runs(cur, wanted) } else { Vec::new() };
        let (mut seen, mut whole) = (Vec::new(), Vec::new());
        for (n, row) in rows {
            let at = (n as usize).wrapping_sub(1);
            let (Some(line), Some(theirs)) = (cur.get(at), view.lines.get(at)) else { continue };
            let exact = row.text == line;
            if !exact && clip_line(line) != row.text {
                continue;
            }
            if theirs != line || elsewhere.iter().any(|&(a, b)| a <= n && n <= b) {
                continue;
            }
            if !current(row) && repeated.iter().any(|&(a, b)| a <= n && n <= b) {
                continue;
            }
            seen.push(n);
            if exact {
                whole.push(n);
            }
        }
        drop(inner);
        view.shown = std::mem::take(&mut view.shown).union(Shown::of(seen, whole));
        view
    }

    /// A deleted session keeps no views.
    pub fn forget_scope(&self, scope: &str) {
        let mut inner = self.lock();
        let gone: usize = inner.files.iter().filter(|((s, _), _)| s == scope).map(|(_, f)| f.bytes()).sum();
        inner.files.retain(|(s, _), _| s != scope);
        inner.bytes = inner.bytes.saturating_sub(gone);
        inner.retired.retain(|r| r.scope != scope);
        inner.retired_bytes = inner.retired.iter().map(Retired::bytes).sum();
        inner.searched.retain(|(s, _), _| s != scope);
        inner.searched_bytes = inner.searched.values().flat_map(|file| file.rows.values()).map(|row| searched_cost(&row.text)).sum();
        inner.noted.retain(|noted| noted.scope != scope);
    }

    /// The results of `calls`, calls of model response `response`, reached `scope` cut short or not at all: the rows they
    /// showed are not rows the model received. What the response's other calls showed stays.
    pub fn withhold(&self, scope: &str, response: u64, calls: &[String]) {
        take_back(&mut self.lock(), scope, response, Some(calls));
    }
}

/// Keeps what the evicted `view` of `key` showed; past [`MAX_RETIRED_BYTES`] the oldest kept go first.
fn retire(inner: &mut Inner, (scope, path): &(String, String), view: View) {
    let (mut shown, mut delivered) = (view.shown, view.delivered);
    if let Some(at) = inner.retired.iter().position(|r| r.of(scope, path) && r.key == view.key && r.raw == view.raw)
        && let Some(old) = inner.retired.remove(at)
    {
        inner.retired_bytes = inner.retired_bytes.saturating_sub(old.bytes());
        shown = old.shown.union(shown);
        delivered.join(&old.delivered);
    }
    shown.shrink();
    delivered.shrink();
    let entry =
        Retired { scope: scope.clone(), path: path.clone(), key: view.key, digest: Some(view.digest), raw: view.raw, shown, read: view.read, delivered };
    keep_retired(inner, entry);
}

fn keep_retired(inner: &mut Inner, entry: Retired) {
    let bytes = entry.bytes();
    if bytes > MAX_RETIRED_BYTES {
        return;
    }
    inner.retired.push_back(entry);
    inner.retired_bytes += bytes;
    while inner.retired_bytes > MAX_RETIRED_BYTES
        && let Some(old) = inner.retired.pop_front()
    {
        inner.retired_bytes = inner.retired_bytes.saturating_sub(old.bytes());
    }
}

/// Past the byte budget the least recently used file loses its oldest view; `keep` (the file just recorded) goes last,
/// its newest view the very last. A file with no view left is forgotten.
fn evict(inner: &mut Inner, keep: &(String, String), budget: usize) {
    while inner.bytes > budget {
        let victim = inner.files.iter().filter(|(k, _)| *k != keep).min_by_key(|(_, f)| f.touched).map(|(k, _)| k.clone()).unwrap_or_else(|| keep.clone());
        let Some(file) = inner.files.get_mut(&victim) else { return };
        let popped = file.views.pop();
        if file.views.is_empty() {
            inner.files.remove(&victim);
        }
        if let Some(view) = popped {
            inner.bytes = inner.bytes.saturating_sub(view.bytes());
            retire(inner, &victim, view);
        }
    }
}

/// A row of a rendered read body: its number and its text (`n\ttext`, or `n→text` before the model form).
pub(super) fn body_row(line: &str) -> Option<(u64, &str)> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = &line[digits..];
    let text = rest.strip_prefix('\t').or_else(|| rest.strip_prefix('→'))?;
    Some((line[..digits].parse().ok()?, text))
}

/// What a read body's rows showed of `lines`; `None` when it shows no row, or a row that is not the line it numbers (the
/// file changed after it was rendered).
pub(super) fn shown_by_rows(body: &str, lines: &Lines) -> Option<Shown> {
    let mut seen = Vec::new();
    let mut whole = Vec::new();
    for row in body.split('\n') {
        let Some((n, text)) = body_row(row) else { continue };
        let line = lines.get((n as usize).checked_sub(1)?)?;
        if text == line {
            whole.push(n);
        } else if clip_line(line) != text {
            return None;
        }
        seen.push(n);
    }
    if seen.is_empty() {
        return None;
    }
    seen.sort_unstable();
    whole.sort_unstable();
    Some(Shown::of(seen, whole))
}

/// The rows of `lines` around `spans` (1-based, inclusive; an empty span `(n, n - 1)` is the gap before line `n`), as
/// `n\ttext` with `...` between runs that do not touch, and what they show.
/// `whole` are runs shown unclipped; the other rows share what `cap` leaves of the output after them, as a read's rows
/// share its output, and a row past it is left out, not shown.
pub(super) fn rows_around(lines: &Lines, spans: &[(u64, u64)], whole: &[(u64, u64)], cap: usize) -> (String, Shown) {
    rows_of(lines, &around(lines.len() as u64, spans), whole, cap)
}

/// [`rows_around`] the lines an edit wrote, a run of more than `2 * WRITTEN_EDGE_ROWS + 1` of them shown as its first and
/// last `WRITTEN_EDGE_ROWS`.
pub(super) fn rows_written(lines: &Lines, spans: &[(u64, u64)]) -> (String, Shown) {
    let mut wanted = around(lines.len() as u64, spans);
    for &(a, b) in spans.iter().filter(|(a, b)| b + 1 > a + 2 * WRITTEN_EDGE_ROWS + 1) {
        let (cut_a, cut_b) = (a + WRITTEN_EDGE_ROWS, b - WRITTEN_EDGE_ROWS);
        wanted = wanted
            .into_iter()
            .flat_map(
                |(x, y)| {
                    if y < cut_a || x > cut_b { vec![(x, y)] } else { [(x, cut_a - 1), (cut_b + 1, y)].into_iter().filter(|(x, y)| x <= y).collect() }
                },
            )
            .collect();
    }
    rows_of(lines, &wanted, &[], usize::MAX)
}

/// `spans` with their context rows, merged, within `1..=last`.
fn around(last: u64, spans: &[(u64, u64)]) -> Vec<(u64, u64)> {
    if last == 0 {
        return Vec::new();
    }
    merge(spans.iter().map(|&(a, b)| (a.saturating_sub(CONTEXT_ROWS).max(1), (b.max(a.saturating_sub(1)) + CONTEXT_ROWS).min(last))).collect())
}

/// The rows of `wanted` (merged runs), with `...` between runs; a line in `whole` is never clipped, and the other rows
/// share what `cap` leaves after the `whole` ones.
fn rows_of(lines: &Lines, wanted: &[(u64, u64)], whole: &[(u64, u64)], cap: usize) -> (String, Shown) {
    let row_cost = |text: &str| text.len() + 16;
    let mut room = cap.saturating_sub(whole.iter().flat_map(|&(a, b)| a..=b).filter_map(|n| lines.get(n as usize - 1)).map(row_cost).sum());
    let mut out: Vec<String> = Vec::new();
    let mut whole_rows = Vec::new();
    let mut seen = Vec::new();
    let mut left_out = false;
    for n in wanted.iter().flat_map(|&(a, b)| a..=b) {
        let line = lines.get(n as usize - 1).expect("row within the view");
        let shown = if covers(whole, n, n) {
            line.to_owned()
        } else {
            let shown = clip_line(line);
            if row_cost(&shown) > room {
                left_out = true;
                continue;
            }
            room -= row_cost(&shown);
            shown
        };
        if seen.last().is_some_and(|last| last + 1 != n) {
            out.push("...".to_owned());
        }
        if shown == line {
            whole_rows.push(n);
        }
        out.push(format!("{n}\t{shown}"));
        seen.push(n);
    }
    if left_out {
        out.push("[rows left out here: past the output limit; read them to see them]".to_owned());
    }
    (out.join("\n"), Shown::of(seen, whole_rows))
}

/// Whole-file shown rows, for a text the caller wrote itself.
pub(super) fn all_shown(lines: &Lines) -> Shown {
    Shown::whole(lines.len())
}

/// `a` and `b` together.
pub(super) fn both(a: Shown, b: Shown) -> Shown {
    a.union(b)
}

/// Where a run of a view's lines stands in the current file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// At this 0-based index.
    At(usize),
    /// At this 0-based index, told from other copies of the text only by the lines right above and below it.
    Near(usize),
    /// The text is not in the file.
    Gone,
    /// One of this session's edits since the view changed or removed a line of the run.
    Edited,
    /// The file was changed in a way this session's edits do not account for, the text stands more than once in the
    /// view or in the file, and the lines beside it do not tell which copy it is: in the file at these 0-based indexes.
    Ambiguous(Vec<usize>),
}

impl Place {
    /// The 0-based index the run stands at.
    pub fn at(&self) -> Option<usize> {
        match self {
            Self::At(p) | Self::Near(p) => Some(*p),
            Self::Gone | Self::Edited | Self::Ambiguous(_) => None,
        }
    }
}

/// Matches of `view`'s `run` in `text` (Z-algorithm). The separator and concatenation are virtual.
fn copies(view: &Lines, run: Range<usize>, text: &Lines) -> impl Iterator<Item = usize> {
    let len = run.len();
    let n = len + 1 + text.len();
    let line = |i: usize| if i < len { view.get(run.start + i) } else { i.checked_sub(len + 1).and_then(|j| text.get(j)) };
    let mut z = vec![0; n];
    let (mut l, mut r) = (0, 0);
    for i in 1..n {
        if i < r {
            z[i] = z[i - l].min(r - i);
        }
        while i + z[i] < n && z[i] < len && line(z[i]) == line(i + z[i]) {
            z[i] += 1;
        }
        if i + z[i] > r {
            (l, r) = (i, i + z[i]);
        }
    }
    z.into_iter().skip(len + 1).enumerate().filter_map(move |(p, same)| (same >= len).then_some(p))
}

/// Where `view`'s lines `start..=end` (1-based) stand in `cur`. `via` is where each of the view's lines stands as the
/// session's own edits left it ([`ViewStore::via`]): the run stands where they left all of it, in order. Without it the
/// two texts are all there is to go by: the run stands where its text stands once in the view and once in the file, or
/// else where it does so together with the view's lines right above and below it (one of them, at an end of the view).
pub(super) fn locate(view: &Lines, cur: &Lines, via: Option<&[Option<usize>]>, start: usize, end: usize) -> Place {
    if end < start {
        return Place::Gone;
    }
    let run = start - 1..end;
    if let Some(via) = via {
        let to = |k: usize| via.get(start - 1 + k).copied().flatten();
        return match to(0) {
            Some(p) if run.clone().enumerate().all(|(k, i)| to(k) == Some(p + k) && cur.get(p + k) == view.get(i)) => Place::At(p),
            _ => Place::Edited,
        };
    }
    let here: Vec<_> = copies(view, run, cur).collect();
    if here.is_empty() {
        return Place::Gone;
    }
    if let &[p] = here.as_slice()
        && copies(view, start - 1..end, view).nth(1).is_none()
    {
        return Place::At(p);
    }
    let above = usize::from(start > 1);
    let window = start - 1 - above..(end + 1).min(view.len());
    let mut nearby = copies(view, window.clone(), cur);
    if window.len() > end + 1 - start
        && let Some(p) = nearby.next()
        && nearby.next().is_none()
        && copies(view, window, view).nth(1).is_none()
    {
        return Place::Near(p + above);
    }
    Place::Ambiguous(here)
}

/// The runs of `wanted` (1-based, inclusive) that [`locate`] does not place at their own numbers in `cur`.
fn misplaced(view: &Lines, cur: &Lines, via: Option<&[Option<usize>]>, wanted: &[(u64, u64)]) -> Vec<(u64, u64)> {
    wanted
        .iter()
        .copied()
        .filter(|&(a, b)| {
            let (first, last) = (a as usize, (b as usize).min(view.len()));
            first >= 1 && first <= last && locate(view, cur, via, first, last).at() != Some(first - 1)
        })
        .collect()
}
/// Where the vanished `view` lines `start..=end` would begin in `cur` (0-based), judged by the nearest neighbour that
/// [`locate`] places; `None` when none within reach is.
pub(super) fn estimate(view: &Lines, cur: &Lines, via: Option<&[Option<usize>]>, start: usize, end: usize) -> Option<usize> {
    for d in 1..=NEIGHBOUR_REACH as usize {
        if let Some(above) = start.checked_sub(d).filter(|n| *n >= 1)
            && let Some(p) = locate(view, cur, via, above, above).at()
        {
            return Some(p + d);
        }
        let below = end + d;
        if below <= view.len()
            && let Some(p) = locate(view, cur, via, below, below).at()
        {
            return Some((p + 1).saturating_sub(d + (end + 1 - start)));
        }
    }
    None
}

/// Index map from the lines of `old` to those of `new`, the text a string edit made of it by writing, for each of
/// `splices` (a byte range of `old` and the bytes written in its place, in order), other bytes: a line none of them
/// touched, break included, whose bytes still begin a line and are that line.
pub(super) fn splice_map(old: &Lines, new: &Lines, splices: &[(usize, usize, usize)]) -> Vec<Option<usize>> {
    let mut map = vec![None; old.len()];
    let (mut next, mut shift) = (0, 0isize);
    for (i, slot) in map.iter_mut().enumerate() {
        let (begin, end) = (old.starts[i] as usize, old.starts[i + 1] as usize);
        while let Some(&(a, b, written)) = splices.get(next).filter(|&&(_, b, _)| b <= begin) {
            shift += written as isize - (b - a) as isize;
            next += 1;
        }
        if splices.get(next).is_some_and(|&(a, _, _)| a < end) {
            continue;
        }
        let Some(at) = begin.checked_add_signed(shift) else { continue };
        if let Ok(j) = new.starts.binary_search_by_key(&at, |&pos| pos as usize)
            && new.get(j) == old.get(i)
        {
            *slot = Some(j);
        }
    }
    map
}

/// `first` then `second`.
pub(super) fn compose(first: &[Option<usize>], second: &[Option<usize>]) -> Vec<Option<usize>> {
    first.iter().map(|i| i.and_then(|i| second.get(i).copied().flatten())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Lines {
        text_lines(text)
    }

    fn record(store: &ViewStore, text: &str) -> Option<String> {
        let lines = Arc::new(super::text_lines(text));
        let shown = all_shown(&lines);
        store.record("s", "a.txt", lines, digest_bytes(text.as_bytes()), &shown, Source::Read(None))
    }

    #[test]
    fn a_tag_is_eight_hex_digits_of_the_normalized_text() {
        let store = ViewStore::default();
        let tag = record(&store, "a\r\nb\n").unwrap();
        assert!(is_tag(&tag), "{tag}");
        assert_eq!(Some(tag.clone()), record(&store, "\u{feff}a\nb"), "line ends, the BOM and a final break do not change the tag");
        assert_eq!(lines("\u{feff}가\r\n\n🌐\n\r"), lines("가\n\n🌐"), "the last empty row is not numbered");
        assert_ne!(Some(tag), record(&store, "a\nc\n"));
        assert_ne!(record(&store, ""), record(&store, "\n"), "an empty file and one blank line number differently");
        assert_eq!(parse_tag("[src/a.rs#ab12cd34]").as_deref(), Some("AB12CD34"));
        assert_eq!(parse_tag("#AB12CD34").as_deref(), Some("AB12CD34"));
        assert_eq!(parse_tag("[src/[id].tsx#AB12CD34]").as_deref(), Some("AB12CD34"));
        assert_eq!(parse_tag("AB12"), None);
    }

    #[test]
    fn a_tag_held_by_a_view_of_other_text_names_no_new_read() {
        let store = ViewStore::default();
        let tag = record(&store, "x\n").unwrap();
        let twin = tag_of(&digest_of(&lines("x\n")));
        assert_eq!(tag, twin);
        store.lock().files.values_mut().for_each(|file| file.views[0].key = digest_of(&lines("y\n")));
        assert_eq!(record(&store, "x\n"), None, "the held view of another text keeps the tag; the new read is not named");
        assert!(store.find("s", "a.txt", &tag).is_some_and(|view| *view.lines == lines("x\n")) && store.lock().files.values().all(|f| f.views.len() == 1));
    }

    #[test]
    fn views_given_up_leave_nothing_behind() {
        let store = ViewStore::default();
        for i in 0..100 {
            record(&store, &format!("text {i}\n"));
        }
        let inner = store.lock();
        let held: usize = inner.files.values().map(FileViews::bytes).sum();
        assert_eq!((inner.files.values().map(|f| f.views.len()).sum::<usize>(), inner.bytes), (VIEWS_PER_FILE, held));
        let retired: usize = inner.retired.iter().map(Retired::bytes).sum();
        assert_eq!((inner.retired.len(), inner.retired_bytes), (100 - VIEWS_PER_FILE, retired), "each evicted view leaves its rows, counted");
        drop(inner);
        store.forget_scope("s");
        let inner = store.lock();
        assert!(inner.files.is_empty() && inner.retired.is_empty() && inner.bytes == 0 && inner.retired_bytes == 0);
    }

    #[test]
    fn what_evicted_views_showed_stays_within_its_budget_oldest_going_first() {
        let store = ViewStore::default();
        let path = "p".repeat(10_000);
        for i in 0..200 {
            let lines = Arc::new(lines(&format!("text {i}\n")));
            store.record("s", &path, Arc::clone(&lines), digest_bytes(b""), &all_shown(&lines), Source::Read(None));
        }
        let inner = store.lock();
        assert!(inner.retired_bytes <= MAX_RETIRED_BYTES && inner.retired.len() < 200 - VIEWS_PER_FILE, "{}", inner.retired.len());
        assert_eq!(inner.retired.back().and_then(|r| r.digest), Some(digest_of(&lines("text 195\n"))), "the newest evicted is kept");
    }

    #[test]
    fn no_view_outgrows_the_budget_not_even_the_newest() {
        let empty_lines = "\n".repeat(10_000);
        let digest = digest_of(&lines(&empty_lines));
        let one = View::new(digest, digest, digest_bytes(empty_lines.as_bytes()), Arc::new(lines(&empty_lines)), true);
        assert!(one.bytes() >= empty_lines.len() + 10_000 * size_of::<u32>(), "every line's offset counts, also an empty line's");
        assert!(one.bytes() < 10_000 * size_of::<String>(), "the entire view fits in less than the old line slots alone");
        let store = ViewStore { budget: one.bytes() / 2, ..ViewStore::default() };
        assert_eq!(record(&store, &empty_lines), None, "a view that cannot fit is not kept and gets no tag");
        assert!(store.lock().bytes <= store.budget);
        let small = record(&store, "a\n").unwrap();
        assert!(store.find("s", "a.txt", &small).is_some());
    }

    #[test]
    fn a_line_is_whole_only_where_one_result_showed_it_whole_at_that_number() {
        let whole = Shown::of(vec![1, 2, 3], vec![1, 2, 3]);
        let clipped = Shown::of(vec![2, 3, 4], vec![2]);
        let shown = both(whole.clone(), clipped.clone());
        assert_eq!(shown, Shown::of(vec![1, 2, 3, 4], vec![1, 2, 3]));
        assert_eq!(both(clipped.clone(), whole.clone()), shown);
        let store = ViewStore::default();
        let text = Arc::new(lines("a\nb\nc\nd\n"));
        let tag = store.record("s", "a.txt", Arc::clone(&text), digest_bytes(b""), &whole, Source::Read(None)).unwrap();
        store.record("s", "a.txt", Arc::clone(&text), digest_bytes(b""), &clipped, Source::Read(None)).unwrap();
        let view = store.find("s", "a.txt", &tag).unwrap();
        assert_eq!((view.clipped_in(1, 3), view.clipped_in(4, 4), view.clipped_in(2, 4)), (None, Some(4), Some(4)));
        let moved = view.carried(&[Some(1), Some(2), Some(3), Some(4)]);
        assert_eq!(moved, Shown::default(), "a line that lands at another number was not shown at it");
        let kept = view.carried(&[Some(0), None, Some(2), Some(3)]);
        assert_eq!(kept, Shown::of(vec![1, 3, 4], vec![1, 3]));
    }

    #[test]
    fn a_path_with_brackets_has_a_header_its_own_test_knows() {
        assert!(is_view_header(&header("src/[id].tsx", "AB12CD34")));
        assert!(!is_view_header("[a.txt#ab12cd34]") && !is_view_header("[a.txt#AB12]") && !is_view_header("a.txt [ok]"));
    }

    #[test]
    fn text_that_repeats_is_placed_by_the_sessions_own_edits_or_not_at_all() {
        let view = lines("a\n}\nb\n}\nc\n");
        let cur = lines("x\na\n}\nb\n}\nc\n");
        assert_eq!(locate(&view, &cur, None, 2, 2), Place::Near(2), "the first closer stands between `a` and `b`");
        assert_eq!(locate(&view, &cur, None, 3, 3), Place::At(3), "`b` stands once in both");
        let twins = lines("a\n}\nb\na\n}\nb\n");
        assert_eq!(locate(&lines("a\n}\nb\n}\n"), &twins, None, 2, 2), Place::Ambiguous(vec![1, 4]), "so does another closer");
        assert_eq!(locate(&view, &lines("a\n}\nc\n"), None, 2, 2), Place::Ambiguous(vec![1]), "one closer left of two");
        assert_eq!(locate(&view, &lines("a\nb\n"), None, 2, 2), Place::Gone);
        let steps = [Step::of(digest_of(&view), digest_of(&cur), &[Some(1), Some(2), Some(3), Some(4), Some(5)]), {
            let after = lines("x\na\n}\nc\n");
            Step::of(digest_of(&cur), digest_of(&after), &[Some(0), Some(1), None, None, Some(2), Some(3)])
        }];
        let via = trace(&steps, &digest_of(&view), &steps[1].to, view.len()).expect("both edits are known");
        assert_eq!(via, [Some(1), None, None, Some(2), Some(3)]);
        let after = lines("x\na\n}\nc\n");
        assert_eq!(locate(&view, &after, Some(&via), 4, 4), Place::At(2), "the second closer is the one kept");
        assert_eq!(locate(&view, &after, Some(&via), 2, 2), Place::Edited, "the first was removed");
        assert_eq!(trace(&steps[1..], &digest_of(&view), &steps[1].to, view.len()), None, "the first edit is not known");
    }

    #[test]
    fn a_string_edits_map_keeps_only_lines_it_left_whole() {
        let (old, new) = ("A\nx\nB\nprefix-x\nC\nx\nD\n", "A\nx\nC\nx\nD\n");
        let map = splice_map(&lines(old), &lines(new), &[(2, 13, 0)]);
        assert_eq!(map, [Some(0), None, None, None, Some(2), Some(3), Some(4)], "the `x` now at line 2 was part of `prefix-x`");
        let joined = splice_map(&lines("a\nb\nc\n"), &lines("ab\nc\n"), &[(1, 2, 0)]);
        assert_eq!(joined, [None, None, Some(1)], "`b` no longer begins a line");
    }

    #[test]
    fn a_header_never_opens_like_a_failure() {
        assert_eq!(header("src/a.rs", "AB12CD34"), "[src/a.rs#AB12CD34]");
        assert_eq!(header("Errors.md", "AB12CD34"), "[./Errors.md#AB12CD34]");
    }

    #[test]
    fn a_tag_below_rows_ends_within_a_previews_head_or_before_its_tail() {
        let units = |text: &str| text.encode_utf16().count();
        let header = header("a.txt", "AB12CD34");
        let short = tag_below("Updated a.txt (1 edit)\n1\tx", &header, "");
        assert!(!short.contains(TAG_NOTE) && units(&short) <= PREVIEW_HEAD, "{short}");
        for above in ["Updated a.txt (1 edit)\n1\tx".to_owned(), format!("Updated a.txt (1 edit)\n1\t{}", "é".repeat(400))] {
            for below in ["", "Note: a short one."] {
                let out = tag_below(&above, &header, below);
                let end = out.find("AB12CD34").map(|at| units(&out[..at + 8])).unwrap();
                assert!(end <= PREVIEW_HEAD || units(&out) - end >= PREVIEW_TAIL, "{out}");
            }
        }
        assert!(units(TAG_NOTE) >= PREVIEW_TAIL);
    }

    #[test]
    fn a_reads_rows_serve_only_responses_after_the_one_that_delivered_them() {
        let store = ViewStore::default();
        let text = Arc::new(lines("a\nb\nc\n"));
        let read =
            |rows: Vec<u64>, response| store.record("s", "a.txt", Arc::clone(&text), digest_bytes(b""), &Shown::of(rows.clone(), rows), Source::Read(response));
        let tag = read(vec![1], Some(5)).unwrap();
        read(vec![2], Some(7));
        read(vec![3], None);
        let view = store.find("s", "a.txt", &tag).unwrap();
        assert!(view.shows(1, 3), "a named view keeps every row");
        let (now, next) = (view.delivered_before(7), view.delivered_before(8));
        assert!(now.shows(1, 1) && !now.shows(2, 2), "response 7's rows do not serve response 7");
        assert!(next.shows(1, 2) && !next.shows(3, 3), "nor do rows of a read in no numbered response");
    }

    #[test]
    fn each_results_view_has_a_tag_of_its_own_and_a_reads_view_keeps_only_read_rows() {
        let store = ViewStore::default();
        let text = Arc::new(lines("a\nb\nc\n"));
        let read = store.record("s", "a.txt", Arc::clone(&text), digest_bytes(b""), &Shown::of(vec![1], vec![1]), Source::Read(None)).unwrap();
        let one = store.record("s", "a.txt", Arc::clone(&text), digest_bytes(b""), &Shown::of(vec![3], vec![3]), Source::Result).unwrap();
        let two = store.record("s", "a.txt", Arc::clone(&text), digest_bytes(b""), &Shown::of(vec![3], vec![3]), Source::Result).unwrap();
        assert!(read != one && one != two && read == tag_of_lines(&text), "{read} {one} {two}");
        let held = store.find("s", "a.txt", &read).unwrap();
        assert!(held.is_read() && held.shows(1, 1) && !held.shows(3, 3));
        assert!(store.latest("s", "a.txt").is_some_and(|view| view.tag == two && !view.is_read()));
        assert_eq!(store.latest_read("s", "a.txt").map(|view| view.tag), Some(read));
    }
}
