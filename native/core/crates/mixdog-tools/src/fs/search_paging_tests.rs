//! grep continuation and path-list hints: what a capped answer promises, followed to the end, and what a joined-path hint
//! tells each tool's caller to do, run against the tool it names.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the tests build real work trees with blocking filesystem calls")]

use std::collections::BTreeMap;
use std::sync::Arc;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::tool::*;
use mixdog_protocol::JsonValue;

use super::GrepTool;
use super::grep_context::context_max_bytes;
use super::tests::{context_seeded_local, text_of};

async fn tree(files: Vec<(String, Vec<u8>)>) -> (tempfile::TempDir, ToolContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = AbsPath::new(dir.path().join("ws")).unwrap();
    let ctx = context_seeded_local(&root, Arc::new(mixdog_workspace::localfs::LocalFileService::new()), files);
    (dir, ctx)
}

async fn grep(ctx: &ToolContext, input: JsonValue) -> String {
    let (failed, text) = text_of(GrepTool::new().call(ctx, input).await);
    assert!(!failed, "{text}");
    text
}

/// The offset the renderer's own paging notice names, if the answer continues.
fn cursor(text: &str) -> Option<usize> {
    static NOTICE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"offset:([0-9]+) for the rest[\];]").unwrap());
    NOTICE.captures_iter(text).last().map(|c| c[1].parse().unwrap())
}

/// Every call an answer names to go on, as the arguments it names: a file of a grouped page, a section, a page; else the
/// renderer's own paging notice.
fn continuations(text: &str) -> Vec<JsonValue> {
    static LEAD: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"same grep call \+ \{"path":that file,(?:"section":([0-9]+),)?"offset":…\}"#).unwrap());
    static REST: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(?:# (.+) )?\[[0-9]+/[0-9]+ hits, rest offset:([0-9]+)\]$").unwrap());
    static SECTIONS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"same grep call \+ \{"section":N,"offset":([0-9]+)\}, N \(matches\): (.+)\]$"#).unwrap());
    static CALL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"same grep call \+ (\{[^…\n]*\})\]").unwrap());
    let (mut found, mut section, mut heading) = (Vec::new(), None::<usize>, None::<&str>);
    for line in text.lines() {
        if let Some(lead) = LEAD.captures(line) {
            section = lead.get(1).map(|n| n.as_str().parse().unwrap());
        } else if let Some(rest) = REST.captures(line) {
            let mut call = serde_json::json!({ "offset": rest[2].parse::<usize>().unwrap() });
            if let Some(section) = section {
                call["section"] = JsonValue::from(section);
            }
            // A section over one file names it in its heading; the call's one file is the call's path.
            if let Some(file) = rest.get(1).map(|file| file.as_str()).or(heading) {
                call["path"] = JsonValue::from(file);
            }
            found.push(call);
        } else if let Some(sections) = SECTIONS.captures(line) {
            let offset: usize = sections[1].parse().unwrap();
            found.extend(
                sections[2].split(", ").map(|s| serde_json::json!({ "section": s.split(' ').next().unwrap().parse::<usize>().unwrap(), "offset": offset })),
            );
        } else if let Some(name) = line.strip_prefix("# grep ").filter(|name| !name.starts_with("pattern:")) {
            heading = Some(name.split(" pattern:").next().unwrap());
        } else if let Some(call) = CALL.captures(line) {
            found.push(serde_json::from_str(&call[1]).expect("a cursor is JSON"));
        }
    }
    if found.is_empty() {
        found.extend(cursor(text).map(|offset| serde_json::json!({ "offset": offset })));
    }
    found
}

/// Makes every call an answer names, the same call with exactly the arguments named, each before those named after it: the
/// pages, every one short enough to reach the model inline and no call named twice.
async fn follow(ctx: &ToolContext, call: JsonValue) -> Vec<String> {
    let mut pages = Vec::new();
    let mut made = std::collections::BTreeSet::from([call.to_string()]);
    let mut calls = std::collections::VecDeque::from([call]);
    while let Some(next) = calls.pop_front() {
        assert!(pages.len() < 1_000, "the cursors never ended");
        let text = grep(ctx, next.clone()).await;
        assert!(text.encode_utf16().count() <= super::view::GREP_INLINE_MAX, "{next}: {} bytes", text.len());
        for advice in ["[output capped at", "narrow: run one pattern/path", "pass offset to page each section"] {
            assert!(!text.contains(advice), "{text}");
        }
        for (at, named) in continuations(&text).into_iter().enumerate() {
            let mut resumed = next.clone();
            for (k, v) in named.as_object().unwrap() {
                resumed[k.as_str()] = v.clone();
            }
            assert!(made.insert(resumed.to_string()), "{next} names a call made before: {resumed}");
            calls.insert(at, resumed);
        }
        pages.push(text);
    }
    pages
}

fn lines(n: usize, pad: usize) -> Vec<u8> {
    (0..n).map(|i| format!("needle {i:04} {}\n", "p".repeat(pad))).collect::<String>().into_bytes()
}

/// Bare content (`context: 0`) with the default limit and with none: each page is a prefix of whole rows and the cursor names the
/// first row not shown, so following it to the end shows every row once, in order.
#[tokio::test]
async fn bare_content_followed_to_exhaustion_shows_every_row_once() {
    let (_dir, ctx) = tree(vec![("big.txt".to_owned(), lines(1200, 80))]).await;
    for limit in [None, Some(0)] {
        let mut input = serde_json::json!({ "pattern": "needle", "path": "big.txt", "context": 0 });
        if let Some(limit) = limit {
            input["limit"] = JsonValue::from(limit);
        }
        let pages = follow(&ctx, input).await;
        assert!(pages.len() >= 2, "{limit:?}: 1200 rows of ~95 bytes pass one page");
        let seen: Vec<usize> =
            pages.iter().flat_map(|p| p.lines().filter_map(|l| l.split_once("needle ").map(|(_, rest)| rest[..4].parse().unwrap()))).collect();
        assert_eq!(seen, (0..1200).collect::<Vec<_>>(), "{limit:?}: nothing skipped, nothing repeated");
    }
}

/// Files mode and count mode: the units are file rows and count rows.
#[tokio::test]
async fn files_and_count_modes_followed_to_exhaustion_show_every_row_once() {
    let files = (0..900).map(|i| (format!("d/file_with_a_long_name_{i:04}.txt"), b"needle\n".to_vec())).collect();
    let (_dir, ctx) = tree(files).await;
    for mode in ["files", "count"] {
        let pages = follow(&ctx, serde_json::json!({ "pattern": "needle", "mode": mode, "path": "d", "limit": 0 })).await;
        assert!(pages.len() >= 2, "{mode}: 900 long rows pass one page");
        let mut rows = BTreeMap::new();
        for line in pages.iter().flat_map(|p| p.lines()) {
            if let Some(at) = line.find("file_with_a_long_name_") {
                *rows.entry(line[at..at + 26].to_owned()).or_insert(0) += 1;
            }
        }
        assert_eq!(rows.len(), 900, "{mode}: every file");
        assert!(rows.values().all(|n| *n == 1), "{mode}: no row twice");
    }
}

/// A fan-out whose sections each pass the cap, and one over paths and patterns with a line two patterns match: each
/// section is delivered as whole results with the exact call that continues it, and that call restores the section
/// header. The union is the known result set.
#[tokio::test]
async fn a_capped_fan_out_followed_by_its_cursors_shows_every_result_of_every_section_once() {
    let a: String = (0..400).map(|i| format!("alpha beta a{i:03} {}\n", "p".repeat(70))).collect();
    let b: String = (0..400).map(|i| format!("alpha b{i:03} {}\n", "p".repeat(70))).collect();
    let (_dir, ctx) = tree(vec![("a/x.txt".to_owned(), a.into_bytes()), ("b/x.txt".to_owned(), b.into_bytes())]).await;
    for (patterns, expected_a, expected_b) in [(serde_json::json!("alpha"), 1, 1), (serde_json::json!(["alpha", "beta"]), 2, 1)] {
        let pages = follow(&ctx, serde_json::json!({ "pattern": patterns, "path": ["a", "b"], "context": 0, "limit": 0 })).await;
        assert!(pages.len() > 1, "400 rows of ~90 bytes pass a section's share of the cap");
        assert!(pages[0].contains("# grep a") && pages[0].contains("# grep b"), "a cut section does not hold back the next: {}", pages[0]);
        assert!(pages[0].starts_with("# grep "), "{}", pages[0]);
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for word in pages
            .iter()
            .flat_map(|p| p.split(|c: char| !c.is_alphanumeric()))
            .filter(|w| w.len() == 4 && (w.starts_with('a') || w.starts_with('b')) && w[1..].bytes().all(|d| d.is_ascii_digit()))
        {
            *counts.entry(word.to_owned()).or_insert(0) += 1;
        }
        assert_eq!(counts.len(), 800, "every line of both files");
        for (id, n) in &counts {
            let want = if id.starts_with('a') { expected_a } else { expected_b };
            assert_eq!(*n, want, "{id} is in {want} section(s)");
        }
    }
}

/// How often each `id<file letter><3 digits>` token is shown across the pages.
fn token_counts(pages: &[String]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for page in pages {
        for word in page.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() == 6 && w.starts_with("id") && w[3..].bytes().all(|d| d.is_ascii_digit())) {
            *counts.entry(word.to_owned()).or_insert(0) += 1;
        }
    }
    counts
}

fn rows(file: char, n: usize, pad: usize) -> Vec<u8> {
    (0..n).map(|i| format!("needle id{file}{i:03} {}\n", "p".repeat(pad))).collect::<String>().into_bytes()
}

/// Several sections, the first holding more matches than `limit`, and the later output passing the cap: the cursor stops at
/// what the limit left behind, so following it shows every result once, none skipped between the sections.
#[tokio::test]
async fn a_section_cut_by_the_limit_is_continued_before_the_later_sections() {
    let files = vec![
        ("a/x.txt".to_owned(), rows('a', 12, 600)),
        ("b/x.txt".to_owned(), rows('b', 3, 600)),
        ("c/x.txt".to_owned(), rows('c', 3, 600)),
        ("d/x.txt".to_owned(), rows('d', 3, 600)),
    ];
    let (_dir, ctx) = tree(files).await;
    let pages = follow(&ctx, serde_json::json!({ "pattern": "needle", "path": ["a", "b", "c", "d"], "context": 0, "limit": 5 })).await;
    assert!(pages.len() >= 3, "{} page(s): the answer passes the cap", pages.len());
    let counts = token_counts(&pages);
    assert_eq!(counts.len(), 21, "every row of every file: {counts:?}");
    assert!(counts.values().all(|n| *n == 1), "no row twice: {counts:?}");
}

/// Context blocks: a section whose blocks do not fit the context budget is cut to the first anchors that do, and its cursor
/// names the next one, so following the cursors shows every match once, none dropped between the sections. (A section the
/// renderer cut by its own budget used to leave the cursor at the section after it.)
#[tokio::test]
async fn a_context_section_cut_by_the_budget_is_continued_not_skipped() {
    // Sized from the context cap. The renderer drops anchors until a section fits its share of the cap, but never below
    // one anchor, and one anchor's block holds its whole match line. Ten paths (the most a call takes) each hold eight
    // match lines of a quarter of a section's share: no section fits its share whole.
    let cap = context_max_bytes();
    let line = cap / 40;
    assert!(8 * line > cap / 10);
    let per_file = 8;
    let letters = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j'];
    let file = |f: char| -> Vec<u8> {
        (0..per_file)
            .map(|i| {
                let head = format!("hit id{f}{i:03} ");
                format!("{head}{}\n{}", "p".repeat(line - head.len()), "fill\n".repeat(39))
            })
            .collect::<String>()
            .into_bytes()
    };
    let files = letters.iter().map(|f| (format!("{f}/x.txt"), file(*f))).collect();
    let (_dir, ctx) = tree(files).await;
    let paths: Vec<String> = letters.iter().map(|f| f.to_string()).collect();
    let pages = follow(&ctx, serde_json::json!({ "pattern": "hit", "path": paths })).await;
    let first = &pages[0];
    assert!(
        pages.len() > 1,
        "{} page(s): the answer passes the cap; first answer {} bytes (cap {}), head {:?}, tail {:?}",
        pages.len(),
        first.len(),
        cap,
        &first[..first.len().min(300)],
        &first[first.len().saturating_sub(400)..]
    );
    let counts = token_counts(&pages);
    assert_eq!(counts.len(), letters.len() * per_file, "every match of every file");
    assert!(counts.values().all(|n| *n == 1), "no match twice: {counts:?}");
}

/// A result too large for the cap in the middle of a fan-out is named and the call goes on: the cursor continues after it,
/// into the rest of its section and the later sections.
#[tokio::test]
async fn an_oversized_result_mid_fan_out_is_named_and_the_cursor_goes_on() {
    // A line the printer keeps whole (500 grapheme clusters) yet far over the cap: each cluster is a letter and 30 accents.
    let mut b = rows('b', 3, 100);
    b.splice(0..0, format!("needle idb999 {}\n", format!("a{}", "\u{301}".repeat(30)).repeat(400)).into_bytes());
    let files = vec![("a/x.txt".to_owned(), rows('a', 2, 100)), ("b/x.txt".to_owned(), b), ("c/x.txt".to_owned(), rows('c', 2, 100))];
    let (_dir, ctx) = tree(files).await;
    let pages = follow(&ctx, serde_json::json!({ "pattern": "needle", "path": ["a", "b", "c"], "context": 0, "limit": 0 })).await;
    assert!(pages.iter().any(|p| p.contains("alone is larger than the")), "the large result is named: {pages:?}");
    let mut counts = token_counts(&pages);
    // The named result is read by its window (its own text may be named once); every other row is shown once, those after it
    // included.
    assert!(counts.remove("idb999").unwrap_or(1) <= 1);
    let expected: Vec<&str> = vec!["ida000", "ida001", "idb000", "idb001", "idb002", "idc000", "idc001"];
    assert_eq!(counts.keys().map(String::as_str).collect::<Vec<_>>(), expected, "{counts:?}");
    assert!(counts.values().all(|n| *n == 1), "no row twice: {counts:?}");
}

/// One ignore rule for every grep mode: a gitignored file a glob names is listed by none of them.
#[tokio::test]
async fn a_gitignored_file_is_excluded_by_every_grep_mode() {
    let (dir, ctx) =
        tree(vec![(".gitignore".to_owned(), b"*.log\n".to_vec()), ("a.log".to_owned(), b"needle\n".to_vec()), ("b.txt".to_owned(), b"needle\n".to_vec())])
            .await;
    std::fs::create_dir_all(dir.path().join("ws/.git")).unwrap();
    for mode in ["files", "count", "content"] {
        let text = grep(&ctx, serde_json::json!({ "pattern": "needle", "mode": mode, "glob": "*.log" })).await;
        assert!(!text.contains("a.log"), "{mode}: {text}");
        let text = grep(&ctx, serde_json::json!({ "pattern": "needle", "mode": mode, "glob": "*.log", "include_noise": true })).await;
        assert!(text.contains("a.log"), "{mode} with include_noise: {text}");
    }
}

/// Matching rows no context window of one line joins.
fn spaced(file: char, n: usize) -> Vec<u8> {
    (0..n).map(|i| format!("needle id{file}{i:03} {}\nfill\nfill\nfill\n", "p".repeat(90))).collect::<String>().into_bytes()
}

/// Files beside a folder of their name (`s/`, `s-a.txt`, `s.txt`) are paged like any others. A page that begins inside a file
/// counts that file's matches from its first.
#[tokio::test]
async fn files_beside_a_folder_of_their_name_are_grouped_and_continued_once() {
    let (_dir, ctx) =
        tree(vec![("d/s/x.txt".to_owned(), spaced('a', 60)), ("d/s-a.txt".to_owned(), spaced('b', 60)), ("d/s.txt".to_owned(), spaced('c', 120))]).await;
    for (context, limit) in [(0, 0), (0, 240), (1, 0), (1, 240)] {
        assert_each_shown(&ctx, serde_json::json!({ "pattern": "needle", "path": "d", "context": context, "limit": limit }), 240, 1).await;
    }
    let (_dir, ctx) = tree(vec![("d/a.txt".to_owned(), rows('a', 200, 90)), ("d/b.txt".to_owned(), rows('b', 200, 90))]).await;
    let call = serde_json::json!({ "pattern": "needle", "path": "d", "context": 0, "limit": 0, "offset": 50 });
    let pages = assert_each_shown(&ctx, call, 350, 1).await;
    assert!(pages[0].contains("\n51\tneedle ida050"), "{}", pages[0]);
}

/// Every token across a call's pages, each shown `times`.
async fn assert_each_shown(ctx: &ToolContext, call: JsonValue, tokens: usize, times: usize) -> Vec<String> {
    let pages = follow(ctx, call.clone()).await;
    let counts = token_counts(&pages);
    assert_eq!(counts.len(), tokens, "{call}");
    assert!(counts.values().all(|n| *n == times), "{call}: {counts:?}");
    pages
}

/// The rest of a file named by a resumed section is a call of one section, whatever section was resumed.
#[tokio::test]
async fn a_file_of_a_resumed_section_is_continued() {
    let file = |dir: char, at: usize| {
        let rows: String = (at * 8..at * 8 + 8).map(|n| format!("needle id{dir}{n:03} {}\n", "p".repeat(80))).collect();
        (format!("{dir}/{at:02}_{}.txt", "long".repeat(10)), rows.into_bytes())
    };
    let (_dir, ctx) = tree(['p', 'q'].iter().flat_map(|dir| (0..40).map(|at| file(*dir, at)).collect::<Vec<_>>()).collect()).await;
    let call = serde_json::json!({ "pattern": "needle", "path": ["p", "q"], "context": 0, "limit": 0 });
    let pages = assert_each_shown(&ctx, call.clone(), 640, 1).await;
    let resumed = continuations(&pages[0]).into_iter().find(|c| c["section"] == 1 && c.get("path").is_none()).expect("the second section goes on");
    let mut next = call;
    next["section"] = resumed["section"].clone();
    next["offset"] = resumed["offset"].clone();
    let page = grep(&ctx, next).await;
    let files = continuations(&page).into_iter().filter(|c| c.get("path").is_some()).collect::<Vec<_>>();
    assert!(files.len() > 1 && files.iter().all(|c| c["section"] == 0), "the resumed section names files with the section of their own call: {page}");
}

/// A long matching line is shown whole or left to a call that shows it, one larger than a page included.
#[tokio::test]
async fn a_match_far_into_a_long_line_is_shown() {
    let long = |f: char, n: usize| (0..n).map(|i| format!("{} needle id{f}{i:03}\n", "p".repeat(440))).collect::<String>().into_bytes();
    let wide = format!("needle idz000 {}\n", format!("a{}", "\u{301}".repeat(30)).repeat(100)).into_bytes();
    let (_dir, ctx) = tree(vec![("d/a.txt".to_owned(), long('a', 60)), ("d/b.txt".to_owned(), long('b', 3)), ("d/c.txt".to_owned(), wide)]).await;
    assert_each_shown(&ctx, serde_json::json!({ "pattern": "needle", "path": "d", "context": 0 }), 64, 1).await;
}

mod grep_audit_tests {
    use std::collections::BTreeMap;

    use mixdog_core_api::domain::tool::Tool;
    use mixdog_protocol::JsonValue;
    use serde_json::json;

    use super::super::GrepTool;
    use super::super::tests::text_of;
    use super::{cursor, follow, grep, tree};

    /// Context paging drops a file-order suffix so following the cursor over ranked alternatives never skips or
    /// duplicates any match.
    #[tokio::test]
    async fn context_paging_never_skips_ranked_matches() {
        let mut body = String::new();
        for i in 0..200 {
            body.push_str(&format!("common c{i:03} {}\n", "p".repeat(360)));
            for _ in 0..20 {
                body.push_str("filler\n");
            }
        }
        for i in 0..3 {
            body.push_str(&format!("rare r{i:03} {}\n", "q".repeat(360)));
            for _ in 0..20 {
                body.push_str("filler\n");
            }
        }
        let (_dir, ctx) = tree(vec![("f.txt".to_owned(), body.into_bytes())]).await;
        let pages = follow(&ctx, json!({ "pattern": "common c|rare r", "path": "f.txt" })).await;
        assert!(pages.len() >= 2, "fixture must span multiple pages: {} page(s)", pages.len());
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for page in &pages {
            for word in page
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.len() == 4 && (w.starts_with('c') || w.starts_with('r')) && w[1..].bytes().all(|d| d.is_ascii_digit()))
            {
                *counts.entry(word.to_owned()).or_insert(0) += 1;
            }
        }
        let expected: Vec<String> = (0..200).map(|i| format!("c{i:03}")).chain((0..3).map(|i| format!("r{i:03}"))).collect();
        for id in &expected {
            assert_eq!(counts.get(id).copied().unwrap_or(0), 1, "id {id} must appear exactly once: {counts:?}");
        }
        assert_eq!(counts.len(), expected.len());
    }

    /// `select_page` always returns a file-order prefix instead of head-and-tail slices.
    #[tokio::test]
    async fn prefix_paging_does_not_repeat_tail() {
        let mut body = String::new();
        for i in 0..100 {
            body.push_str(&format!("needle id{i:03}\n"));
            for _ in 0..4 {
                body.push_str("filler\n");
            }
        }
        let (_dir, ctx) = tree(vec![("f.txt".to_owned(), body.into_bytes())]).await;
        let mut seen = Vec::new();
        let mut offset = 0usize;
        let mut rounds = 0usize;
        for _ in 0..30 {
            let text = grep(&ctx, json!({ "pattern": "needle", "path": "f.txt", "context": 1, "limit": 10, "offset": offset })).await;
            if rounds == 0 {
                assert_eq!(cursor(&text), Some(10), "first page of limit:10 must advance to offset:10: {text}");
                assert!(!text.contains("id099"), "first page must not include tail match id099: {text}");
            }
            for line in text.lines() {
                if let Some((_, rest)) = line.split_once("needle id")
                    && rest.len() >= 3
                    && rest[..3].bytes().all(|b| b.is_ascii_digit())
                {
                    seen.push(rest[..3].parse::<usize>().unwrap());
                }
            }
            rounds += 1;
            match cursor(&text) {
                Some(n) => offset = n,
                None => break,
            }
        }
        assert_eq!(rounds, 10);
        assert_eq!(seen, (0..100).collect::<Vec<_>>());
    }

    /// An explicit `context` window is honored when it fits, even with 3+ separated blocks.
    #[tokio::test]
    async fn explicit_context_honored_for_three_or_more_blocks() {
        let mut body = String::new();
        for line in 1..=120 {
            if matches!(line, 20 | 60 | 100) {
                body.push_str(&format!("line {line:03} needle\n"));
            } else {
                body.push_str(&format!("line {line:03} plain\n"));
            }
        }
        let (_dir, ctx) = tree(vec![("f.txt".to_owned(), body.into_bytes())]).await;
        let text = grep(&ctx, json!({ "pattern": "needle", "path": "f.txt", "context": 8 })).await;
        for want in ["[lines 12-28]", "[lines 52-68]", "[lines 92-108]"] {
            assert!(text.contains(want), "missing 17-line block {want}:\n{text}");
        }
    }

    /// Each line under a block heading and each bare match row carries its own line number in the file.
    #[tokio::test]
    async fn grep_rows_carry_their_file_line_numbers() {
        let body: String = (1..=40).map(|n| format!("line {n:03} {}\n", if matches!(n, 10 | 30) { "needle" } else { "plain" })).collect();
        let (_dir, ctx) = tree(vec![("f.txt".to_owned(), body.clone().into_bytes()), ("g.txt".to_owned(), body.into_bytes())]).await;
        let blocks = grep(&ctx, json!({ "pattern": "needle", "path": "f.txt", "context": 2 })).await;
        let first = ":10 [lines 8-12]\n8\tline 008 plain\n9\tline 009 plain\n10\tline 010 needle\n11\tline 011 plain\n12\tline 012 plain";
        assert!(blocks.contains(first) && blocks.contains(":30 [lines 28-32]\n28\tline 028 plain\n29\tline 029 plain\n30\tline 030 needle"), "{blocks}");
        let single = grep(&ctx, json!({ "pattern": "needle", "path": "f.txt", "context": 0 })).await;
        assert!(single.contains("10\tline 010 needle\n30\tline 030 needle"), "{single}");
        let grouped = grep(&ctx, json!({ "pattern": "needle", "path": ".", "context": 0 })).await;
        assert!(grouped.contains(" (2 hits)\n10\tline 010 needle\n30\tline 030 needle"), "{grouped}");
    }

    /// Lines around the matches are multiplied by the sections of a call, so one of several shows them only when asked.
    #[tokio::test]
    async fn several_sections_show_matching_rows_alone_unless_the_call_asks_for_context() {
        let body: String = (1..=40).map(|n| format!("line {n:03} {}\n", if n == 10 { "needle" } else { "plain" })).collect();
        let (_dir, ctx) = tree(vec![("f.txt".to_owned(), body.clone().into_bytes()), ("g.txt".to_owned(), body.into_bytes())]).await;
        for call in [json!({ "pattern": "needle", "path": ["f.txt", "g.txt"] }), json!({ "pattern": ["needle", "line 030"], "path": "f.txt" })] {
            let text = grep(&ctx, call.clone()).await;
            assert!(text.contains("line 010 needle") && !text.contains("line 009"), "{text}");
            for (key, value) in [("context", json!(1)), ("-B", json!(1)), ("output_mode", json!("content_with_context"))] {
                let mut asked = call.clone();
                asked[key] = value;
                let text = grep(&ctx, asked).await;
                assert!(text.contains("line 009"), "{key}: {text}");
            }
        }
        for path in [json!("f.txt"), json!(["f.txt"])] {
            let text = grep(&ctx, json!({ "pattern": "needle", "path": path })).await;
            assert!(text.contains("line 002") && text.contains("line 022"), "{text}");
        }
    }

    /// Binary files are reported (named on explicit path, counted in directory search) with `text:true` hint.
    #[tokio::test]
    async fn binary_file_reported_for_directory_and_explicit_path() {
        let (_dir, ctx) = tree(vec![("bin.dat".to_owned(), b"needle before\n\x00binary\n".to_vec()), ("plain.txt".to_owned(), b"nothing\n".to_vec())]).await;

        let explicit = grep(&ctx, json!({ "pattern": "needle", "path": "bin.dat" })).await;
        assert!(explicit.contains("bin.dat") && explicit.contains("binary file matches") && explicit.contains("text:true"), "{explicit}");

        let dir_text = grep(&ctx, json!({ "pattern": "needle", "path": "." })).await;
        assert!(dir_text.contains("[1 binary file(s) skipped; text:true searches them]"), "{dir_text}");

        let forced = grep(&ctx, json!({ "pattern": "needle", "path": "bin.dat", "text": true })).await;
        assert!(forced.contains("needle before"), "{forced}");
    }

    /// UTF-16LE and UTF-16BE BOM files render readable context lines.
    #[tokio::test]
    async fn utf16_file_renders_readable_context() {
        let sample = "line one\nhas needle utf16 here\nline three\n";
        let mut le = vec![0xFFu8, 0xFE];
        let mut be = vec![0xFEu8, 0xFF];
        for unit in sample.encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
            be.extend_from_slice(&unit.to_be_bytes());
        }
        let (_dir, ctx) = tree(vec![("u16le.txt".to_owned(), le), ("u16be.txt".to_owned(), be)]).await;
        for name in ["u16le.txt", "u16be.txt"] {
            let text = grep(&ctx, json!({ "pattern": "needle", "path": name })).await;
            assert!(
                text.contains("line one") && text.contains("has needle utf16 here") && text.contains("line three") && text.contains("[lines 1-3]"),
                "{name}: {text}"
            );
            assert!(!text.contains('\u{FFFD}') && !text.contains('\0'), "{name}: garbled output: {text:?}");
        }
    }

    /// `-i` is exposed in `grep.json`'s schema and works when args are filtered against the spec.
    #[tokio::test]
    async fn dash_i_exposed_in_spec_and_matches_both_cases() {
        let tool = GrepTool::new();
        let props = tool.spec().input_schema["properties"].as_object().expect("properties object");
        assert_eq!(props.get("-i").and_then(|v| v.get("type")).and_then(JsonValue::as_str), Some("boolean"));

        let (_dir, ctx) = tree(vec![("a.txt".to_owned(), b"NEEDLE upper\nneedle lower\n".to_vec())]).await;
        let raw = json!({ "pattern": "needle", "path": "a.txt", "context": 0, "-i": true });
        let filtered: serde_json::Map<String, JsonValue> =
            raw.as_object().unwrap().iter().filter(|(k, _)| props.contains_key(*k)).map(|(k, v)| (k.clone(), v.clone())).collect();
        let (failed, folded) = text_of(tool.call(&ctx, JsonValue::Object(filtered)).await);
        assert!(!failed, "{folded}");
        assert!(folded.contains("NEEDLE upper") && folded.contains("needle lower"), "{folded}");

        let sensitive = grep(&ctx, json!({ "pattern": "needle", "path": "a.txt", "context": 0 })).await;
        assert!(!sensitive.contains("NEEDLE upper") && sensitive.contains("needle lower"), "{sensitive}");
    }

    /// Files beside a folder of their name (`a/huge.txt`, `a-b/hit.txt`, `a.txt`):
    /// bare `context:0 limit:0` pagination delivers every row once, the files and each one's rows in sorted order.
    #[tokio::test]
    async fn broad_bare_limit_zero_out_of_order_dirs_preserves_order_and_has_no_skips_or_duplicates() {
        let huge: String = (0..1_200).map(|i| format!("needle dir_{i:04} {}\n", "p".repeat(70))).collect();
        let dash: String = (0..3).map(|i| format!("needle dash_{i:04} {}\n", "q".repeat(70))).collect();
        let dot: String = (0..3).map(|i| format!("needle dot_{i:04} {}\n", "r".repeat(70))).collect();
        let (_dir, ctx) =
            tree(vec![("a/huge.txt".to_owned(), huge.into_bytes()), ("a-b/hit.txt".to_owned(), dash.into_bytes()), ("a.txt".to_owned(), dot.into_bytes())])
                .await;
        let pages = follow(&ctx, json!({ "pattern": "needle", "path": ".", "context": 0, "limit": 0 })).await;
        assert!(pages.len() >= 2, "1206 rows must span multiple byte-capped pages");
        let mut seen: Vec<String> = pages
            .iter()
            .flat_map(|p| {
                p.lines().filter_map(|l| {
                    let (_, rest) = l.split_once("needle ")?;
                    let token = rest.split_whitespace().next()?;
                    Some(token.to_owned())
                })
            })
            .collect();
        let mut expected = Vec::with_capacity(1_206);
        for i in 0..3 {
            expected.push(format!("dash_{i:04}"));
        }
        for i in 0..3 {
            expected.push(format!("dot_{i:04}"));
        }
        for i in 0..1_200 {
            expected.push(format!("dir_{i:04}"));
        }
        let first: Vec<&str> = pages[0].lines().filter(|l| l.starts_with("# ")).collect();
        assert!(first[0].contains("a/huge.txt"), "{first:?}");
        // Each file's rows are in order; a grouped page shows the first rows of all of them before the rest of any.
        for file in ["dash_", "dot_", "dir_"] {
            assert!(seen.iter().filter(|id| id.starts_with(file)).is_sorted(), "{file}");
        }
        seen.sort_unstable();
        expected.sort_unstable();
        assert_eq!(seen, expected, "zero skips and zero duplicates");
    }
}
