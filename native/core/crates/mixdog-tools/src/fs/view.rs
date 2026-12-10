//! Line views: a file's text as one `read` or `edit` result showed it, kept per session so that `edit` can name lines
//! by number. A view is named by a tag hashed from the whole normalized file: eight hex digits.

use std::collections::BTreeSet;
use std::collections::HashMap;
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
/// Rows shown either side of a changed or refused range.
pub(super) const CONTEXT_ROWS: u64 = 2;
/// Rows an edit's result shows at each end of a longer run it wrote.
const WRITTEN_EDGE_ROWS: u64 = 20;
/// How far from a vanished range a neighbour is looked for to place it in the current file.
const NEIGHBOUR_REACH: u64 = 20;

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

type Hash = [u8; 32];

/// The hash of a file's normalized lines; every line ends in a break, so no two line lists hash the same input.
fn digest_of(lines: &[String]) -> Hash {
    let mut hasher = sha2::Sha256::new();
    for line in lines {
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize().into()
}

/// The tag of a text with hash `digest`: its first four bytes as upper-case hex.
fn tag_of(digest: &Hash) -> String {
    digest[..4].iter().map(|b| format!("{b:02X}")).collect()
}

/// The tag of the text `lines`.
pub(super) fn tag_of_lines(lines: &[String]) -> String {
    tag_of(&digest_of(lines))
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

/// What one result showed of a file: the line runs (1-based, inclusive) and the lines among them shown truncated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Shown {
    pub seen: Vec<(u64, u64)>,
    pub clipped: BTreeSet<u64>,
}

impl Shown {
    fn whole(len: usize) -> Self {
        Self { seen: if len == 0 { Vec::new() } else { vec![(1, len as u64)] }, clipped: BTreeSet::new() }
    }

    fn whole_at(&self, n: u64) -> bool {
        covers(&self.seen, n, n) && !self.clipped.contains(&n)
    }

    /// Both together; a line either showed whole stays whole.
    fn union(self, other: Self) -> Self {
        let clipped = self.clipped.iter().filter(|n| !other.whole_at(**n)).chain(other.clipped.iter().filter(|n| !self.whole_at(**n))).copied().collect();
        let mut seen = self.seen;
        seen.extend(other.seen);
        Self { seen: merge(seen), clipped }
    }
}

/// One view of a file.
#[derive(Clone, Debug)]
pub(super) struct View {
    pub tag: String,
    digest: Hash,
    pub lines: Arc<Vec<String>>,
    /// Lines some result showed, as merged runs.
    seen: Vec<(u64, u64)>,
    /// Lines shown only truncated.
    clipped: BTreeSet<u64>,
}

impl View {
    fn new(digest: Hash, lines: Arc<Vec<String>>) -> Self {
        Self { tag: tag_of(&digest), digest, lines, seen: Vec::new(), clipped: BTreeSet::new() }
    }

    pub fn shows(&self, a: u64, b: u64) -> bool {
        covers(&self.seen, a, b)
    }

    pub fn clipped_in(&self, a: u64, b: u64) -> Option<u64> {
        self.clipped.range(a..=b).next().copied()
    }

    fn add(&mut self, shown: &Shown) {
        let whole_before = |n: u64| covers(&self.seen, n, n) && !self.clipped.contains(&n);
        let newly_clipped: Vec<u64> = shown.clipped.iter().copied().filter(|n| !whole_before(*n)).collect();
        self.clipped.retain(|n| !covers(&shown.seen, *n, *n) || shown.clipped.contains(n));
        self.clipped.extend(newly_clipped);
        let mut seen = std::mem::take(&mut self.seen);
        seen.extend(shown.seen.iter().copied());
        self.seen = merge(seen);
    }

    /// The memory the view holds: its lines (each line's heap and its slot), its runs and truncated lines, itself.
    fn bytes(&self) -> usize {
        // A `BTreeSet<u64>` entry with its share of the node it sits in.
        const CLIPPED_ENTRY: usize = 32;
        let lines = self.lines.capacity() * size_of::<String>() + self.lines.iter().map(String::capacity).sum::<usize>();
        lines
            + 2 * size_of::<usize>()
            + self.seen.capacity() * size_of::<(u64, u64)>()
            + self.clipped.len() * CLIPPED_ENTRY
            + self.tag.capacity()
            + size_of::<Self>()
    }

    /// What this view showed, carried onto another text through `map` (this view's line index to that text's).
    pub fn carried(&self, map: &[Option<usize>]) -> Shown {
        let moved = |n: u64| map.get(n as usize - 1).copied().flatten().map(|i| i as u64 + 1);
        let seen = runs(self.seen.iter().flat_map(|&(a, b)| a..=b).filter_map(moved).collect::<BTreeSet<_>>());
        let clipped = self.clipped.iter().filter_map(|n| moved(*n)).collect();
        Shown { seen, clipped }
    }
}

#[derive(Default)]
struct Inner {
    files: HashMap<(String, String), FileViews>,
    bytes: usize,
    clock: u64,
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

    /// Notes that `shown` of `lines`, the text of `path`, reached `scope`; returns the view's tag, or `None` when the view
    /// is not kept: it does not fit the store's budget, or a view of another text of the file has its tag.
    pub(super) fn record(&self, scope: &str, path: &str, lines: Arc<Vec<String>>, shown: &Shown) -> Option<String> {
        let digest = digest_of(&lines);
        let tag = tag_of(&digest);
        let key = (scope.to_owned(), path.to_owned());
        let mut inner = self.lock();
        let held = inner.files.get(&key).and_then(|file| file.views.iter().position(|v| v.tag == tag));
        if let Some(at) = held
            && inner.files[&key].views[at].digest != digest
        {
            return None;
        }
        let mut view = match held {
            Some(at) => inner.files.get_mut(&key).map(|file| file.views.remove(at)).expect("held view"),
            None => View::new(digest, lines),
        };
        let before = view.bytes() * usize::from(held.is_some());
        view.add(shown);
        // A view larger than the whole budget is not kept, nor named.
        if view.bytes() > self.budget {
            inner.bytes = inner.bytes.saturating_sub(before);
            inner.files.retain(|_, file| !file.views.is_empty());
            return None;
        }
        inner.clock += 1;
        let clock = inner.clock;
        let file = inner.files.entry(key.clone()).or_insert_with(|| FileViews { views: Vec::new(), touched: clock });
        file.touched = clock;
        let added = view.bytes();
        file.views.insert(0, view);
        let dropped: usize = file.views.drain(VIEWS_PER_FILE.min(file.views.len())..).map(|v| v.bytes()).sum();
        inner.bytes = inner.bytes.saturating_sub(before + dropped) + added;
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

    /// The newest view of `path` that `scope` holds.
    pub(super) fn latest(&self, scope: &str, path: &str) -> Option<View> {
        self.lock().files.get(&(scope.to_owned(), path.to_owned())).and_then(|f| f.views.first().cloned())
    }

    /// A session that ends keeps no views.
    pub fn forget_scope(&self, scope: &str) {
        let mut inner = self.lock();
        let gone: usize = inner.files.iter().filter(|((s, _), _)| s == scope).map(|(_, f)| f.bytes()).sum();
        inner.files.retain(|(s, _), _| s != scope);
        inner.bytes = inner.bytes.saturating_sub(gone);
    }
}

/// Past the byte budget the least recently used file loses its oldest view; `keep` (the file just recorded) goes last,
/// its newest view the very last. A file with no view left is forgotten.
fn evict(inner: &mut Inner, keep: &(String, String), budget: usize) {
    while inner.bytes > budget {
        let victim = inner.files.iter().filter(|(k, _)| *k != keep).min_by_key(|(_, f)| f.touched).map(|(k, _)| k.clone()).unwrap_or_else(|| keep.clone());
        let Some(file) = inner.files.get_mut(&victim) else { return };
        let freed = file.views.pop().map_or(0, |v| v.bytes());
        if file.views.is_empty() {
            inner.files.remove(&victim);
        }
        inner.bytes = inner.bytes.saturating_sub(freed);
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
    let mut clipped = BTreeSet::new();
    for row in body.split('\n') {
        let Some((n, text)) = body_row(row) else { continue };
        let line = lines.get((n as usize).checked_sub(1)?)?;
        if text != line.as_str() {
            if clip_line(line) != text {
                return None;
            }
            clipped.insert(n);
        }
        seen.push(n);
    }
    if seen.is_empty() {
        return None;
    }
    seen.sort_unstable();
    Some(Shown { seen: runs(seen), clipped })
}

/// The rows of `lines` around `spans` (1-based, inclusive; an empty span `(n, n - 1)` is the gap before line `n`), as
/// `n\ttext` with `...` between runs that do not touch, and what they show.
/// `whole` are runs shown unclipped.
pub(super) fn rows_around(lines: &[String], spans: &[(u64, u64)], whole: &[(u64, u64)]) -> (String, Shown) {
    rows_of(lines, &around(lines.len() as u64, spans), whole)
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
    rows_of(lines, &wanted, &[])
}

/// `spans` with their context rows, merged, within `1..=last`.
fn around(last: u64, spans: &[(u64, u64)]) -> Vec<(u64, u64)> {
    if last == 0 {
        return Vec::new();
    }
    merge(spans.iter().map(|&(a, b)| (a.saturating_sub(CONTEXT_ROWS).max(1), (b.max(a.saturating_sub(1)) + CONTEXT_ROWS).min(last))).collect())
}

/// The rows of `wanted` (merged runs), with `...` between runs; a line in `whole` is never clipped.
fn rows_of(lines: &[String], wanted: &[(u64, u64)], whole: &[(u64, u64)]) -> (String, Shown) {
    let mut out: Vec<String> = Vec::new();
    let mut clipped = BTreeSet::new();
    for (i, &(a, b)) in wanted.iter().enumerate() {
        if i > 0 {
            out.push("...".to_owned());
        }
        for n in a..=b {
            let line = &lines[n as usize - 1];
            let shown = if covers(whole, n, n) { line.clone() } else { clip_line(line) };
            if shown != *line {
                clipped.insert(n);
            }
            out.push(format!("{n}\t{shown}"));
        }
    }
    (out.join("\n"), Shown { seen: wanted.to_vec(), clipped })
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
        store.record("s", "a.txt", lines, &shown)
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
        store.lock().files.values_mut().for_each(|file| file.views[0].digest = digest_of(&lines("y\n")));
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
    }

    #[test]
    fn no_view_outgrows_the_budget_not_even_the_newest() {
        let empty_lines = "\n".repeat(10_000);
        let one = View::new(digest_of(&lines(&empty_lines)), Arc::new(lines(&empty_lines)));
        assert!(one.bytes() >= 10_000 * size_of::<String>(), "every line's slot counts, also an empty line's");
        let store = ViewStore { budget: one.bytes() / 2, ..ViewStore::default() };
        assert_eq!(record(&store, &empty_lines), None, "a view that cannot fit is not kept and gets no tag");
        assert!(store.lock().bytes <= store.budget);
        let small = record(&store, "a\n").unwrap();
        assert!(store.find("s", "a.txt", &small).is_some());
    }

    #[test]
    fn a_line_shown_whole_stays_whole_when_a_later_result_clips_it() {
        let whole = Shown { seen: vec![(1, 3)], clipped: BTreeSet::new() };
        let clipped = Shown { seen: vec![(2, 4)], clipped: BTreeSet::from([3, 4]) };
        let shown = both(whole.clone(), clipped.clone());
        assert_eq!(shown, Shown { seen: vec![(1, 4)], clipped: BTreeSet::from([4]) });
        assert_eq!(both(clipped.clone(), whole.clone()), shown);
        let store = ViewStore::default();
        let text = Arc::new(lines("a\nb\nc\nd\n"));
        let tag = store.record("s", "a.txt", Arc::clone(&text), &whole).unwrap();
        store.record("s", "a.txt", text, &clipped).unwrap();
        let view = store.find("s", "a.txt", &tag).unwrap();
        assert_eq!((view.clipped_in(1, 3), view.clipped_in(4, 4)), (None, Some(4)));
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
}
