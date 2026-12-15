//! grep continuation and path-list hints: what a capped answer promises, followed to the end, and what a joined-path hint
//! tells each tool's caller to do, run against the tool it names.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the tests build real work trees with blocking filesystem calls")]

use std::collections::BTreeMap;
use std::sync::Arc;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::tool::*;
use mixdog_protocol::JsonValue;

use super::common::grep_max_bytes;
use super::grep_context::context_max_bytes;
use super::tests::{context_seeded_local, text_of};
use super::{GlobTool, GrepTool, ListTool};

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

/// Follows a single-section call's cursor to its end: every page within the cap, none carrying Node's cap footer; the pages.
async fn follow(ctx: &ToolContext, input: JsonValue) -> Vec<String> {
    let (mut pages, mut offset) = (Vec::new(), input["offset"].as_u64().unwrap_or(0) as usize);
    for _ in 0..200 {
        let mut call = input.clone();
        call["offset"] = JsonValue::from(offset);
        let text = grep(ctx, call).await;
        assert!(text.len() <= grep_max_bytes() + 400, "a page of {} bytes passes the cap", text.len());
        assert!(!text.contains("[output capped at") && !text.contains("narrow: run one pattern/path"), "{text}");
        let next = cursor(&text);
        pages.push(text);
        match next {
            Some(next) => {
                assert!(next > offset, "the cursor must advance past {offset}, was {next}");
                offset = next;
            }
            None => return pages,
        }
    }
    panic!("the cursor never ended");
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
    let files = (0..2000).map(|i| (format!("d/file_with_a_long_name_{i:04}.txt"), b"needle\n".to_vec())).collect();
    let (_dir, ctx) = tree(files).await;
    for mode in ["files", "count"] {
        let pages = follow(&ctx, serde_json::json!({ "pattern": "needle", "mode": mode, "path": "d", "limit": 0 })).await;
        assert!(pages.len() >= 2, "{mode}: 2000 long rows pass one page");
        let mut rows = BTreeMap::new();
        for line in pages.iter().flat_map(|p| p.lines()) {
            if let Some(at) = line.find("file_with_a_long_name_") {
                *rows.entry(line[at..at + 26].to_owned()).or_insert(0) += 1;
            }
        }
        assert_eq!(rows.len(), 2000, "{mode}: every file");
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
        let pages = follow_footers(&ctx, serde_json::json!({ "pattern": patterns, "path": ["a", "b"], "context": 0, "limit": 0 })).await;
        assert!(pages.len() > 1, "400 rows of ~90 bytes pass a section's share of the cap");
        assert!(pages[0].contains("# grep a") && pages[0].contains("# grep b"), "a cut section does not hold back the next: {}", pages[0]);
        assert!(pages.iter().all(|p| p.starts_with("# grep ")), "every page restores its section header");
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

/// Follows every section cursor of a fan-out to its end: the pages, each section within the cap and none carrying Node's
/// narrowing advice.
async fn follow_footers(ctx: &ToolContext, call: JsonValue) -> Vec<String> {
    static CURSOR: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"Continue with same grep call \+ (\{[^\n]*\})\]").unwrap());
    let is_context =
        call.get("mode").and_then(JsonValue::as_str).unwrap_or("content") == "content" && call.get("context").and_then(JsonValue::as_u64) != Some(0);
    let cap = if is_context { context_max_bytes() } else { grep_max_bytes() };
    let count = |key: &str| call.get(key).and_then(JsonValue::as_array).map_or(1, Vec::len);
    let sections = count("path") * count("pattern");
    let mut pages = Vec::new();
    let mut calls = std::collections::VecDeque::from([call.clone()]);
    while let Some(next) = calls.pop_front() {
        assert!(pages.len() < 200, "the cursors never ended");
        let text = grep(ctx, next.clone()).await;
        let room = if next.get("section").is_some() { 1 } else { sections };
        assert!(text.len() <= (cap + 400) * room, "{} bytes for {room} section(s) (cap {cap})", text.len());
        assert!(!text.contains("pass offset to page each section") && !text.contains("narrow: run one pattern/path per call"), "{text}");
        for found in CURSOR.captures_iter(&text) {
            let patch: JsonValue = serde_json::from_str(&found[1]).expect("the footer's cursor is JSON");
            let mut resumed = call.clone();
            for (k, v) in patch.as_object().unwrap() {
                resumed.as_object_mut().unwrap().insert(k.clone(), v.clone());
            }
            calls.push_back(resumed);
        }
        // No section cursor: the sections stopped at the result limit together, and one offset continues them all.
        if !CURSOR.is_match(&text)
            && let Some(offset) = cursor(&text)
        {
            let mut resumed = next.clone();
            resumed["offset"] = JsonValue::from(offset);
            calls.push_back(resumed);
        }
        pages.push(text);
    }
    pages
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
    let pages = follow_footers(&ctx, serde_json::json!({ "pattern": "needle", "path": ["a", "b", "c", "d"], "context": 0, "limit": 5 })).await;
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
    let pages = follow_footers(&ctx, serde_json::json!({ "pattern": "hit", "path": paths })).await;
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

/// One section whose first match is too large for the cap and which has a small one after it: the answer names the large
/// match and gives the call that goes on after it, and that call delivers the small match once.
#[tokio::test]
async fn an_oversized_first_match_of_one_section_is_named_and_the_small_one_after_it_is_continued() {
    // A line the printer keeps whole (500 grapheme clusters) yet far over the cap: each cluster is a letter and 150 accents.
    let huge = format!("needle idz000 {}\n", format!("a{}", "\u{301}".repeat(150)).repeat(200));
    let content = format!("{huge}needle ids001 small\n").into_bytes();
    let (_dir, ctx) = tree(vec![("x.txt".to_owned(), content)]).await;
    let pages = follow_footers(&ctx, serde_json::json!({ "pattern": "needle", "path": "x.txt", "context": 0, "limit": 0 })).await;
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert!(pages[0].contains("alone is larger than the") && pages[0].contains("Continue with same grep call +"), "{}", pages[0]);
    assert!(!pages[0].contains("ids001") && pages[1].contains("ids001"), "the small match is in the page after the notice: {pages:?}");
    assert_eq!(pages.iter().filter(|p| p.contains("ids001")).count(), 1, "once");
}

/// A capped file list over several paths continues the answer the call gave: the combined scan's order (by path), not the
/// newest-first order of one path's own list, and every file once across the cursors.
#[tokio::test]
async fn a_capped_file_list_over_paths_keeps_the_combined_scans_order() {
    let names = |d: &str| (0..200).map(|i| format!("{d}/file_with_a_rather_long_name_{}_{i:03}.txt", "x".repeat(100))).collect::<Vec<_>>();
    let files = ["f1", "f2", "f3"].iter().flat_map(|d| names(d)).map(|n| (n, b"needle\n".to_vec())).collect();
    let (_dir, ctx) = tree(files).await;
    // Later names are newer, so a newest-first list would run backwards.
    let epoch = std::time::SystemTime::UNIX_EPOCH;
    for (at, name) in ["f1", "f2", "f3"].iter().flat_map(|d| names(d)).enumerate() {
        let file = std::fs::File::options().write(true).open(ctx.cwd.as_path().join(&name)).unwrap();
        file.set_modified(epoch + std::time::Duration::from_secs(1_000_000 + at as u64)).unwrap();
    }
    let pages = follow_footers(&ctx, serde_json::json!({ "pattern": "needle", "mode": "files", "path": ["f1", "f2", "f3"], "limit": 0 })).await;
    assert!(pages.len() >= 2, "{} page(s): 200 long rows pass a section's share of the cap", pages.len());
    for dir in ["f1", "f2", "f3"] {
        let shown: Vec<String> =
            pages.iter().flat_map(|p| p.lines()).filter(|l| l.contains(&format!("{dir}/file_with_a_rather_long_name_"))).map(|l| l.trim().to_owned()).collect();
        assert_eq!(shown, names(dir), "{dir}: its files in the scan's order, each once");
    }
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
    let pages = follow_footers(&ctx, serde_json::json!({ "pattern": "needle", "path": ["a", "b", "c"], "context": 0, "limit": 0 })).await;
    assert!(pages.iter().any(|p| p.contains("alone is larger than the")), "the large result is named: {pages:?}");
    let mut counts = token_counts(&pages);
    // The named result is read by its window (its own text may be named once); every other row is shown once, those after it
    // included.
    assert!(counts.remove("idb999").unwrap_or(1) <= 1);
    let expected: Vec<&str> = vec!["ida000", "ida001", "idb000", "idb001", "idb002", "idc000", "idc001"];
    assert_eq!(counts.keys().map(String::as_str).collect::<Vec<_>>(), expected, "{counts:?}");
    assert!(counts.values().all(|n| *n == 1), "no row twice: {counts:?}");
}

/// A result that alone passes the cap is named with the exact read, not skipped by a cursor.
#[test]
fn a_result_too_large_for_the_cap_is_named_and_no_cursor_skips_it() {
    let notice = super::search::oversize_notice(5120, 7, "src/big.rs:41:needle", Some(("src/big.rs".to_owned(), 41)));
    assert!(notice.contains("result 7 alone is larger") && notice.contains("src/big.rs:41"), "{notice}");
    assert!(notice.contains("\"file_path\":\"src/big.rs\"") && notice.contains("\"offset\":38"), "{notice}");
    assert!(!notice.contains("for the rest") && !notice.contains("section"), "{notice}");
}

/// A joined path list is repaired for the tool that printed it, and the repair runs: grep takes an array, list and glob one
/// base per call. A name that merely contains a space or a comma is no evidence of a list.
#[tokio::test]
async fn a_joined_path_list_is_repaired_for_the_tool_that_printed_it_and_the_repair_runs() {
    let (_dir, ctx) = tree(vec![("a/x.txt".to_owned(), b"x\n".to_vec()), ("b/y.txt".to_owned(), b"x\n".to_vec())]).await;
    let grep_says = text_of(GrepTool::new().call(&ctx, serde_json::json!({ "pattern": "x", "path": "a b" })).await).1;
    assert!(grep_says.contains(r#"grep takes an array for that: path: ["a","b"]"#), "{grep_says}");
    let both = grep(&ctx, serde_json::json!({ "pattern": "x", "path": ["a", "b"] })).await;
    assert!(both.contains("x.txt") && both.contains("y.txt"), "{both}");
    // A list written inside one string without quotes is the array it spells.
    let bracketed = grep(&ctx, serde_json::json!({ "pattern": "x", "path": "[a/x.txt, b/y.txt]" })).await;
    assert!(bracketed.contains("x.txt") && bracketed.contains("y.txt"), "{bracketed}");
    let list_says = text_of(ListTool::new().call(&ctx, serde_json::json!({ "path": "a, b" })).await).1;
    assert!(list_says.contains("list takes one path per call: list \"a\", \"b\""), "{list_says}");
    let listed = text_of(ListTool::new().call(&ctx, serde_json::json!({ "path": "a" })).await).1;
    assert!(listed.contains("x.txt"), "{listed}");
    let glob_says = text_of(GlobTool::new().call(&ctx, serde_json::json!({ "pattern": "*.txt", "path": "a b" })).await).1;
    assert!(glob_says.contains("glob takes one base path per call: use \"a\", \"b\""), "{glob_says}");
    let globbed = text_of(GlobTool::new().call(&ctx, serde_json::json!({ "pattern": "*.txt", "path": "a" })).await).1;
    assert!(globbed.contains("x.txt"), "{globbed}");
    // No part exists: no claim of a list.
    for text in [
        text_of(GrepTool::new().call(&ctx, serde_json::json!({ "pattern": "x", "path": "no such, thing" })).await).1,
        text_of(ListTool::new().call(&ctx, serde_json::json!({ "path": "no such, thing" })).await).1,
        text_of(GlobTool::new().call(&ctx, serde_json::json!({ "pattern": "*", "path": "no such, thing" })).await).1,
    ] {
        assert!(!text.contains("several paths"), "{text}");
    }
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

/// A footer names the limit that cut the page: the result limit when `limit` did, not a byte cap the output never neared.
#[tokio::test]
async fn a_footer_names_the_limit_that_cut_the_page() {
    let (_dir, ctx) = tree(vec![("a/x.txt".to_owned(), rows('a', 6, 0)), ("b/x.txt".to_owned(), rows('b', 6, 0))]).await;
    let text = grep(&ctx, serde_json::json!({ "pattern": "needle", "path": ["a", "b"], "context": 0, "limit": 2, "section": 1 })).await;
    let footer = text.rsplit_once("\n[").map(|(_, f)| f).unwrap_or_default();
    assert!(footer.starts_with("result limit 2 reached"), "{text}");
    assert!(!text.contains("response limit"), "{text}");
}

/// A single-section answer cut to fit the byte cap names that cap, as a section of a compound one does.
#[tokio::test]
async fn a_single_section_cut_by_the_byte_cap_names_the_cap() {
    let (_dir, ctx) = tree(vec![("a/x.txt".to_owned(), rows('a', 200, 400))]).await;
    let text = grep(&ctx, serde_json::json!({ "pattern": "needle", "path": "a", "context": 0 })).await;
    assert!(text.contains("response limit"), "{text}");
}

mod grep_audit_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use mixdog_core_api::domain::common::{AbsPath, EventSource};
    use mixdog_core_api::domain::fs::{
        DirEntry, FileBytes, FileService, FileStat, FsError, LocatorStat, ReadRange, SearchMatch, SearchRequest, WalkRequest, WriteRequest,
    };
    use mixdog_core_api::domain::tool::Tool;
    use mixdog_protocol::JsonValue;
    use mixdog_rt::{DurabilityIo, InteractiveIo, MaintenanceIo};
    use serde_json::json;

    use super::super::GrepTool;
    use super::super::common::grep_max_bytes;
    use super::super::grep_context::{context_max_bytes, thread_alloc_count};
    use super::super::tests::{context_seeded_local, text_of};
    use super::{cursor, follow, follow_footers, grep, rows, tree};

    /// Context paging drops a file-order suffix so following the cursor over ranked alternatives never skips or
    /// duplicates any match.
    #[tokio::test]
    async fn context_paging_never_skips_ranked_matches() {
        let mut body = String::new();
        for i in 0..600 {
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
        let mut pages = Vec::new();
        let mut offset = 0usize;
        for _ in 0..40 {
            let text = grep(&ctx, json!({ "pattern": "common c|rare r", "path": "f.txt", "offset": offset })).await;
            let next = cursor(&text);
            pages.push(text);
            match next {
                Some(n) => {
                    assert!(n > offset, "cursor must advance past {offset}, got {n}");
                    offset = n;
                }
                None => break,
            }
        }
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
        let expected: Vec<String> = (0..600).map(|i| format!("c{i:03}")).chain((0..3).map(|i| format!("r{i:03}"))).collect();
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

    #[tokio::test]
    async fn broad_auto_search_shows_one_source_row_per_file_and_every_other_match_number() {
        let files = (0..9).map(|i| (format!("file{i}.txt"), format!("before\n  common {i}\nother\n  common again {i}\nafter\n").into_bytes())).collect();
        let (_dir, ctx) = tree(files).await;
        let pages = follow(&ctx, json!({ "pattern": "common", "limit": 8 })).await;
        assert_eq!(pages.len(), 3, "{pages:?}");
        for (i, page) in pages.iter().enumerate() {
            assert!(!page.contains("before") && !page.contains("again") && !page.contains("after"), "{page}");
            for file in i * 4..(i * 4 + 4).min(9) {
                assert!(page.contains(&format!("file{file}.txt\n2\t  common {file}\n[also lines: 4]")), "{page}");
            }
        }
        let narrow = grep(&ctx, json!({ "pattern": "common", "path": "file0.txt" })).await;
        assert!(narrow.contains("1\tbefore") && narrow.contains("5\tafter"), "{narrow}");
        let explicit = grep(&ctx, json!({ "pattern": "common", "context": 1 })).await;
        assert_eq!(explicit.matches("1\tbefore").count(), 9, "{explicit}");
        let bare = grep(&ctx, json!({ "pattern": "common", "context": 0 })).await;
        assert_eq!(bare.matches("4\t  common again").count(), 9, "{bare}");
    }

    #[tokio::test]
    async fn automatic_context_narrows_multiple_hits_and_respects_each_explicit_side() {
        let body: String = (1..=60).map(|i| format!("row {i} {}\n", if matches!(i, 12 | 42) { "needle" } else { "plain" })).collect();
        let (_dir, ctx) = tree(vec![("file.txt".to_owned(), body.into_bytes())]).await;
        let one = grep(&ctx, json!({ "pattern": "12 needle" })).await;
        let many = grep(&ctx, json!({ "pattern": "needle" })).await;
        assert!(one.contains("[lines 4-24]"), "{one}");
        assert!(many.contains("[lines 10-14]") && many.contains("[lines 40-44]"), "{many}");
        assert_eq!(many.matches("file.txt").count(), 1, "{many}");
        let before = grep(&ctx, json!({ "pattern": "needle", "-B": 3 })).await;
        assert!(before.contains("[lines 9-12]") && before.contains("[lines 39-42]"), "{before}");
        let after = grep(&ctx, json!({ "pattern": "needle", "context": 1, "-A": 3 })).await;
        assert!(after.contains("[lines 11-15]") && after.contains("[lines 41-45]"), "{after}");
        let sections = grep(&ctx, json!({ "pattern": ["12 needle", "needle"], "-A": 1 })).await;
        assert_eq!(sections.matches("12 needle\n").count(), 1, "{sections}");
        assert!(sections.contains("file.txt:42 [lines 42-43]"), "{sections}");
    }

    #[tokio::test]
    async fn only_matching_keeps_all_occurrences_on_each_paged_line_before_clipping() {
        let body = format!("{} tag12 and TAG34\nskip\ntag56!\n", "p".repeat(650));
        let (_dir, ctx) = tree(vec![("a.txt".to_owned(), body.into_bytes())]).await;
        let pages = follow(&ctx, json!({ "path": "a.txt", "pattern": "tag[0-9]+", "-i": true, "-o": true, "limit": 1 })).await;
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert_eq!(pages[0].lines().next(), Some("1\ttag12\tTAG34"));
        assert_eq!(pages[1], "3\ttag56");
        let by_pattern = grep(&ctx, json!({ "pattern": ["tag12", "TAG34"], "-o": true })).await;
        assert!(by_pattern.contains("a.txt:1:tag12") && by_pattern.contains("a.txt:1:TAG34"), "{by_pattern}");
        let lookahead = grep(&ctx, json!({ "path": "a.txt", "pattern": "tag(?=56)", "-o": true })).await;
        assert_eq!(lookahead, "3\ttag");
        let spanning = grep(&ctx, json!({ "path": "a.txt", "pattern": "34\\nsk", "multiline": true, "-o": true })).await;
        assert_eq!(spanning, "1\t34\n2\tsk");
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

    /// Explicit `limit > 40` is unclamped with `context:0`, and reports when clamped to 40 in context mode.
    #[tokio::test]
    async fn limit_above_40_unclamped_for_bare_and_noted_for_context() {
        let body: String = (0..100).map(|i| format!("needle {i:03}\n")).collect();
        let (_dir, ctx) = tree(vec![("f.txt".to_owned(), body.into_bytes())]).await;

        let bare = grep(&ctx, json!({ "pattern": "needle", "path": "f.txt", "context": 0, "limit": 100 })).await;
        assert_eq!(bare.matches("needle ").count(), 100, "{bare}");
        assert!(!bare.contains("clamped"), "{bare}");

        let with_ctx = grep(&ctx, json!({ "pattern": "needle", "path": "f.txt", "limit": 100 })).await;
        assert!(with_ctx.contains("[limit clamped from 100 to 40 in context mode]"), "{with_ctx}");
    }

    /// `mode:count` total covers all matched files, not only the current page.
    #[tokio::test]
    async fn count_mode_total_covers_all_matched_files() {
        let files: Vec<(String, Vec<u8>)> = (0..7).map(|i| (format!("f{i}.txt"), "needle\n".repeat(i + 1).into_bytes())).collect();
        let (_dir, ctx) = tree(files).await;
        let text = grep(&ctx, json!({ "pattern": "needle", "mode": "count", "limit": 2 })).await;
        assert!(text.contains("[2 of 7 shown; offset:2 for the rest]"), "{text}");
        assert!(text.contains("[total 28 matches across 7 files]"), "{text}");
    }

    /// Finding 9: both context mode and bare mode (`context:0`) enforce the output cap.
    #[tokio::test]
    async fn finding_09_context_and_bare_modes_stay_within_the_cap() {
        let mut ctx_body = String::new();
        for i in 0..160 {
            ctx_body.push_str(&format!("needle id{i:03} {}\n", "x".repeat(520)));
            for _ in 0..20 {
                ctx_body.push_str("filler\n");
            }
        }
        let bare_body: String = (0..1000).map(|i| format!("needle b{i:03} {}\n", "y".repeat(90))).collect();
        let (_dir, ctx) = tree(vec![("ctx.txt".to_owned(), ctx_body.into_bytes()), ("bare.txt".to_owned(), bare_body.into_bytes())]).await;

        assert_eq!(context_max_bytes(), 48 * 1024);
        let out = GrepTool::new().call(&ctx, json!({ "pattern": "needle", "path": "ctx.txt" })).await.unwrap();
        assert_eq!(out.meta.as_ref().unwrap()["complete"], json!(false));
        let (_, text) = text_of(Ok(out));
        assert!(text.len() <= context_max_bytes() + 400, "len={}", text.len());
        assert!(text.contains("offset:") || text.contains("response limit"), "{text}");

        let bare = grep(&ctx, json!({ "pattern": "needle", "path": "bare.txt", "context": 0, "limit": 0 })).await;
        assert!(bare.len() <= grep_max_bytes() + 400, "bare len={}", bare.len());
        assert!(bare.contains("response limit"), "{bare}");
    }

    /// The continuation footer stays compact and does not grow with the number of paths or patterns.
    #[tokio::test]
    async fn compact_continue_footer_does_not_grow_with_args() {
        let files: Vec<(String, Vec<u8>)> = (0..6).map(|i| (format!("p{i}/x.txt"), rows((b'a' + i as u8) as char, 120, 200))).collect();
        let (_dir, ctx) = tree(files).await;

        let small = grep(&ctx, json!({ "pattern": ["needle", "other1"], "path": ["p0", "p1"], "context": 0, "limit": 0 })).await;
        let large = grep(
            &ctx,
            json!({
                "pattern": ["needle", "other1", "other2", "other3", "other4", "other5"],
                "path": ["p0", "p1", "p2", "p3", "p4", "p5"],
                "context": 0,
                "limit": 0,
            }),
        )
        .await;
        fn footer(s: &str) -> &str {
            s.lines().rev().find(|line| line.contains("Continue with same grep call + ")).unwrap_or_default()
        }
        let (f_small, f_large) = (footer(&small), footer(&large));
        assert!(f_small.contains("Continue with same grep call + "), "{f_small}");
        assert!(f_large.contains("Continue with same grep call + "), "{f_large}");
        assert!(!f_large.contains("other5") && !f_large.contains("p5"), "footer repeated args: {f_large}");
        assert!(f_large.len() <= f_small.len() + 20 && f_large.len() < 200, "small={} large={}: {f_large}", f_small.len(), f_large.len());
    }

    /// A pattern whose matches were all shown under an earlier pattern stays visible with its count.
    #[tokio::test]
    async fn deduped_pattern_section_keeps_summary_count() {
        let (_dir, ctx) = tree(vec![("a.txt".to_owned(), b"needle crlf one\nneedle crlf two\n".to_vec())]).await;
        for extra in [json!({ "context": 0 }), json!({})] {
            let mut args = json!({ "pattern": ["needle crlf", "crlf", "zzznomatch"], "path": "a.txt" });
            for (k, v) in extra.as_object().unwrap() {
                args.as_object_mut().unwrap().insert(k.clone(), v.clone());
            }
            let text = grep(&ctx, args).await;
            assert!(text.contains("# grep pattern:\"crlf\""), "crlf section vanished:\n{text}");
            assert!(text.contains("shown above)"), "missing dedup summary:\n{text}");
            assert!(text.contains("(no matches) patterns=[\"zzznomatch\"]"), "{text}");
        }
    }

    /// Multiline matching is explicit opt-in via `multiline:true`; `\n` is refused in single-line mode and `.` does
    /// not cross lines.
    #[tokio::test]
    async fn multiline_is_explicit_opt_in() {
        let tool = GrepTool::new();
        let props = tool.spec().input_schema["properties"].as_object().expect("properties object");
        assert_eq!(props.get("multiline").and_then(|v| v.get("type")).and_then(JsonValue::as_str), Some("boolean"));

        let (_dir, ctx) = tree(vec![("a.txt".to_owned(), b"alpha\nbeta\ngamma\n".to_vec())]).await;
        let single_dot = grep(&ctx, json!({ "pattern": "alpha.*gamma", "path": "a.txt", "context": 0 })).await;
        assert_eq!(single_dot, "(no matches)", "without multiline:true, . must not cross lines");

        let (failed, single_nl) = text_of(tool.call(&ctx, json!({ "pattern": "alpha\\nbeta", "path": "a.txt", "context": 0 })).await);
        assert!(failed && single_nl.contains("regex parse error"), "without multiline:true, \\n must be refused: {single_nl}");

        let multi = grep(&ctx, json!({ "pattern": "alpha\\n.*gamma", "path": "a.txt", "context": 0, "multiline": true })).await;
        assert!(multi.contains("alpha") && multi.contains("gamma"), "multiline:true must match across lines: {multi}");
    }

    /// A pattern containing `\n` without `multiline:true` explains how to fix the call, while a genuine syntax error
    /// does not falsely suggest `multiline:true`.
    #[tokio::test]
    async fn newline_pattern_without_multiline_guides_to_multiline_true() {
        let tool = GrepTool::new();
        let (_dir, ctx) = tree(vec![("a.txt".to_owned(), b"alpha\nbeta\n".to_vec())]).await;

        let (failed, nl_err) = text_of(tool.call(&ctx, json!({ "pattern": "alpha\\nbeta", "path": "a.txt", "context": 0 })).await);
        assert!(failed, "{nl_err}");
        assert!(nl_err.contains("regex parse error") && nl_err.contains("multiline:true"), "{nl_err}");

        let (failed, syntax_err) = text_of(tool.call(&ctx, json!({ "pattern": "alpha\\nbeta(", "path": "a.txt", "context": 0 })).await);
        assert!(failed, "{syntax_err}");
        assert!(syntax_err.contains("regex parse error") && !syntax_err.contains("multiline:true"), "{syntax_err}");
    }

    /// A `path` string that parses as a JSON array of strings is treated as that array; a malformed JSON array string
    /// returns a clear error naming the expected form; literal bracketed names stay untouched.
    #[tokio::test]
    async fn stringified_json_array_path_repaired() {
        let (_dir, ctx) = tree(vec![
            ("a/x.txt".to_owned(), b"needle in a\n".to_vec()),
            ("b/y.txt".to_owned(), b"needle in b\n".to_vec()),
            ("[id]/z.txt".to_owned(), b"needle in bracket\n".to_vec()),
        ])
        .await;
        let text = grep(&ctx, json!({ "pattern": "needle", "path": "[\"a/x.txt\", \"b/y.txt\"]", "context": 0 })).await;
        assert!(text.contains("needle in a") && text.contains("needle in b"), "{text}");
        assert!(!text.contains("ENOENT"), "{text}");

        let bracket = grep(&ctx, json!({ "pattern": "needle", "path": "[id]", "context": 0 })).await;
        assert!(bracket.contains("needle in bracket"), "{bracket}");

        let malformed = "[\"C:\\a\\x.txt\", \"C:\\b\\y.txt\"]";
        let (failed, err_text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "needle", "path": malformed, "context": 0 })).await);
        assert!(failed, "malformed JSON array string must error, got: {err_text}");
        assert!(err_text.contains("not a valid JSON array") && err_text.contains("JSON array of path strings"), "{err_text}");
    }

    /// Small `limit` over >200 matches does not emit a spurious anchor-cap warning; a request past the cap does.
    #[tokio::test]
    async fn no_spurious_anchor_cap_warning_for_small_limit() {
        let medium: String = (0..300).map(|i| format!("needle {i:03}\n")).collect();
        let large: String = (0..4_050).map(|i| format!("needle {i:04}\n")).collect();
        let (_dir, ctx) = tree(vec![("m.txt".to_owned(), medium.into_bytes()), ("big.txt".to_owned(), large.into_bytes())]).await;

        let out = GrepTool::new().call(&ctx, json!({ "pattern": "needle", "path": "m.txt", "limit": 30 })).await.unwrap();
        assert_eq!(out.meta.as_ref().unwrap()["complete"], json!(true));
        let (_, small_page) = text_of(Ok(out));
        assert!(!small_page.contains("[warning] anchor output capped"), "{small_page}");

        let uncapped = grep(&ctx, json!({ "pattern": "needle", "path": "big.txt", "limit": 0 })).await;
        assert!(uncapped.contains("[warning] anchor output capped at 4000 matches"), "{uncapped}");
    }

    struct CountingSearchService {
        inner: Arc<dyn FileService>,
        searches: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl FileService for CountingSearchService {
        async fn stat(&self, lane: InteractiveIo, path: AbsPath) -> Result<FileStat, FsError> {
            self.inner.stat(lane, path).await
        }
        async fn stat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
            self.inner.stat_for_locator(lane, path).await
        }
        async fn lstat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
            self.inner.lstat_for_locator(lane, path).await
        }
        async fn read(&self, lane: InteractiveIo, path: AbsPath, range: ReadRange) -> Result<FileBytes, FsError> {
            self.inner.read(lane, path, range).await
        }
        async fn list_dir(&self, lane: InteractiveIo, path: AbsPath) -> Result<Vec<DirEntry>, FsError> {
            self.inner.list_dir(lane, path).await
        }
        async fn write(&self, lane: DurabilityIo, request: WriteRequest) -> Result<FileStat, FsError> {
            self.inner.write(lane, request).await
        }
        async fn write_batch(&self, lane: DurabilityIo, requests: Vec<WriteRequest>) -> Result<Vec<FileStat>, FsError> {
            self.inner.write_batch(lane, requests).await
        }
        async fn create_dir(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.create_dir(lane, path, recursive).await
        }
        async fn rename(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.rename(lane, from, to, overwrite).await
        }
        async fn copy(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.copy(lane, from, to, overwrite).await
        }
        async fn remove(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.remove(lane, path, recursive).await
        }
        fn walk(&self, lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>> {
            self.inner.walk(lane, request)
        }
        fn search_text(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
            self.searches.fetch_add(1, Ordering::SeqCst);
            self.inner.search_text(lane, request)
        }
        fn search_summary(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
            self.searches.fetch_add(1, Ordering::SeqCst);
            self.inner.search_summary(lane, request)
        }
    }

    /// Clean regex parse errors without doubled prefix or `(?:` wrap, forward-slash section headers, and a single
    /// combined scan for multi-pattern automatic context.
    #[tokio::test]
    async fn clean_regex_error_forward_slash_headers_and_combined_auto_context() {
        let dir = tempfile::tempdir().unwrap();
        let root = AbsPath::new(dir.path().join("ws")).unwrap();
        let searches = Arc::new(AtomicUsize::new(0));
        let service = Arc::new(CountingSearchService { inner: Arc::new(mixdog_workspace::localfs::LocalFileService::new()), searches: searches.clone() });
        let ctx = context_seeded_local(
            &root,
            service,
            vec![("sub/a/x.txt".to_owned(), b"alpha\nbeta\ngamma\n".to_vec()), ("sub/b/y.txt".to_owned(), b"alpha\n".to_vec())],
        );

        // 1) Clean regex parse error: no doubled prefix and no internal `(?:` wrapper.
        let (failed, err_text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "needle(", "path": "sub" })).await);
        assert!(failed, "{err_text}");
        assert!(err_text.starts_with("Error: regex parse error"), "{err_text}");
        assert!(!err_text.contains("regex parse error: regex parse error"), "{err_text}");
        assert!(!err_text.contains("(?:needle("), "{err_text}");

        // 2) Forward-slash section headers for Windows backslash paths.
        if cfg!(windows) {
            let path_text = grep(&ctx, json!({ "pattern": "alpha", "path": ["sub\\a", "sub\\b"], "context": 0 })).await;
            assert!(path_text.contains("# grep sub/a") && path_text.contains("# grep sub/b"), "{path_text}");
            assert!(!path_text.contains("# grep sub\\"), "{path_text}");
        }

        // 3) Multi-pattern automatic context uses one combined scan instead of prefilter + per-pattern scans.
        searches.store(0, Ordering::SeqCst);
        let multi = grep(&ctx, json!({ "pattern": ["alpha", "beta", "gamma"], "path": "sub/a" })).await;
        assert!(
            multi.contains("# grep pattern:\"alpha\"") && multi.contains("# grep pattern:\"beta\"") && multi.contains("# grep pattern:\"gamma\""),
            "{multi}"
        );
        assert_eq!(searches.load(Ordering::SeqCst), 1, "expected 1 combined scan");
    }

    /// Out-of-order walk vs display sort (`a/huge.txt` visited before `a-b/hit.txt` and `a.txt`):
    /// bare `context:0 limit:0` pagination delivers every row once in exact sorted order.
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
        let seen: Vec<String> = pages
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
        assert_eq!(seen, expected, "exact sorted order with zero skips and zero duplicates");
    }

    /// Broad compound `context:0 limit:0` calls (multi-path, multi-pattern, and path×pattern)
    /// reuse per-section fallback scans on overflow and deliver every result once across cursors.
    #[tokio::test]
    async fn broad_bare_limit_zero_compound_sections_reuse_scans_and_deliver_every_hit_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = AbsPath::new(dir.path().join("ws")).unwrap();
        let searches = Arc::new(AtomicUsize::new(0));
        let service = Arc::new(CountingSearchService { inner: Arc::new(mixdog_workspace::localfs::LocalFileService::new()), searches: searches.clone() });
        let make =
            |tag: char, n: usize| -> Vec<u8> { (0..n).map(|i| format!("alpha beta id{tag}{i:04} {}\n", "p".repeat(60))).collect::<String>().into_bytes() };
        let ctx = context_seeded_local(
            &root,
            service,
            vec![("p0/x.txt".to_owned(), make('a', 1_500)), ("p1/x.txt".to_owned(), make('b', 1_500)), ("p2/x.txt".to_owned(), make('c', 1_500))],
        );
        let count_ids = |pages: &[String]| -> BTreeMap<String, usize> {
            let mut counts = BTreeMap::new();
            for page in pages {
                for word in
                    page.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() == 7 && w.starts_with("id") && w[3..].bytes().all(|d| d.is_ascii_digit()))
                {
                    *counts.entry(word.to_owned()).or_insert(0) += 1;
                }
            }
            counts
        };

        // 1) Multi-path single pattern (4500 hits > 4000 combined cap): overflow reuses per-path fallback scans.
        searches.store(0, Ordering::SeqCst);
        let first_paths = grep(&ctx, json!({ "pattern": "alpha", "path": ["p0", "p1", "p2"], "context": 0, "limit": 0 })).await;
        assert!(first_paths.contains("Continue with same grep call +"), "{first_paths}");
        assert!(searches.load(Ordering::SeqCst) <= 6, "expected <=6 scans (3 combined decline + 3 reused fallback), got {}", searches.load(Ordering::SeqCst));
        let pages = follow_footers(&ctx, json!({ "pattern": "alpha", "path": ["p0", "p1", "p2"], "context": 0, "limit": 0 })).await;
        let counts = count_ids(&pages);
        assert_eq!(counts.len(), 4_500);
        assert!(counts.values().all(|&n| n == 1), "no row skipped or doubled in multi-path");

        // 2) Single-path multi-pattern (1500 hits > 600 combined cap): overflow reuses per-pattern fallback scans.
        searches.store(0, Ordering::SeqCst);
        let first_pats = grep(&ctx, json!({ "pattern": ["alpha", "beta"], "path": "p0", "context": 0, "limit": 0 })).await;
        assert!(first_pats.contains("Continue with same grep call +"), "{first_pats}");
        assert_eq!(searches.load(Ordering::SeqCst), 3, "expected 1 combined decline + 2 reused per-pattern scans");
        let pages = follow_footers(&ctx, json!({ "pattern": ["alpha", "beta"], "path": "p0", "context": 0, "limit": 0 })).await;
        let counts = count_ids(&pages);
        assert_eq!(counts.len(), 1_500);
        assert!(counts.values().all(|&n| n == 2), "each line delivered once per pattern");

        // 3) Multi-path + multi-pattern (`path` × `pattern`): every line delivered once per pattern per path.
        let pages = follow_footers(&ctx, json!({ "pattern": ["alpha", "beta"], "path": ["p0", "p1"], "context": 0, "limit": 0 })).await;
        let counts = count_ids(&pages);
        assert_eq!(counts.len(), 3_000);
        assert!(counts.values().all(|&n| n == 2), "each line delivered once per (path, pattern) section");
    }

    struct PrebuiltSearchSource {
        iter: std::vec::IntoIter<SearchMatch>,
    }

    #[async_trait]
    impl EventSource<Result<SearchMatch, FsError>> for PrebuiltSearchSource {
        async fn next(&mut self) -> Option<Result<SearchMatch, FsError>> {
            self.iter.next().map(Ok)
        }
        async fn close(&mut self) {}
    }

    struct PrebuiltSearchService {
        inner: Arc<dyn FileService>,
        matches: std::sync::Mutex<Option<Vec<SearchMatch>>>,
    }

    #[async_trait]
    impl FileService for PrebuiltSearchService {
        async fn stat(&self, lane: InteractiveIo, path: AbsPath) -> Result<FileStat, FsError> {
            self.inner.stat(lane, path).await
        }
        async fn stat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
            self.inner.stat_for_locator(lane, path).await
        }
        async fn lstat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
            self.inner.lstat_for_locator(lane, path).await
        }
        async fn read(&self, lane: InteractiveIo, path: AbsPath, range: ReadRange) -> Result<FileBytes, FsError> {
            self.inner.read(lane, path, range).await
        }
        async fn list_dir(&self, lane: InteractiveIo, path: AbsPath) -> Result<Vec<DirEntry>, FsError> {
            self.inner.list_dir(lane, path).await
        }
        async fn write(&self, lane: DurabilityIo, request: WriteRequest) -> Result<FileStat, FsError> {
            self.inner.write(lane, request).await
        }
        async fn write_batch(&self, lane: DurabilityIo, requests: Vec<WriteRequest>) -> Result<Vec<FileStat>, FsError> {
            self.inner.write_batch(lane, requests).await
        }
        async fn create_dir(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.create_dir(lane, path, recursive).await
        }
        async fn rename(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.rename(lane, from, to, overwrite).await
        }
        async fn copy(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.copy(lane, from, to, overwrite).await
        }
        async fn remove(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.remove(lane, path, recursive).await
        }
        fn walk(&self, lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>> {
            self.inner.walk(lane, request)
        }
        fn search_text(&self, _lane: MaintenanceIo, _request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
            let items = self.matches.lock().unwrap().take().unwrap_or_default();
            Box::new(PrebuiltSearchSource { iter: items.into_iter() })
        }
        fn search_summary(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
            self.inner.search_summary(lane, request)
        }
    }

    /// Broad `context:0 limit:0` over 20,000 streamed matches must not allocate per dropped hit or
    /// materialize oversized strings before fit is known.
    #[tokio::test]
    async fn broad_bare_limit_zero_avoids_materializing_unbounded_hits_or_strings() {
        let dir = tempfile::tempdir().unwrap();
        let root = AbsPath::new(dir.path().join("ws")).unwrap();
        let file_path = root.join("big.txt");
        let build = |n: u64| -> Vec<SearchMatch> {
            (1..=n)
                .map(|line| SearchMatch { path: file_path.clone(), line, column: 1, text: format!("needle {line:05} {}", "x".repeat(80)), count: 1 })
                .collect()
        };
        let service = Arc::new(PrebuiltSearchService {
            inner: Arc::new(mixdog_workspace::localfs::LocalFileService::new()),
            matches: std::sync::Mutex::new(Some(build(10))),
        });
        let ctx = context_seeded_local(&root, service.clone(), vec![("big.txt".to_owned(), b"needle\n".to_vec())]);
        // Warm lazy statics.
        let _ = grep(&ctx, json!({ "pattern": "needle", "path": "big.txt", "context": 0, "limit": 0 })).await;

        *service.matches.lock().unwrap() = Some(build(20_000));
        let before = thread_alloc_count();
        let text = grep(&ctx, json!({ "pattern": "needle", "path": "big.txt", "context": 0, "limit": 0 })).await;
        let allocs = thread_alloc_count() - before;

        assert!(text.len() <= grep_max_bytes() + 400, "len={}", text.len());
        assert!(text.contains("response limit") && text.contains("shown, more exist; offset:"), "{text}");
        let next = cursor(&text).expect("must emit continuation offset");
        assert!(next >= 400 && next <= 600, "unexpected page size {next}");
        let shown: Vec<usize> = text.lines().filter_map(|l| l.split_once("needle ").map(|(_, rest)| rest[..5].parse::<usize>().unwrap())).collect();
        assert_eq!(shown, (1..=next).collect::<Vec<_>>());
        // `#[async_trait] EventSource::next` boxes one future per streamed item (20,000);
        // `grep.rs` itself must not allocate per dropped hit or rebuild oversized strings.
        let extra_allocs = allocs.saturating_sub(20_000);
        assert!(
            extra_allocs < 8_000,
            "20,000 streamed matches must not allocate per dropped hit or rebuild giant strings (allocs={allocs}, extra={extra_allocs})"
        );
    }
}
