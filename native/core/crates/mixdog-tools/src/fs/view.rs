//! Line views: a file's text as one `read` or `edit` result showed it, kept per session so that `edit` can name lines
//! by number. A read's view is named by a tag hashed from the whole normalized file: eight hex digits; the view of an
//! edit's result or refusal by a tag of its own, which only that result prints.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use sha2::Digest as _;

use super::read::clip_line;

/// A file larger than this gets no view.
pub(crate) const MAX_VIEW_FILE_BYTES: u64 = 4 * 1024 * 1024;
const VIEWS_PER_FILE: usize = 4;
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
/// The memory what evicted views showed may hold, all sessions together.
const MAX_RETIRED_BYTES: usize = 1024 * 1024;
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
const TAG_NOTE: &str = "Edit these rows by number by giving the view on the line above as view. A result that reached you cut short, as a preview, names no view to use, and a row it left out is in no view: read those rows before editing them by number.";

/// A file's lines as `read` numbers them: split at LF, a CR before it and a leading BOM dropped, no row after a final
/// break.
pub(super) fn text_lines(text: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned()).collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

pub(super) type Hash = [u8; 32];

/// The hash of a file's normalized lines; every line ends in a break, so no two line lists hash the same input.
fn digest_of(lines: &[String]) -> Hash {
    let mut hasher = sha2::Sha256::new();
    for line in lines {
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
pub(super) fn tag_of_lines(lines: &[String]) -> String {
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
    /// An edit's result or refusal, which prints the view's own tag below its rows.
    Result,
}

/// Which of a read view's rows reached the model by which response: `earlier` in responses before `last`, `latest` in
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
    line.strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .and_then(|l| l.rsplit_once('#'))
        .is_some_and(|(path, tag)| !path.is_empty() && !path.contains('\n') && is_tag(tag))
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
    pub lines: Arc<Vec<String>>,
    shown: Shown,
    /// A read's view; otherwise an edit's result or refusal showed its rows.
    read: bool,
    /// For a read's view, which responses delivered its rows.
    delivered: Delivered,
}

impl View {
    fn new(key: Hash, digest: Hash, raw: Hash, lines: Arc<Vec<String>>, read: bool) -> Self {
        Self { tag: tag_of(&key), key, digest, raw, lines, shown: Shown::default(), read, delivered: Delivered::default() }
    }

    /// Whether a read showed the view's rows; otherwise an edit's result or refusal did.
    pub fn is_read(&self) -> bool {
        self.read
    }

    /// The view with only the rows that responses before `response` delivered.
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

    /// The memory the view holds: its lines (each line's heap and its slot), its runs, itself.
    fn bytes(&self) -> usize {
        let lines = self.lines.capacity() * size_of::<String>() + self.lines.iter().map(String::capacity).sum::<usize>();
        lines + 2 * size_of::<usize>() + self.shown.bytes() + self.delivered.bytes() + self.tag.capacity() + size_of::<Self>()
    }

    /// What this view showed, carried onto another text through `map` (this view's line index to that text's): only a
    /// line that keeps its number, since a result showed it at that number.
    pub fn carried(&self, map: &[Option<usize>]) -> Shown {
        let stays = |n: &u64| map.get(*n as usize - 1).copied().flatten() == Some(*n as usize - 1);
        let kept = |runs: &[(u64, u64)]| runs.iter().flat_map(|&(a, b)| a..=b).filter(stays).collect::<Vec<u64>>();
        Shown::of(kept(&self.shown.seen), kept(&self.shown.whole))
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
}

struct FileViews {
    /// Newest first.
    views: Vec<View>,
    touched: u64,
}

impl FileViews {
    fn bytes(&self) -> usize {
        self.views.iter().map(View::bytes).sum()
    }
}

/// What the store keeps of a view it evicted: whose it was, the hashes of its tag, its text and the bytes it was taken
/// from, and the rows it showed, without the text.
struct Retired {
    scope: String,
    path: String,
    key: Hash,
    digest: Hash,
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
    fn view(&self, lines: &Arc<Vec<String>>) -> View {
        View {
            tag: tag_of(&self.key),
            key: self.key,
            digest: self.digest,
            raw: self.raw,
            lines: Arc::clone(lines),
            shown: self.shown.clone(),
            read: self.read,
            delivered: self.delivered.clone(),
        }
    }
}

/// The view a call's tag names.
pub(super) enum Found {
    Held(View),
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
    pub(super) fn record(&self, scope: &str, path: &str, lines: Arc<Vec<String>>, raw: Hash, shown: &Shown, source: Source) -> Option<String> {
        let digest = digest_of(&lines);
        let key = (scope.to_owned(), path.to_owned());
        let mut inner = self.lock();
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
        let file = inner.files.entry(key.clone()).or_insert_with(|| FileViews { views: Vec::new(), touched: clock });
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

    /// The view `tag` of `path` that `scope` holds, or one it evicted that was taken from `raw`, the hash of the file's bytes
    /// now, whose text is `cur`.
    pub(super) fn lookup(&self, scope: &str, path: &str, tag: &str, cur: &Arc<Vec<String>>, raw: Hash) -> Found {
        if let Some(view) = self.find(scope, path, tag) {
            return Found::Held(view);
        }
        let digest = digest_of(cur);
        let inner = self.lock();
        let mut named = inner.retired.iter().filter(|r| r.of(scope, path) && tag_of(&r.key) == tag).peekable();
        if named.peek().is_none() {
            return Found::Unknown;
        }
        match named.find(|r| r.raw == raw && r.digest == digest) {
            Some(r) => Found::Held(r.view(cur)),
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
    pub(super) fn newest_read(&self, scope: &str, path: &str, cur: &Arc<Vec<String>>, raw: Hash) -> Option<Result<View, String>> {
        if let Some(view) = self.latest_read(scope, path) {
            return Some(if view.is_of(&raw) { Ok(view) } else { Err(view.tag) });
        }
        let inner = self.lock();
        let r = inner.retired.iter().rev().find(|r| r.of(scope, path) && r.read)?;
        Some(if r.raw == raw { Ok(r.view(cur)) } else { Err(tag_of(&r.key)) })
    }

    /// A session that ends keeps no views.
    pub fn forget_scope(&self, scope: &str) {
        let mut inner = self.lock();
        let gone: usize = inner.files.iter().filter(|((s, _), _)| s == scope).map(|(_, f)| f.bytes()).sum();
        inner.files.retain(|(s, _), _| s != scope);
        inner.bytes = inner.bytes.saturating_sub(gone);
        inner.retired.retain(|r| r.scope != scope);
        inner.retired_bytes = inner.retired.iter().map(Retired::bytes).sum();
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
    let entry = Retired { scope: scope.clone(), path: path.clone(), key: view.key, digest: view.digest, raw: view.raw, shown, read: view.read, delivered };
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
fn body_row(line: &str) -> Option<(u64, &str)> {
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
pub(super) fn shown_by_rows(body: &str, lines: &[String]) -> Option<Shown> {
    let mut seen = Vec::new();
    let mut whole = Vec::new();
    for row in body.split('\n') {
        let Some((n, text)) = body_row(row) else { continue };
        let line = lines.get((n as usize).checked_sub(1)?)?;
        if text == line.as_str() {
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
pub(super) fn rows_around(lines: &[String], spans: &[(u64, u64)], whole: &[(u64, u64)], cap: usize) -> (String, Shown) {
    rows_of(lines, &around(lines.len() as u64, spans), whole, cap)
}

/// [`rows_around`] the lines an edit wrote, a run of more than `2 * WRITTEN_EDGE_ROWS + 1` of them shown as its first and
/// last `WRITTEN_EDGE_ROWS`.
pub(super) fn rows_written(lines: &[String], spans: &[(u64, u64)]) -> (String, Shown) {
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
fn rows_of(lines: &[String], wanted: &[(u64, u64)], whole: &[(u64, u64)], cap: usize) -> (String, Shown) {
    let row_cost = |text: &str| text.len() + 16;
    let mut room = cap.saturating_sub(whole.iter().flat_map(|&(a, b)| a..=b).filter_map(|n| lines.get(n as usize - 1)).map(|line| row_cost(line)).sum());
    let mut out: Vec<String> = Vec::new();
    let mut whole_rows = Vec::new();
    let mut seen = Vec::new();
    let mut left_out = false;
    for n in wanted.iter().flat_map(|&(a, b)| a..=b) {
        let line = &lines[n as usize - 1];
        let shown = if covers(whole, n, n) {
            line.clone()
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
        if shown == *line {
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
pub(super) fn all_shown(lines: &[String]) -> Shown {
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
    /// The text is not in the file.
    Gone,
    /// The text is in the file at these 0-based indexes and the view's lines around it do not tell which.
    Ambiguous(Vec<usize>),
}

/// For each index `i` of `text`, how many items from `text[i]` on equal `pattern`'s first ones (Z-algorithm, linear).
fn agree_from<T: PartialEq>(pattern: &[T], text: &[T]) -> Vec<usize> {
    let s: Vec<Option<&T>> = pattern.iter().map(Some).chain(std::iter::once(None)).chain(text.iter().map(Some)).collect();
    let n = s.len();
    let mut z = vec![0; n];
    let (mut l, mut r) = (0, 0);
    for i in 1..n {
        if i < r {
            z[i] = z[i - l].min(r - i);
        }
        while i + z[i] < n && s[z[i]].is_some() && s[z[i]] == s[i + z[i]] {
            z[i] += 1;
        }
        if i + z[i] > r {
            (l, r) = (i, i + z[i]);
        }
    }
    z.split_off(pattern.len() + 1)
}

/// The copies of `view`'s lines `start..=end` (1-based) in `lines` (0-based), each with how many lines right above and
/// right below it agree with the view's around the named ones.
fn copies_with_reach(view: &[String], lines: &[String], start: usize, end: usize) -> Vec<(usize, usize, usize)> {
    let m = end + 1 - start;
    let at = agree_from(&view[start - 1..end], lines);
    let below = agree_from(&view[end..], lines);
    let above_view: Vec<&String> = view[..start - 1].iter().rev().collect();
    let above = agree_from(&above_view, &lines.iter().rev().collect::<Vec<_>>());
    (0..lines.len()).filter(|&p| at[p] >= m).map(|p| (p, if p == 0 { 0 } else { above[lines.len() - p] }, below.get(p + m).copied().unwrap_or(0))).collect()
}

/// Where `view`'s lines `start..=end` (1-based) stand in `cur`. Three windows of the view around them are tried: grown
/// above only, below only, and on both sides one line at a time; each is the smallest such window that occurs once in
/// the view and exactly once in `cur`. The lines stand where every window found places them; none found, or two that
/// disagree, leave them ambiguous.
pub(super) fn locate(view: &[String], cur: &[String], start: usize, end: usize) -> Place {
    if end < start {
        return Place::Gone;
    }
    let found = copies_with_reach(view, cur, start, end);
    if found.is_empty() {
        return Place::Gone;
    }
    let others: Vec<(usize, usize, usize)> = copies_with_reach(view, view, start, end).into_iter().filter(|&(q, ..)| q != start - 1).collect();
    let (room_above, room_below) = (start - 1, view.len() - end);
    // How far a window grown one way holds a copy: lines above, lines below, or the step of growing both (a side at the
    // view's edge stops growing, so a copy agreeing with all of that side holds on it at every step).
    let ways: [&dyn Fn(usize, usize) -> usize; 3] = [&|up, _| up, &|_, down| down, &|up, down| {
        let limit = room_above.max(room_below);
        (if up >= room_above { limit } else { up }).min(if down >= room_below { limit } else { down })
    }];
    let mut places = Vec::new();
    for (way, reach) in ways.iter().enumerate() {
        // The smallest step at which the view's other copies are left out and one copy in `cur` is still held.
        let first = usize::from(way == 2).max(others.iter().map(|&(_, up, down)| reach(up, down) + 1).max().unwrap_or(0));
        let mut held: Vec<(usize, usize)> = found.iter().map(|&(p, up, down)| (reach(up, down), p)).collect();
        held.sort_unstable_by(|x, y| y.cmp(x));
        let step = first.max(held.get(1).map_or(0, |&(r, _)| r + 1));
        if held[0].0 >= step {
            places.push(held[0].1);
        }
    }
    match places.first() {
        Some(&p) if places.iter().all(|&q| q == p) => Place::At(p),
        _ => Place::Ambiguous(found.into_iter().map(|(p, ..)| p).collect()),
    }
}

/// Where the vanished `view` lines `start..=end` would begin in `cur` (0-based), judged by the nearest neighbour that
/// stands in `cur` exactly once; `None` when none within reach does.
pub(super) fn estimate(view: &[String], cur: &[String], start: usize, end: usize) -> Option<usize> {
    for d in 1..=NEIGHBOUR_REACH as usize {
        if let Some(above) = start.checked_sub(d).filter(|n| *n >= 1)
            && let Place::At(p) = locate(view, cur, above, above)
        {
            return Some(p + d);
        }
        let below = end + d;
        if below <= view.len()
            && let Place::At(p) = locate(view, cur, below, below)
        {
            return Some((p + 1).saturating_sub(d + (end + 1 - start)));
        }
    }
    None
}

/// Index map from `old` to `new` for the lines an edit between them left alone at both ends.
pub(super) fn ends_map(old: &[String], new: &[String]) -> Vec<Option<usize>> {
    let max = old.len().min(new.len());
    let prefix = (0..max).take_while(|&i| old[i] == new[i]).count();
    let suffix = (0..max - prefix).take_while(|&i| old[old.len() - 1 - i] == new[new.len() - 1 - i]).count();
    let mut map = vec![None; old.len()];
    for (i, slot) in map.iter_mut().enumerate().take(prefix) {
        *slot = Some(i);
    }
    for i in 0..suffix {
        map[old.len() - 1 - i] = Some(new.len() - 1 - i);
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

    fn lines(text: &str) -> Vec<String> {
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
        assert_eq!(inner.retired.back().map(|r| r.digest), Some(digest_of(&lines("text 195\n"))), "the newest evicted is kept");
    }

    #[test]
    fn no_view_outgrows_the_budget_not_even_the_newest() {
        let empty_lines = "\n".repeat(10_000);
        let digest = digest_of(&lines(&empty_lines));
        let one = View::new(digest, digest, digest_bytes(empty_lines.as_bytes()), Arc::new(lines(&empty_lines)), true);
        assert!(one.bytes() >= 10_000 * size_of::<String>(), "every line's slot counts, also an empty line's");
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
    fn text_that_repeats_is_placed_by_its_neighbours_or_not_at_all() {
        let view = lines("a\n}\nb\n}\nc\n");
        let cur = lines("x\na\n}\nb\n}\nc\n");
        assert_eq!(locate(&view, &cur, 2, 2), Place::At(2), "the first closer follows `a`");
        assert_eq!(locate(&view, &cur, 4, 4), Place::At(4), "the second follows `b`");
        let twins = lines("a\n}\na\n}\n");
        assert_eq!(locate(&lines("a\n}\n"), &twins, 2, 2), Place::Ambiguous(vec![1, 3]));
        assert_eq!(locate(&view, &lines("a\nb\n"), 2, 2), Place::Gone);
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
