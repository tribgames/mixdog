//! Bounded in-order hit retention for bare content grep (`context: 0`).
//!
//! Keeps only the smallest `(label, line)` prefix needed to skip `offset` hits and fill the
//! response byte budget (or result limit) without retaining up to 200,000 matches in memory.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use mixdog_core_api::domain::common::AbsPath;

use super::Hit;

/// Shared display path label across hits from the same file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Label(Arc<str>);

impl Label {
    #[inline]
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}

impl From<String> for Label {
    fn from(value: String) -> Self {
        Self(Arc::from(value))
    }
}

impl From<&str> for Label {
    fn from(value: &str) -> Self {
        Self(Arc::from(value))
    }
}

impl From<Arc<str>> for Label {
    fn from(value: Arc<str>) -> Self {
        Self(value)
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The order a scan takes the files in: name by name, so `a/x` stands before `a-b` and `a.txt`.
impl Ord for Label {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        if Arc::ptr_eq(&self.0, &other.0) { Ordering::Equal } else { self.0.split('/').cmp(other.0.split('/')) }
    }
}

impl PartialOrd for Label {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[inline]
pub(super) fn decimal_len(n: usize) -> usize {
    if n == 0 { 1 } else { n.ilog10() as usize + 1 }
}

#[inline]
pub(super) fn decimal_len_u64(n: u64) -> usize {
    if n == 0 { 1 } else { n.ilog10() as usize + 1 }
}

/// Strict lower bound on bytes a bare match row contributes to the rendered body (including `\n`).
///
/// For `fanout` (`{label}:{line}:{text}` + `\n`) and single-file bare (`{line}\t{text}` + `\n`),
/// the sum minus 1 is the exact body length; for grouped bare it is a strict lower bound because
/// group headers add extra bytes.
#[inline]
pub(super) fn bare_min_row_bytes(label_len: usize, line: u64, text_len: usize, fanout: bool) -> usize {
    let digits = decimal_len_u64(line);
    if fanout { label_len.saturating_add(digits).saturating_add(text_len).saturating_add(3) } else { digits.saturating_add(text_len).saturating_add(2) }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct BareFit {
    pub(super) offset: usize,
    pub(super) limit: usize,
    /// The bytes the page may take whole.
    pub(super) cap: usize,
    /// The bytes of rows kept, `cap` or more: a page past its cap is grouped by file over all of these.
    pub(super) keep: usize,
    pub(super) fanout: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RetainedMeta {
    pub(super) skipped: usize,
    /// Those skipped of the file the page begins in.
    pub(super) skipped_in_first: usize,
    pub(super) has_more: bool,
    pub(super) byte_overflowed: bool,
}

pub(super) struct BareRetained {
    pub(super) hits: Vec<(Label, Hit)>,
    pub(super) meta: RetainedMeta,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct HitKey {
    label: Label,
    line: u64,
}

struct RetainedHit {
    path: Arc<AbsPath>,
    text: String,
}

/// Current file's hits staged until the next file starts or the stream ends, so a per-file I/O
/// error or soft deadline withdraws only that file without having evicted committed hits.
struct PendingFile {
    path: Arc<AbsPath>,
    label: Label,
    before: BTreeMap<u64, String>,
    page: BTreeMap<u64, String>,
    page_bytes: usize,
    raw_items: usize,
    has_more: bool,
    reject_all: bool,
}

impl PendingFile {
    fn new(path: Arc<AbsPath>, label: Label, reject_all: bool) -> Self {
        Self { path, label, before: BTreeMap::new(), page: BTreeMap::new(), page_bytes: 0, raw_items: 0, has_more: false, reject_all }
    }

    fn page_full(&self, fit: BareFit) -> bool {
        self.before.len() == fit.offset && !self.page.is_empty() && (self.page.len() >= fit.limit || self.page_bytes > fit.keep.saturating_add(1))
    }

    fn push(&mut self, line: u64, text: String, fit: BareFit) {
        if self.page_full(fit)
            && let Some((&last_line, _)) = self.page.last_key_value()
            && line > last_line
        {
            self.has_more = true;
            return;
        }
        if self.before.contains_key(&line) || self.page.contains_key(&line) {
            return;
        }
        if fit.offset > 0 && (self.before.len() < fit.offset || self.before.last_key_value().is_some_and(|(&last, _)| line < last)) {
            self.before.insert(line, text);
            if self.before.len() > fit.offset
                && let Some((promoted_line, promoted_text)) = self.before.pop_last()
            {
                self.page_bytes = self.page_bytes.saturating_add(bare_min_row_bytes(self.label.len(), promoted_line, promoted_text.len(), fit.fanout));
                self.page.insert(promoted_line, promoted_text);
            }
        } else {
            self.page_bytes = self.page_bytes.saturating_add(bare_min_row_bytes(self.label.len(), line, text.len(), fit.fanout));
            self.page.insert(line, text);
        }
        while self.before.len() == fit.offset && self.page.len() > 1 {
            let Some((&last_line, last_text)) = self.page.last_key_value() else {
                break;
            };
            let last_bytes = bare_min_row_bytes(self.label.len(), last_line, last_text.len(), fit.fanout);
            let over_limit = self.page.len() > fit.limit;
            let over_cap = self.page_bytes.saturating_sub(last_bytes) > fit.keep.saturating_add(1);
            if over_limit || over_cap {
                self.page.pop_last();
                self.page_bytes = self.page_bytes.saturating_sub(last_bytes);
                self.has_more = true;
            } else {
                break;
            }
        }
    }
}

pub(super) struct BareRetainer {
    before: BTreeMap<HitKey, RetainedHit>,
    page: BTreeMap<HitKey, RetainedHit>,
    page_bytes: usize,
    fit: BareFit,
    committed_seen: usize,
    has_more: bool,
    pending: Option<PendingFile>,
}

impl BareRetainer {
    pub(super) fn new(mut fit: BareFit) -> Self {
        fit.limit = fit.limit.max(1);
        Self { before: BTreeMap::new(), page: BTreeMap::new(), page_bytes: 0, fit, committed_seen: 0, has_more: false, pending: None }
    }

    pub(super) fn total_seen(&self) -> usize {
        self.committed_seen.saturating_add(self.pending.as_ref().map_or(0, |p| p.raw_items))
    }

    fn page_full(&self) -> bool {
        self.before.len() == self.fit.offset
            && !self.page.is_empty()
            && (self.page.len() >= self.fit.limit || self.page_bytes > self.fit.keep.saturating_add(1))
    }

    pub(super) fn push_match(&mut self, path: Arc<AbsPath>, label: Label, line: u64, text: String) {
        if self.pending.as_ref().is_some_and(|p| p.path.as_ref() != path.as_ref()) {
            self.flush_pending();
        }
        if let Some(pending) = self.pending.as_mut()
            && pending.reject_all
        {
            pending.raw_items += 1;
            pending.has_more = true;
            return;
        }
        let page_full = self.page_full();
        let last_key = page_full.then(|| self.page.last_key_value().map(|(k, _)| k)).flatten();
        let reject_committed = last_key.is_some_and(|last| match label.cmp(&last.label) {
            Ordering::Greater => true,
            Ordering::Equal => line > last.line,
            Ordering::Less => false,
        });
        // Skip keys already committed (e.g. distinct Unix paths sharing a display label) before
        // staging so duplicate rows cannot consume `pending` budget or trigger false `has_more`.
        let dup_committed = !reject_committed && {
            let key = HitKey { label: label.clone(), line };
            self.before.contains_key(&key) || self.page.contains_key(&key)
        };
        let pending = self.pending.get_or_insert_with(|| {
            let reject_all = last_key.is_some_and(|last| label > last.label);
            PendingFile::new(path, label, reject_all)
        });
        pending.raw_items += 1;
        if reject_committed {
            pending.has_more = true;
            return;
        }
        if dup_committed {
            return;
        }
        pending.push(line, text, self.fit);
    }

    fn flush_pending(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let PendingFile { path, label, before, page, raw_items, has_more, .. } = pending;
        self.committed_seen = self.committed_seen.saturating_add(raw_items);
        for (line, text) in before.into_iter().chain(page) {
            self.insert_committed(HitKey { label: label.clone(), line }, RetainedHit { path: Arc::clone(&path), text });
        }
        if has_more {
            self.has_more = true;
        }
    }

    fn insert_committed(&mut self, key: HitKey, hit: RetainedHit) {
        if self.page_full()
            && let Some((last_key, _)) = self.page.last_key_value()
            && key > *last_key
        {
            self.has_more = true;
            return;
        }
        if self.before.contains_key(&key) || self.page.contains_key(&key) {
            return;
        }
        if self.fit.offset > 0 && (self.before.len() < self.fit.offset || self.before.last_key_value().is_some_and(|(last, _)| key < *last)) {
            self.before.insert(key, hit);
            if self.before.len() > self.fit.offset
                && let Some((promoted_key, promoted_hit)) = self.before.pop_last()
            {
                let bytes = bare_min_row_bytes(promoted_key.label.len(), promoted_key.line, promoted_hit.text.len(), self.fit.fanout);
                self.page_bytes = self.page_bytes.saturating_add(bytes);
                self.page.insert(promoted_key, promoted_hit);
            }
        } else {
            let bytes = bare_min_row_bytes(key.label.len(), key.line, hit.text.len(), self.fit.fanout);
            self.page_bytes = self.page_bytes.saturating_add(bytes);
            self.page.insert(key, hit);
        }
        while self.before.len() == self.fit.offset && self.page.len() > 1 {
            let Some((last_key, last_hit)) = self.page.last_key_value() else {
                break;
            };
            let last_bytes = bare_min_row_bytes(last_key.label.len(), last_key.line, last_hit.text.len(), self.fit.fanout);
            let over_limit = self.page.len() > self.fit.limit;
            let over_cap = self.page_bytes.saturating_sub(last_bytes) > self.fit.keep.saturating_add(1);
            if over_limit || over_cap {
                self.page.pop_last();
                self.page_bytes = self.page_bytes.saturating_sub(last_bytes);
                self.has_more = true;
            } else {
                break;
            }
        }
    }

    pub(super) fn remove_path(&mut self, failed: &AbsPath) {
        if self.pending.as_ref().is_some_and(|p| p.path.as_ref() == failed) {
            self.pending = None;
            return;
        }
        let before_prev = self.before.len();
        let page_prev = self.page.len();
        self.before.retain(|_, v| v.path.as_ref() != failed);
        self.page.retain(|_, v| v.path.as_ref() != failed);
        let removed = (before_prev - self.before.len()) + (page_prev - self.page.len());
        if removed == 0 {
            return;
        }
        self.committed_seen = self.committed_seen.saturating_sub(removed);
        while self.before.len() < self.fit.offset {
            let Some((k, v)) = self.page.pop_first() else {
                break;
            };
            self.before.insert(k, v);
        }
        self.page_bytes =
            self.page.iter().map(|(k, v)| bare_min_row_bytes(k.label.len(), k.line, v.text.len(), self.fit.fanout)).fold(0usize, usize::saturating_add);
    }

    pub(super) fn finish(mut self) -> BareRetained {
        self.flush_pending();
        let skipped = self.before.len();
        let skipped_in_first = self.page.keys().next().map_or(0, |first| self.before.keys().rev().take_while(|key| key.label == first.label).count());
        drop(self.before);
        let byte_overflowed = self.page_bytes > self.fit.cap.saturating_add(1);
        let mut hits = Vec::with_capacity(self.page.len());
        for (key, hit) in self.page {
            hits.push((key.label, Hit { path: hit.path, line: key.line, text: hit.text, count: 1 }));
        }
        BareRetained { hits, meta: RetainedMeta { skipped, skipped_in_first, has_more: self.has_more, byte_overflowed } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abs(name: &str) -> Arc<AbsPath> {
        let base = if cfg!(windows) { format!("C:\\ws\\{name}") } else { format!("/ws/{name}") };
        Arc::new(AbsPath::new(base).expect("abs path"))
    }

    /// Files beside a folder of their name (`a/huge.txt`, `a-b/hit.txt`, `a.txt`), delivered in scan order, match full
    /// `(label, line)` sorting across every offset page while keeping retained hits strictly bounded.
    #[test]
    fn bare_retainer_matches_full_sort_across_out_of_order_paths_and_pages() {
        let mut stream = Vec::new();
        let p_dir = abs("a/huge.txt");
        for line in 1..=2_000u64 {
            stream.push((Arc::clone(&p_dir), Label::from("./a/huge.txt"), line, format!("needle dir {line:04} {}", "x".repeat(40))));
        }
        let p_dash = abs("a-b/hit.txt");
        for line in 1..=5u64 {
            stream.push((Arc::clone(&p_dash), Label::from("./a-b/hit.txt"), line, format!("needle dash {line:04} {}", "y".repeat(40))));
        }
        let p_dot = abs("a.txt");
        for line in 1..=5u64 {
            stream.push((Arc::clone(&p_dot), Label::from("./a.txt"), line, format!("needle dot {line:04} {}", "z".repeat(40))));
        }
        // Duplicate of an earlier entry must be deduplicated identically to `sort_hits`.
        stream.push((Arc::clone(&p_dash), Label::from("./a-b/hit.txt"), 1, "duplicate".to_owned()));

        let mut expected: Vec<(String, u64, String)> = stream.iter().map(|(_, l, line, t)| (l.as_str().to_owned(), *line, t.clone())).collect();
        expected.sort_by(|a, b| a.0.split('/').cmp(b.0.split('/')).then(a.1.cmp(&b.1)));
        expected.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        assert_eq!(expected.len(), 2_010);
        assert_eq!(expected[0].0, "./a/huge.txt");
        assert_eq!(expected[2_000].0, "./a-b/hit.txt");
        assert_eq!(expected[2_005].0, "./a.txt");

        let cap = 1_024usize;
        let mut offset = 0usize;
        let mut collected = Vec::new();
        while offset < expected.len() {
            let mut retainer = BareRetainer::new(BareFit { offset, limit: usize::MAX, cap, keep: cap, fanout: false });
            for (path, label, line, text) in &stream {
                retainer.push_match(Arc::clone(path), label.clone(), *line, text.clone());
            }
            let out = retainer.finish();
            assert_eq!(out.meta.skipped, offset);
            assert!(out.hits.len() <= 25, "retained {} hits for {cap}-byte cap", out.hits.len());
            assert!(!out.hits.is_empty());
            // Take a strict prefix of what was retained (simulating exact byte fit).
            let take = if out.meta.has_more { out.hits.len().saturating_sub(1).max(1) } else { out.hits.len() };
            for (label, hit) in out.hits.into_iter().take(take) {
                collected.push((label.as_str().to_owned(), hit.line, hit.text));
            }
            offset += take;
        }
        assert_eq!(collected, expected);
    }

    /// A failing file's streamed hits never evict previously committed hits or falsely set `has_more`.
    #[test]
    fn bare_retainer_withdraws_failing_file_without_evicting_committed_hits() {
        let cap = 200usize;
        let mut retainer = BareRetainer::new(BareFit { offset: 0, limit: usize::MAX, cap, keep: cap, fanout: false });
        let good = abs("m.txt");
        retainer.push_match(Arc::clone(&good), Label::from("./m.txt"), 1, "keep one".to_owned());
        retainer.push_match(Arc::clone(&good), Label::from("./m.txt"), 2, "keep two".to_owned());

        // Failing file sorts BEFORE `m.txt` and would overflow `cap` on its own.
        let bad_before = abs("a_bad.txt");
        for line in 1..=500u64 {
            retainer.push_match(Arc::clone(&bad_before), Label::from("./a_bad.txt"), line, "x".repeat(60));
        }
        retainer.remove_path(&bad_before);

        // Failing file sorts AFTER `m.txt` and would reject hits into `has_more`.
        let bad_after = abs("z_bad.txt");
        retainer.push_match(Arc::clone(&bad_after), Label::from("./z_bad.txt"), 1, "z".repeat(300));
        retainer.remove_path(&bad_after);

        let out = retainer.finish();
        assert!(!out.meta.has_more, "withdrawn failing files must not set has_more");
        assert!(!out.meta.byte_overflowed);
        assert_eq!(out.hits.len(), 2);
        assert_eq!(out.hits[0].1.text, "keep one");
        assert_eq!(out.hits[1].1.text, "keep two");
    }

    /// Oversized first hit reports `has_more` accurately whether alone, followed by a smaller hit,
    /// or preceded in sort order by a later-arriving smaller hit.
    #[test]
    fn bare_retainer_handles_oversized_first_hit_and_continuation() {
        let cap = 64usize;
        let p = abs("x.txt");

        // Alone: `has_more == false`.
        let mut alone = BareRetainer::new(BareFit { offset: 0, limit: usize::MAX, cap, keep: cap, fanout: false });
        alone.push_match(Arc::clone(&p), Label::from("./x.txt"), 1, "a".repeat(200));
        let out = alone.finish();
        assert_eq!(out.hits.len(), 1);
        assert!(!out.meta.has_more);
        assert!(out.meta.byte_overflowed);

        // Followed by small hit: `has_more == true`, and offset:1 delivers the small hit.
        let mut pair = BareRetainer::new(BareFit { offset: 0, limit: usize::MAX, cap, keep: cap, fanout: false });
        pair.push_match(Arc::clone(&p), Label::from("./x.txt"), 1, "a".repeat(200));
        pair.push_match(Arc::clone(&p), Label::from("./x.txt"), 2, "small".to_owned());
        let out = pair.finish();
        assert_eq!(out.hits.len(), 1);
        assert_eq!(out.hits[0].1.line, 1);
        assert!(out.meta.has_more);

        let mut next_page = BareRetainer::new(BareFit { offset: 1, limit: usize::MAX, cap, keep: cap, fanout: false });
        next_page.push_match(Arc::clone(&p), Label::from("./x.txt"), 1, "a".repeat(200));
        next_page.push_match(Arc::clone(&p), Label::from("./x.txt"), 2, "small".to_owned());
        let out = next_page.finish();
        assert_eq!(out.meta.skipped, 1);
        assert_eq!(out.hits.len(), 1);
        assert_eq!(out.hits[0].1.line, 2);
        assert!(!out.meta.has_more);
        assert!(!out.meta.byte_overflowed);

        // Oversized hit arrives first, smaller-key small hit arrives second: both stay so hit 0 fits.
        let p_a = abs("a.txt");
        let p_b = abs("b.txt");
        let mut rev = BareRetainer::new(BareFit { offset: 0, limit: usize::MAX, cap, keep: cap, fanout: false });
        rev.push_match(Arc::clone(&p_b), Label::from("./b.txt"), 1, "b".repeat(200));
        rev.push_match(Arc::clone(&p_a), Label::from("./a.txt"), 1, "ok".to_owned());
        let out = rev.finish();
        assert_eq!(out.hits.len(), 2);
        assert_eq!(out.hits[0].0.as_str(), "./a.txt");
        assert_eq!(out.hits[1].0.as_str(), "./b.txt");
        assert!(!out.meta.has_more);
        assert!(out.meta.byte_overflowed);
    }

    /// Distinct files sharing a display label (e.g. Unix `a/b` and `a\b`) skip already-committed
    /// `(label, line)` duplicates before staging so long duplicate rows cannot exhaust pending budget,
    /// hide unique rows, or trigger false continuation.
    #[test]
    fn bare_retainer_skips_committed_duplicates_sharing_display_label() {
        let cap = 200usize;
        let shared = Label::from("./a/b");
        let first = abs("a/b");
        let second = abs("a_bs_b");

        // Long duplicates alone in the second file must not trigger false `has_more`.
        let mut dup_only = BareRetainer::new(BareFit { offset: 0, limit: usize::MAX, cap, keep: cap, fanout: false });
        dup_only.push_match(Arc::clone(&first), shared.clone(), 1, "short 1".to_owned());
        dup_only.push_match(Arc::clone(&first), shared.clone(), 2, "short 2".to_owned());
        dup_only.push_match(Arc::clone(&second), shared.clone(), 1, "d".repeat(500));
        dup_only.push_match(Arc::clone(&second), shared.clone(), 2, "d".repeat(500));
        let out = dup_only.finish();
        assert!(!out.meta.has_more, "duplicate rows from second file must not set has_more");
        assert!(!out.meta.byte_overflowed);
        assert_eq!(out.hits.len(), 2);
        assert_eq!(out.hits[0].1.text, "short 1");
        assert_eq!(out.hits[1].1.text, "short 2");

        // A unique row after long duplicate rows in the second file stays visible and accurate.
        let mut with_unique = BareRetainer::new(BareFit { offset: 0, limit: usize::MAX, cap, keep: cap, fanout: false });
        with_unique.push_match(Arc::clone(&first), shared.clone(), 1, "short 1".to_owned());
        with_unique.push_match(Arc::clone(&first), shared.clone(), 2, "short 2".to_owned());
        with_unique.push_match(Arc::clone(&second), shared.clone(), 1, "d".repeat(500));
        with_unique.push_match(Arc::clone(&second), shared.clone(), 2, "d".repeat(500));
        with_unique.push_match(Arc::clone(&second), shared.clone(), 3, "unique 3".to_owned());
        let out = with_unique.finish();
        assert!(!out.meta.has_more, "unique row after skipped duplicates fits within cap");
        assert!(!out.meta.byte_overflowed);
        assert_eq!(out.hits.len(), 3);
        assert_eq!(out.hits[0].1.line, 1);
        assert_eq!(out.hits[1].1.line, 2);
        assert_eq!(out.hits[2].1.line, 3);
        assert_eq!(out.hits[2].1.text, "unique 3");
    }
}
