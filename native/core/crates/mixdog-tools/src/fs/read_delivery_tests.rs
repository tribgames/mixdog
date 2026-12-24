use std::collections::BTreeMap;
use std::collections::BTreeSet;

use super::*;

async fn workspace(seeds: Vec<(&str, Vec<u8>)>) -> (tempfile::TempDir, ToolContext) {
    let (dir, root) = small_dir();
    let ctx = context_seeded_local(&root, local_ctx_files(), seeds.into_iter().map(|(name, bytes)| (name.to_owned(), bytes)).collect());
    (dir, ctx)
}

async fn run(tool: &ReadTool, ctx: &ToolContext, input: JsonValue) -> String {
    text_of(tool.call(ctx, input).await).1
}

/// A delivered row's text without its `n\t` line number.
fn row_text(line: &str) -> &str {
    line.split_once('\t').filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).map_or(line, |(_, text)| text)
}

fn has_row(out: &str, row: &str) -> bool {
    out.lines().any(|l| row_text(l) == row)
}

fn lines(count: u64, row: impl Fn(u64) -> String) -> Vec<u8> {
    (1..=count).map(|i| format!("{}\n", row(i))).collect::<String>().into_bytes()
}

fn utf16(text: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in String::from_utf8(text.to_vec()).unwrap().encode_utf16() {
        out.extend(unit.to_le_bytes());
    }
    out
}

/// The window of `file` from line `offset` (1-based) for `limit` lines.
fn win(file: &str, offset: u64, limit: u64) -> JsonValue {
    serde_json::json!({ "file_path": file, "offset": offset, "limit": limit })
}

fn small() -> Vec<u8> {
    lines(3, |i| format!("a{i}"))
}

/// Reads `requests` as one batch and follows every "re-read this file with offset:O limit:L" statement of each answer, as a
/// model would, until none is left. Returns, per file, the row numbers delivered whole (`row` captures the number).
async fn follow_to_completion(ctx: &ToolContext, requests: Vec<JsonValue>, row: &str) -> BTreeMap<String, BTreeSet<u64>> {
    let note = regex::Regex::new(r"re-read this file with offset:(\d+) limit:(\d+)").unwrap();
    let header = regex::Regex::new(r"^(\S+\.txt) \[ok\]").unwrap();
    let row = regex::Regex::new(row).unwrap();
    let tool = ReadTool::new(None, None);
    let mut delivered: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
    let mut requests = requests;
    for _ in 0..40 {
        // A second entry keeps every round a batch.
        let mut batch = requests.clone();
        batch.push(win("a.txt", 1, 3));
        let out = run(&tool, ctx, serde_json::json!({ "file_path": batch })).await;
        let (mut file, mut next) = (String::new(), Vec::new());
        for line in out.lines() {
            if let Some(c) = header.captures(line) {
                file = c[1].to_owned();
                continue;
            }
            if let Some(c) = row.captures(row_text(line)) {
                delivered.entry(file.clone()).or_default().insert(c[1].parse().unwrap());
            }
            if let Some(c) = note.captures(line) {
                next.push(win(&file, c[1].parse().unwrap(), c[2].parse().unwrap()));
            }
        }
        if next.is_empty() {
            return delivered;
        }
        requests = next;
    }
    panic!("a remaining interval was never delivered");
}

fn all(range: std::ops::RangeInclusive<u64>) -> BTreeSet<u64> {
    range.collect()
}

#[tokio::test]
async fn batch_windows_separated_by_long_lines_do_not_pay_for_the_gap() {
    let file = lines(110, |i| if (6..100).contains(&i) { format!("g{i}-{}", "x".repeat(1500)) } else { format!("s{i}") });
    let (_dir, ctx) = workspace(vec![("f.txt", file)]).await;
    let out = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": [win("f.txt", 1, 5), win("f.txt", 100, 5)] })).await;
    for n in (1..=5).chain(100..=104) {
        assert!(has_row(&out, &format!("s{n}")), "row {n} missing:\n{out}");
    }
    assert!(!out.contains("NOT returned") && !out.contains("g50-"), "{out}");
}

#[tokio::test]
async fn batch_windows_that_overlap_repeat_or_arrive_unsorted_are_all_delivered() {
    let (_dir, ctx) = workspace(vec![("f.txt", lines(30, |i| format!("s{i}")))]).await;
    let windows = [win("f.txt", 20, 5), win("f.txt", 3, 4), win("f.txt", 5, 4), win("f.txt", 3, 4)];
    let out = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": windows })).await;
    for n in (3..=8).chain(20..=24) {
        assert!(has_row(&out, &format!("s{n}")), "row {n} missing:\n{out}");
    }
    assert!(!out.contains("NOT returned"), "{out}");
    let at = |row: &str| out.lines().position(|l| row_text(l) == row).unwrap();
    assert!(at("s20") < at("s3"), "the entries keep the order they were requested in:\n{out}");
}

#[tokio::test]
async fn batch_windows_of_files_of_unequal_size_overflow_and_every_remainder_can_be_followed() {
    let seeds = vec![
        ("a.txt", small()),
        ("big1.txt", lines(600, |i| format!("r{i:04}-{}", "y".repeat(194)))),
        ("big2.txt", lines(300, |i| format!("r{i:04}-{}", "y".repeat(194)))),
        ("big3.txt", lines(300, |i| format!("r{i:04}-{}", "y".repeat(194)))),
    ];
    let (_dir, ctx) = workspace(seeds).await;
    let requests = vec![win("big1.txt", 1, 600), win("big2.txt", 1, 300), win("big3.txt", 1, 300), win("a.txt", 1, 3)];
    let first = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": requests.clone() })).await;
    assert!(has_row(&first, "a1") && has_row(&first, "a3"), "the short window is delivered whole:\n{first}");
    assert!(first.matches("re-read this file with offset:").count() >= 3, "each incomplete window names its remainder:\n{first}");
    let delivered = follow_to_completion(&ctx, requests, r"^r(\d{4})-y{194}$").await;
    assert_eq!(delivered["big1.txt"], all(1..=600));
    assert_eq!(delivered["big2.txt"], all(1..=300));
    assert_eq!(delivered["big3.txt"], all(1..=300));
}

#[tokio::test]
async fn batch_windows_overlapping_past_the_budget_are_followed_to_completion() {
    let seeds = vec![("a.txt", small()), ("big.txt", lines(600, |i| format!("r{i:04}-{}", "y".repeat(194))))];
    let (_dir, ctx) = workspace(seeds).await;
    let requests = vec![win("big.txt", 1, 400), win("big.txt", 200, 400)];
    let first = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": requests.clone() })).await;
    assert!(first.contains("NOT returned") && first.contains("re-read this file with offset:"), "{first}");
    let delivered = follow_to_completion(&ctx, requests, r"^r(\d{4})-y{194}$").await;
    assert_eq!(delivered["big.txt"], all(1..=599));
}

#[tokio::test]
async fn batch_windows_of_utf8_text_end_on_whole_rows() {
    let row = |i: u64| format!("r{i:04}-{}", "é".repeat(300));
    let (_dir, ctx) = workspace(vec![("a.txt", small()), ("u8.txt", lines(300, row))]).await;
    let delivered = follow_to_completion(&ctx, vec![win("u8.txt", 1, 300)], r"^r(\d{4})-é{300}$").await;
    assert_eq!(delivered["u8.txt"], all(1..=300));
}

#[tokio::test]
async fn batch_windows_of_utf16_text_end_on_whole_rows() {
    let row = |i: u64| format!("r{i:04}-{}", "é".repeat(300));
    let (_dir, ctx) = workspace(vec![("a.txt", small()), ("u16.txt", utf16(&lines(300, row)))]).await;
    let first = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": [win("u16.txt", 1, 300), win("a.txt", 1, 3)] })).await;
    assert!(first.contains("re-read this file with offset:"), "a UTF-16 window cut by the budget names its remainder:\n{first}");
    let delivered = follow_to_completion(&ctx, vec![win("u16.txt", 1, 300)], r"^r(\d{4})-é{300}$").await;
    assert_eq!(delivered["u16.txt"], all(1..=300));
}

#[tokio::test]
async fn an_explicit_read_returns_its_body_whatever_the_session_has_seen() {
    let content = b"l1\nl2\nl3\nl4\n".to_vec();
    let (_dir, mut ctx) = workspace(vec![("a.txt", content.clone()), ("b.txt", content)]).await;
    let state = Arc::new(ReadState::new(None));
    let read = ReadTool::new(None, None).with_state(Arc::clone(&state));
    let edit = EditTool::new().with_state(Arc::clone(&state));
    ctx.thread_id = ThreadId::from("s1");
    let whole = |out: &str, rows: &[&str]| rows.iter().all(|r| has_row(out, r)) && !out.starts_with("[file unchanged");
    let full = serde_json::json!({ "file_path": "a.txt" });

    assert!(whole(&run(&read, &ctx, full.clone()).await, &["l1", "l2", "l3", "l4"]));
    assert!(whole(&run(&read, &ctx, full.clone()).await, &["l1", "l2", "l3", "l4"]), "a repeated read");
    let two = run(&read, &ctx, serde_json::json!({ "file_path": "a.txt", "limit": 2 })).await;
    assert!(whole(&two, &["l1", "l2"]) && !has_row(&two, "l3"), "a changed limit: {two}");
    let from3 = run(&read, &ctx, serde_json::json!({ "file_path": "a.txt", "offset": 3, "limit": 1 })).await;
    assert!(whole(&from3, &["l3"]) && !has_row(&from3, "l1"), "a changed offset: {from3}");
    let tail = run(&read, &ctx, serde_json::json!({ "file_path": "a.txt", "tail": 1 })).await;
    assert!(tail.contains("l4") && !tail.starts_with("[file unchanged"), "a tail: {tail}");

    run(&read, &ctx, serde_json::json!({ "file_path": "b.txt", "limit": 2 })).await;
    assert!(whole(&run(&read, &ctx, serde_json::json!({ "file_path": "b.txt" })).await, &["l1", "l2", "l3", "l4"]), "after a partial delivery");

    edit.call(&ctx, serde_json::json!({ "file_path": "a.txt", "old_string": "l2", "new_string": "L2" })).await.unwrap();
    let edited = run(&read, &ctx, full.clone()).await;
    assert!(whole(&edited, &["l1", "L2", "l3", "l4"]) && !has_row(&edited, "l2"), "read, edit, read: {edited}");
    assert!(whole(&run(&read, &ctx, full.clone()).await, &["l1", "L2", "l3", "l4"]), "and again after the edit's own read");

    state.forget_snapshots("s1");
    assert!(whole(&run(&read, &ctx, full.clone()).await, &["l1", "L2", "l3", "l4"]), "after compaction");
    ctx.thread_id = ThreadId::from("s2");
    assert!(whole(&run(&read, &ctx, full.clone()).await, &["l1", "L2", "l3", "l4"]), "in another session");
    assert!(whole(&run(&ReadTool::new(None, None), &ctx, full).await, &["l1", "L2", "l3", "l4"]), "in a separate agent");
}

fn claims_any_of(snapshot: Option<crate::fs::read_state::Snapshot>, lines: std::ops::RangeInclusive<u64>) -> bool {
    snapshot.is_some_and(|s| s.ranges.iter().any(|r| r.start <= *lines.end() && r.end.is_none_or(|e| e >= *lines.start())))
}

/// Many windows shrink each share below one row of the UTF-16 file's two touching windows (the public form counts distinct
/// files, not windows): the shared read emits no row, so neither window is delivered, reported or recorded; each says to
/// read its range separately.
#[tokio::test]
async fn batch_windows_whose_shared_read_emitted_no_row_are_not_delivered_or_recorded() {
    let wide = |i: u64| format!("r{i:04}-{}", "é".repeat(1500));
    let seeds = vec![("u16.txt", utf16(&lines(4, wide))), ("f00.txt", lines(300, |i| format!("r{i:04}-{}", "y".repeat(1500))))];
    let (_dir, mut ctx) = workspace(seeds).await;
    ctx.thread_id = ThreadId::from("zr");
    let state = Arc::new(ReadState::new(None));
    let read = ReadTool::new(None, None).with_state(Arc::clone(&state));
    let mut requests = vec![win("u16.txt", 1, 2), win("u16.txt", 3, 2)];
    // One line every third line: no two windows touch, so each is a read of its own with its own share.
    requests.extend((0..100).map(|k| win("f00.txt", 3 * k + 1, 1)));
    let out = run(&read, &ctx, serde_json::json!({ "file_path": requests })).await;
    let missing = "output budget ended before its first row; read this range separately with offset:";
    assert!(out.contains(&format!("(lines 1-2 were NOT returned — the shared read's {missing}1 limit:2)")), "{out}");
    assert!(out.contains(&format!("(lines 3-4 were NOT returned — the shared read's {missing}3 limit:2)")), "{out}");
    assert!(!out.contains("r0001-é"), "no row of the starved read is delivered:\n{out}");
    let key = read_state_key(&ctx.cwd.as_path().join("u16.txt"));
    assert!(!claims_any_of(state.snapshot(Some("zr"), &key), 1..=4), "nothing was delivered, so nothing is recorded");
    let alone = run(&read, &ctx, serde_json::json!({ "file_path": "u16.txt", "offset": 1, "limit": 2 })).await;
    assert!(has_row(&alone, &wide(1)) && has_row(&alone, &wide(2)), "the separate read delivers the range");
}

/// Files listed in one call share twice a single read's budget: three that together pass a single read's are delivered
/// whole.
#[tokio::test]
async fn files_listed_together_share_twice_a_single_reads_budget() {
    let row = |i: u64| format!("r{i:04}-{}", "y".repeat(65));
    let (_dir, ctx) = workspace(vec![("a.txt", lines(400, row)), ("b.txt", lines(400, row)), ("c.txt", lines(400, row))]).await;
    let out = ReadTool::new(None, None).call(&ctx, serde_json::json!({ "file_path": ["a.txt", "b.txt", "c.txt"] })).await.unwrap();
    assert!(out.meta.is_none(), "every file was delivered whole");
    let text = text_of(Ok(out)).1;
    assert!(text.len() > super::super::common::output_max_bytes(), "the files together pass one read's budget");
    assert_eq!(text.matches("r0400-").count(), 3, "the last row of each file");
    assert!(!text.contains("NOT returned"), "nothing is left for another call");
}

/// A glob in a string batch (the executor's `path` spelling, which has no file cap) is rendered again inside a smaller share
/// when the batch overflows; what the session records for the files it matched comes from the rendering that is delivered,
/// which here holds no row.
#[tokio::test]
async fn a_nested_glob_in_a_string_batch_records_only_what_was_delivered() {
    let wide = |i: u64| format!("r{i:04}-{}", "y".repeat(1500));
    let names: Vec<String> = (0..60).map(|n| format!("f{n:02}.txt")).collect();
    let mut seeds: Vec<(&str, Vec<u8>)> = ["g/a.txt", "g/b.txt", "g/c.txt"].into_iter().map(|n| (n, lines(3, wide))).collect();
    seeds.extend(names.iter().map(|n| (n.as_str(), lines(3, wide))));
    let (_dir, mut ctx) = workspace(seeds).await;
    ctx.thread_id = ThreadId::from("zg");
    let state = Arc::new(ReadState::new(None));
    let read = ReadTool::new(None, None).with_state(Arc::clone(&state));
    let mut paths = vec!["g/*.txt".to_owned()];
    paths.extend(names);
    let out = run(&read, &ctx, serde_json::json!({ "path": paths })).await;
    assert!(out.contains("g/*.txt [ok]") && !out.contains("r0001-y"), "the starved renderings deliver no row:\n{out}");
    for file in ["g/a.txt", "g/b.txt", "g/c.txt"] {
        let key = read_state_key(&ctx.cwd.as_path().join(file));
        assert!(!claims_any_of(state.snapshot(Some("zg"), &key), 1..=3), "{file} was recorded as read though no row was delivered");
    }
}

#[tokio::test]
async fn a_window_that_ends_with_the_file_does_not_offer_more() {
    let (_dir, ctx) = workspace(vec![("n.txt", lines(9, |i| format!("row {i}")))]).await;
    let read = ReadTool::new(None, None);
    let tail = run(&read, &ctx, serde_json::json!({ "file_path": "n.txt", "tail": 2 })).await;
    assert!(!tail.contains("for more"), "{tail}");
    let inner = run(&read, &ctx, serde_json::json!({ "file_path": "n.txt", "offset": 6, "limit": 2 })).await;
    assert!(inner.contains("offset:8 for more"), "{inner}");
}

#[tokio::test]
async fn a_byte_capped_text_window_marks_only_the_partial_answers_incomplete() {
    let cap = super::super::common::output_max_bytes();
    let (_dir, ctx) = workspace(vec![("long.txt", format!("first row\n{}\n", "x".repeat(cap)).into_bytes())]).await;
    let read = ReadTool::new(None, None);
    // `full` (rows not clipped) is an argument of the executor's own `path` form only; the public form has none.
    for input in [
        serde_json::json!({ "path": "long.txt", "offset": 0, "limit": 2, "full": true }),
        serde_json::json!({ "path": [{"path": "long.txt", "offset": 0, "limit": 2, "full": true}] }),
    ] {
        let out = read.call(&ctx, input).await.unwrap();
        assert_eq!(out.meta.as_ref().map(|m| &m["complete"]), Some(&JsonValue::Bool(false)));
        let text = text_of(Ok(out)).1;
        assert!(has_row(&text, "first row") && text.contains("output capped"), "{text}");
    }
    let out = read.call(&ctx, serde_json::json!({ "file_path": "long.txt", "offset": 1, "limit": 1 })).await.unwrap();
    assert!(out.meta.is_none(), "the requested window was fully delivered");
}

#[tokio::test]
async fn a_glob_tail_selects_the_end_of_each_file() {
    let (_dir, ctx) = workspace(vec![("a.log", b"a1\na2\na3\n".to_vec()), ("b.log", b"b1\nb2\nb3\nb4".to_vec())]).await;
    let out = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": "*.log", "tail": 2, "limit": 1 })).await;
    assert!(out.contains("a.log [ok]\n2\ta2\n3\ta3"), "{out}");
    assert!(out.contains("b.log [ok]\n3\tb3\n4\tb4"), "{out}");
    assert!(!has_row(&out, "a1") && !has_row(&out, "b2") && !out.contains("for more"), "{out}");
}

#[tokio::test]
async fn public_large_tails_mark_omitted_rows_without_marking_a_complete_suffix() {
    let mut content = b"earlier row\n".repeat(900_000);
    content.extend_from_slice(b"last row\n");
    let (_dir, ctx) = workspace(vec![("large.txt", content)]).await;
    let read = ReadTool::new(None, None);
    let whole = read.call(&ctx, serde_json::json!({ "file_path": "large.txt", "tail": 1 })).await.unwrap();
    assert!(whole.meta.is_none());
    assert!(has_row(&text_of(Ok(whole)).1, "last row"));
    for input in
        [serde_json::json!({ "file_path": "large.txt", "tail": 2001 }), serde_json::json!({ "file_path": [{ "file_path": "large.txt", "tail": 400 }] })]
    {
        let exceeds_row_limit = input["tail"].as_u64() == Some(2001);
        let part = read.call(&ctx, input).await.unwrap();
        assert_eq!(part.meta.as_ref().and_then(|meta| meta["complete"].as_bool()), Some(false));
        let text = text_of(Ok(part)).1;
        assert!(text.contains("last row") && text.contains("output budget omitted text"), "{text}");
        if exceeds_row_limit {
            assert!(text.contains("request capped at 2000 lines"), "{text}");
        }
    }
}

#[tokio::test]
async fn a_tail_on_a_coordinate_path_uses_the_end_of_the_resolved_file() {
    let (_dir, ctx) = workspace(vec![("a.log", b"first\nsecond\nthird\nlast\n".to_vec())]).await;
    let out = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": "a.log:2", "tail": 2 })).await;
    assert_eq!(out, "3\tthird\n4\tlast");
}

#[tokio::test]
async fn a_utf16_tail_counts_decoded_lines_not_lf_bytes_or_bom() {
    let (_dir, ctx) = workspace(vec![("notes.txt", utf16("first\u{010a}\nsecond\nthird\n".as_bytes()))]).await;
    let text = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": "notes.txt", "tail": 2 })).await;
    assert_eq!(text, "2\tsecond\n3\tthird");
}

#[tokio::test]
async fn a_read_glob_keeps_the_ten_newest_matches_and_reports_the_omission() {
    let names = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt", "g.txt", "h.txt", "i.txt", "j.txt", "z.txt"];
    let seeds = names.iter().map(|&name| (name, format!("row for {name}\n").into_bytes())).collect();
    let (_dir, ctx) = workspace(seeds).await;
    for (i, name) in names.iter().enumerate() {
        let file = std::fs::File::options().write(true).open(ctx.cwd.as_path().join(name)).unwrap();
        let seconds = 1_700_000_000 + 60 * if *name == "b.txt" { 0 } else { i as u64 + 1 };
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)).unwrap();
    }
    let out = ReadTool::new(None, None).call(&ctx, serde_json::json!({ "file_path": "*.txt" })).await.unwrap();
    assert_eq!(out.meta.as_ref().unwrap()["complete"], false);
    let text = text_of(Ok(out)).1;
    let delivered: Vec<_> = text.lines().filter_map(|line| row_text(line).strip_prefix("row for ")).collect();
    assert_eq!(delivered, ["z.txt", "j.txt", "i.txt", "h.txt", "g.txt", "f.txt", "e.txt", "d.txt", "c.txt", "a.txt"]);
    assert!(text.contains("glob expansion capped at 10 files"), "{text}");
}

#[tokio::test]
async fn a_batch_with_a_missing_target_keeps_the_successful_window_and_is_incomplete() {
    let (_dir, ctx) = workspace(vec![("good.txt", b"delivered row\n".to_vec())]).await;
    let input = serde_json::json!({ "file_path": ["good.txt", "missing.txt"] });
    let out = ReadTool::new(None, None).call(&ctx, input).await.unwrap();
    assert_eq!(out.meta.as_ref().unwrap()["complete"], false);
    let text = text_of(Ok(out)).1;
    assert!(text.contains("good.txt [ok]\n1\tdelivered row"), "{text}");
    assert!(text.lines().any(|line| line.starts_with("missing.txt [absent]") || line.starts_with("missing.txt [error]")), "{text}");
}

/// The windows of one file share that file's budget: two that together pass it are cut, and the answer is incomplete.
#[tokio::test]
async fn the_windows_of_one_file_share_its_50_kib_budget_and_cap_when_exceeded() {
    let tool = ReadTool::new(None, None);
    let seeds = vec![("p1.txt", lines(400, |i| format!("a{i:04}-{}", "x".repeat(190))))];
    let (_dir, ctx) = workspace(seeds).await;
    let out = tool.call(&ctx, serde_json::json!({ "file_path": [win("p1.txt", 1, 180), win("p1.txt", 201, 180)] })).await.unwrap();
    assert_eq!(out.meta.as_ref().unwrap()["complete"], false, "windows exceeding their file's 50 KiB budget must be incomplete");
    let text = text_of(Ok(out)).1;
    assert!(text.len() <= 50 * 1024 + 2048, "the windows exceeded their file's 50 KiB budget: {} bytes", text.len());
    assert!(text.contains("NOT returned") || text.contains("output capped"), "{text}");
}

#[tokio::test]
async fn an_nfd_named_file_reads_by_exact_name_nfc_and_glob() {
    let nfd = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt";
    let nfc = "\u{d55c}\u{ae00}.txt";
    assert_ne!(nfd, nfc);
    let root = AbsPath::new(std::env::temp_dir().join("mixdog-read-nfd").join("ws")).unwrap();
    let ctx = context_seeded(&root, Arc::new(MockFileService::default()), vec![(nfd.to_owned(), b"hangul body\n".to_vec())]).await;
    let tool = ReadTool::new(None, None);
    for target in [nfd, nfc, "*.txt"] {
        let out = run(&tool, &ctx, serde_json::json!({ "file_path": target })).await;
        assert!(has_row(&out, "hangul body") && !out.contains("[path absent]"), "{target:?}:\n{out}");
    }
}

struct CountingWalkFiles {
    inner: Arc<dyn FileService>,
    walked: Arc<std::sync::atomic::AtomicUsize>,
    pruned: Arc<std::sync::Mutex<Vec<AbsPath>>>,
}

struct CountingWalkStream {
    inner: Box<dyn mixdog_core_api::domain::common::EventSource<Result<mixdog_core_api::domain::fs::DirEntry, mixdog_core_api::domain::fs::FsError>>>,
    walked: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl mixdog_core_api::domain::common::EventSource<Result<mixdog_core_api::domain::fs::DirEntry, mixdog_core_api::domain::fs::FsError>> for CountingWalkStream {
    async fn next(&mut self) -> Option<Result<mixdog_core_api::domain::fs::DirEntry, mixdog_core_api::domain::fs::FsError>> {
        let item = self.inner.next().await?;
        self.walked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(item)
    }
}

#[async_trait::async_trait]
impl FileService for CountingWalkFiles {
    async fn stat(&self, lane: mixdog_rt::InteractiveIo, path: AbsPath) -> Result<mixdog_core_api::domain::fs::FileStat, mixdog_core_api::domain::fs::FsError> {
        self.inner.stat(lane, path).await
    }
    async fn read(
        &self,
        lane: mixdog_rt::InteractiveIo,
        path: AbsPath,
        range: mixdog_core_api::domain::fs::ReadRange,
    ) -> Result<mixdog_core_api::domain::fs::FileBytes, mixdog_core_api::domain::fs::FsError> {
        self.inner.read(lane, path, range).await
    }
    async fn list_dir(
        &self,
        lane: mixdog_rt::InteractiveIo,
        path: AbsPath,
    ) -> Result<Vec<mixdog_core_api::domain::fs::DirEntry>, mixdog_core_api::domain::fs::FsError> {
        self.inner.list_dir(lane, path).await
    }
    async fn write(
        &self,
        lane: mixdog_rt::DurabilityIo,
        request: WriteRequest,
    ) -> Result<mixdog_core_api::domain::fs::FileStat, mixdog_core_api::domain::fs::FsError> {
        self.inner.write(lane, request).await
    }
    async fn write_batch(
        &self,
        lane: mixdog_rt::DurabilityIo,
        requests: Vec<WriteRequest>,
    ) -> Result<Vec<mixdog_core_api::domain::fs::FileStat>, mixdog_core_api::domain::fs::FsError> {
        self.inner.write_batch(lane, requests).await
    }
    async fn create_dir(&self, lane: mixdog_rt::DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), mixdog_core_api::domain::fs::FsError> {
        self.inner.create_dir(lane, path, recursive).await
    }
    async fn rename(&self, lane: mixdog_rt::DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), mixdog_core_api::domain::fs::FsError> {
        self.inner.rename(lane, from, to, overwrite).await
    }
    async fn copy(&self, lane: mixdog_rt::DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), mixdog_core_api::domain::fs::FsError> {
        self.inner.copy(lane, from, to, overwrite).await
    }
    async fn remove(&self, lane: mixdog_rt::DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), mixdog_core_api::domain::fs::FsError> {
        self.inner.remove(lane, path, recursive).await
    }
    fn walk(
        &self,
        lane: mixdog_rt::MaintenanceIo,
        request: mixdog_core_api::domain::fs::WalkRequest,
    ) -> Box<dyn mixdog_core_api::domain::common::EventSource<Result<mixdog_core_api::domain::fs::DirEntry, mixdog_core_api::domain::fs::FsError>>> {
        *self.pruned.lock().unwrap() = request.prune.clone();
        Box::new(CountingWalkStream { inner: self.inner.walk(lane, request), walked: Arc::clone(&self.walked) })
    }
    fn search_text(
        &self,
        lane: mixdog_rt::MaintenanceIo,
        request: mixdog_core_api::domain::fs::SearchRequest,
    ) -> Box<dyn mixdog_core_api::domain::common::EventSource<Result<mixdog_core_api::domain::fs::SearchMatch, mixdog_core_api::domain::fs::FsError>>> {
        self.inner.search_text(lane, request)
    }
}

#[tokio::test]
async fn a_missing_path_in_a_large_tree_stays_under_the_walk_bound() {
    let root = AbsPath::new(std::env::temp_dir().join("mixdog-read-walk-bound").join("ws")).unwrap();
    let walked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let pruned = Arc::new(std::sync::Mutex::new(Vec::new()));
    let files = Arc::new(CountingWalkFiles { inner: Arc::new(MockFileService::default()), walked: Arc::clone(&walked), pruned: Arc::clone(&pruned) });
    let seeds: Vec<(String, Vec<u8>)> = (0..2_500).map(|i| (format!("dir_{:02}/f_{:04}.txt", i / 100, i), b"x\n".to_vec())).collect();
    let ctx = context_seeded(&root, files, seeds).await;
    let out = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": "nowhere.txt" })).await;
    assert!(out.contains("[path absent]") && out.contains("Locate with find"), "{out}");
    assert!(!out.contains("Nothing same-named elsewhere"), "capped scan must not claim exhaustive absence:\n{out}");
    let count = walked.load(std::sync::atomic::Ordering::Relaxed);
    assert!(count <= 1_001, "missing-path walk scanned {count} entries, exceeding the 1000-entry bound");
    assert!(pruned.lock().unwrap().iter().any(|p| p.as_path().ends_with("node_modules")), "noise dirs should be pruned");
}

#[tokio::test]
async fn non_utf8_text_notes_replaced_bytes_and_nul_free_binary_is_previewed_as_binary() {
    let cp949 = b"\xc7\xd1\xb1\xdb \xc5\xd7\xbd\xba\xc6\xae\n".to_vec();
    let mut blob = Vec::new();
    for i in 0..64u8 {
        blob.push(if i % 4 == 0 { (i % 7) + 1 } else { 0x80 + (i % 120) });
    }
    let (_dir, ctx) = workspace(vec![("cp949.txt", cp949), ("blob.dat", blob), ("a.txt", small())]).await;
    let tool = ReadTool::new(None, None);
    let single = run(&tool, &ctx, serde_json::json!({ "file_path": "cp949.txt" })).await;
    assert!(single.contains("[note: non-UTF-8 text; 4 invalid bytes replaced with U+FFFD]"), "{single}");
    assert_eq!(single.matches('\u{fffd}').count(), 4, "{single}");
    let batch = run(&tool, &ctx, serde_json::json!({ "file_path": ["cp949.txt", "a.txt"] })).await;
    assert!(batch.contains("[note: non-UTF-8 text; 4 invalid bytes replaced with U+FFFD]"), "{batch}");
    let bin = run(&tool, &ctx, serde_json::json!({ "file_path": "blob.dat" })).await;
    assert!(bin.contains("\nbinary, 64 bytes\n") && !bin.contains('\u{fffd}'), "{bin}");
}

#[tokio::test]
async fn an_empty_file_returns_the_same_plain_notice_in_single_and_batch_reads() {
    let (_dir, ctx) = workspace(vec![("empty.txt", Vec::new()), ("other.txt", b"hello\n".to_vec())]).await;
    let tool = ReadTool::new(None, None);
    let single = run(&tool, &ctx, serde_json::json!({ "file_path": "empty.txt" })).await;
    assert_eq!(single, "(empty file, 0 bytes)");
    let batch = run(&tool, &ctx, serde_json::json!({ "file_path": ["empty.txt", "other.txt"] })).await;
    assert!(batch.contains("empty.txt [ok]\n(empty file, 0 bytes)"), "{batch}");
    assert!(!batch.contains("<system-reminder>") && !batch.contains("file has 0 lines"), "{batch}");
}

#[tokio::test]
async fn line_coordinates_in_hash_and_colon_forms_select_the_requested_lines() {
    let (_dir, ctx) = workspace(vec![("sample.rs", lines(10, |i| format!("row{i}")))]).await;
    let tool = ReadTool::new(None, None);
    for coord in ["sample.rs#L2-L3", "sample.rs:2-3"] {
        let out = run(&tool, &ctx, serde_json::json!({ "file_path": coord })).await;
        assert!(has_row(&out, "row2") && has_row(&out, "row3"), "{coord}:\n{out}");
        assert!(!has_row(&out, "row1") && !has_row(&out, "row4"), "{coord}:\n{out}");
    }
    let single_line = run(&tool, &ctx, serde_json::json!({ "file_path": "sample.rs#L4" })).await;
    assert!(has_row(&single_line, "row4") && !has_row(&single_line, "row3") && !has_row(&single_line, "row5"), "{single_line}");
    let with_limit = run(&tool, &ctx, serde_json::json!({ "file_path": "sample.rs:5", "limit": 2 })).await;
    assert!(has_row(&with_limit, "row5") && has_row(&with_limit, "row6") && !has_row(&with_limit, "row1") && !has_row(&with_limit, "row7"), "{with_limit}");
}

#[tokio::test]
async fn binary_preview_honors_byte_offset_and_reports_past_eof() {
    let bytes: Vec<u8> = (0u8..64).collect();
    let (_dir, ctx) = workspace(vec![("data.bin", bytes)]).await;
    let tool = ReadTool::new(None, None);
    let head = run(&tool, &ctx, serde_json::json!({ "file_path": "data.bin" })).await;
    assert!(head.contains("\nbinary, 64 bytes\n00 01 02 03"), "{head}");
    let shifted = run(&tool, &ctx, serde_json::json!({ "file_path": "data.bin", "offset": 17 })).await;
    assert!(shifted.contains("binary, 64 bytes, offset 16 (showing 48 bytes)\n10 11 12 13"), "{shifted}");
    assert!(!shifted.contains("00 01 02 03"), "{shifted}");
    let past = run(&tool, &ctx, serde_json::json!({ "file_path": "data.bin", "offset": 200 })).await;
    assert!(past.contains("offset 199 past end of file"), "{past}");
}

/// 8 kHz mono 16-bit silence.
fn wav(seconds: u32) -> Vec<u8> {
    let data = 16_000 * seconds;
    let header = [&b"RIFF"[..], &(data + 36).to_le_bytes(), b"WAVEfmt ", &16_u32.to_le_bytes(), &[1, 0, 1, 0], &8000_u32.to_le_bytes()].concat();
    let body = [&16_000_u32.to_le_bytes()[..], &[2, 0, 16, 0], b"data", &data.to_le_bytes(), &vec![0; data as usize]].concat();
    [header, body].concat()
}

/// A sound file is named by its format, length and size, never previewed as bytes; past the buffered cap too.
#[tokio::test]
async fn an_audio_file_is_described_and_said_to_need_attaching() {
    let (_dir, ctx) = workspace(vec![("memo.wav", wav(65)), ("long.wav", wav(700))]).await;
    let tool = ReadTool::new(None, None);
    for (args, facts) in [
        (serde_json::json!({ "file_path": "memo.wav" }), "WAV audio, 1:05 long, 1040044 bytes."),
        (serde_json::json!({ "file_path": "memo.wav", "offset": 17 }), "WAV audio, 1:05 long, 1040044 bytes."),
        (serde_json::json!({ "file_path": "long.wav" }), "WAV audio, 11:40 long, 11200044 bytes."),
    ] {
        let out = run(&tool, &ctx, args).await;
        assert!(out.contains(facts) && out.contains("attached") && !out.contains("52 49 46 46"), "{out}");
    }
}

#[cfg(windows)]
#[tokio::test]
async fn different_case_and_absolute_spellings_of_one_path_merge_on_windows() {
    let (_dir, root) = small_dir();
    let control = Arc::new(StatControl { reads: Some(std::sync::Mutex::default()), ..StatControl::default() });
    let files = Arc::new(StatFails(local_ctx_files(), &[], &[], control.clone()));
    let mut seeds = vec![("sub/item.txt".to_owned(), b"a\nb\nc\nd\n".to_vec())];
    for i in 1..=9 {
        seeds.push((format!("f{i}.txt"), format!("v{i}\n").into_bytes()));
    }
    let ctx = context_seeded_local(&root, files, seeds);
    let abs_fwd = root.as_path().join("sub").join("item.txt").to_string_lossy().replace('\\', "/");
    let alt_case: String = abs_fwd
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() {
                c.to_ascii_uppercase()
            } else if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else {
                c
            }
        })
        .collect();
    let tool = ReadTool::new(None, None);
    let out = run(&tool, &ctx, serde_json::json!({ "file_path": [{ "file_path": "sub/item.txt", "tail": 2 }, { "file_path": alt_case, "tail": 2 }] })).await;
    assert!(out.contains("identical result omitted"), "{out}");
    let read_count =
        control.reads.as_ref().unwrap().lock().unwrap().iter().filter(|p| p.as_path().to_string_lossy().to_lowercase().ends_with("item.txt")).count();
    assert_eq!(read_count, 1, "two spellings of one Windows path must only read disk once:\n{out}");
    let mut ten_files: Vec<JsonValue> = vec![serde_json::json!("sub/item.txt"), serde_json::json!(alt_case)];
    ten_files.extend((1..=9).map(|i| serde_json::json!(format!("f{i}.txt"))));
    let cap_out = run(&tool, &ctx, serde_json::json!({ "file_path": ten_files })).await;
    assert!(!cap_out.contains("skipped "), "two spellings of one file must count once toward the 10-file limit:\n{cap_out}");
}

#[tokio::test]
async fn output_shape_drops_redundant_closing_marker_includes_batch_totals_and_unwraps_singleton_arrays() {
    let (_dir, ctx) = workspace(vec![("short.txt", lines(4, |i| format!("s{i}"))), ("ten.txt", lines(10, |i| format!("t{i}")))]).await;
    let tool = ReadTool::new(None, None);
    let whole = run(&tool, &ctx, serde_json::json!({ "file_path": "short.txt" })).await;
    assert_eq!(whole, "1\ts1\n2\ts2\n3\ts3\n4\ts4");
    let singleton = run(&tool, &ctx, serde_json::json!({ "file_path": ["short.txt"] })).await;
    assert_eq!(singleton, whole, "a 1-element array must not add a `read 1` batch wrapper");
    let batch = run(&tool, &ctx, serde_json::json!({ "file_path": [win("short.txt", 1, 2), win("ten.txt", 1, 2)] })).await;
    assert!(batch.contains("of 4; offset:3 for more") && batch.contains("of 10; offset:3 for more"), "batch entries must report total line count:\n{batch}");
}

#[tokio::test]
async fn public_read_accepts_per_entry_pages_and_rejects_unknown_legacy_arguments() {
    let (_dir, ctx) = workspace(vec![("a.pdf", b"%PDF-1.7 scripted".to_vec()), ("a.txt", b"hello\n".to_vec())]).await;
    let pdf_tool = ReadTool::new(Some(Arc::new(ScriptedPdfHost) as Arc<dyn ExtPool>), None);
    let outcome = pdf_tool
        .call(
            &ctx,
            serde_json::json!({
                "file_path": [
                    { "file_path": "a.pdf", "pages": "1" },
                    { "file_path": "a.pdf", "pages": "2" }
                ]
            }),
        )
        .await
        .unwrap();
    let out = outcome
        .parts
        .iter()
        .filter_map(|p| match p {
            ToolPart::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(out.contains("pages 1-1 of 2") && out.contains("MIXED-TEXT-PAGE-7701"), "{out}");
    assert!(out.contains("pages 2-2 of 2"), "{out}");
    assert!(!out.contains("identical result omitted"), "distinct page ranges must not be deduplicated:\n{out}");

    let tool = ReadTool::new(None, None);
    for bad in [
        serde_json::json!({ "file_path": "a.txt", "mode": "head" }),
        serde_json::json!({ "file_path": "a.txt", "n": 5 }),
        serde_json::json!({ "file_path": "a.txt", "full": true }),
        serde_json::json!({ "file_path": ["a.txt"], "reject_partial": true }),
    ] {
        let (is_error, text) = text_of(tool.call(&ctx, bad.clone()).await);
        assert!(is_error && text.contains("does not accept argument"), "{bad} -> {text}");
    }
}

struct BarrierFileService {
    inner: Arc<dyn FileService>,
    barrier: Arc<tokio::sync::Barrier>,
}

#[async_trait::async_trait]
impl FileService for BarrierFileService {
    async fn stat(&self, lane: mixdog_rt::InteractiveIo, path: AbsPath) -> Result<mixdog_core_api::domain::fs::FileStat, FsError> {
        self.inner.stat(lane, path).await
    }
    async fn read(
        &self,
        lane: mixdog_rt::InteractiveIo,
        path: AbsPath,
        range: mixdog_core_api::domain::fs::ReadRange,
    ) -> Result<mixdog_core_api::domain::fs::FileBytes, FsError> {
        self.barrier.wait().await;
        self.inner.read(lane, path, range).await
    }
    async fn list_dir(&self, lane: mixdog_rt::InteractiveIo, path: AbsPath) -> Result<Vec<DirEntry>, FsError> {
        self.inner.list_dir(lane, path).await
    }
    async fn write(&self, lane: mixdog_rt::DurabilityIo, request: WriteRequest) -> Result<mixdog_core_api::domain::fs::FileStat, FsError> {
        self.inner.write(lane, request).await
    }
    async fn write_batch(&self, lane: mixdog_rt::DurabilityIo, requests: Vec<WriteRequest>) -> Result<Vec<mixdog_core_api::domain::fs::FileStat>, FsError> {
        self.inner.write_batch(lane, requests).await
    }
    async fn create_dir(&self, lane: mixdog_rt::DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
        self.inner.create_dir(lane, path, recursive).await
    }
    async fn rename(&self, lane: mixdog_rt::DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
        self.inner.rename(lane, from, to, overwrite).await
    }
    async fn copy(&self, lane: mixdog_rt::DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
        self.inner.copy(lane, from, to, overwrite).await
    }
    async fn remove(&self, lane: mixdog_rt::DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
        self.inner.remove(lane, path, recursive).await
    }
    fn walk(
        &self,
        lane: mixdog_rt::MaintenanceIo,
        request: mixdog_core_api::domain::fs::WalkRequest,
    ) -> Box<dyn mixdog_core_api::domain::common::EventSource<Result<DirEntry, FsError>>> {
        self.inner.walk(lane, request)
    }
    fn search_text(
        &self,
        lane: mixdog_rt::MaintenanceIo,
        request: mixdog_core_api::domain::fs::SearchRequest,
    ) -> Box<dyn mixdog_core_api::domain::common::EventSource<Result<mixdog_core_api::domain::fs::SearchMatch, FsError>>> {
        self.inner.search_text(lane, request)
    }
}

#[tokio::test]
async fn batch_read_runs_concurrently_and_does_not_reread_over_budget_files() {
    // Part 1: over-budget trimming re-slices retained content in memory without re-reading disk.
    let (_dir, root) = small_dir();
    let control = Arc::new(StatControl { reads: Some(std::sync::Mutex::default()), ..StatControl::default() });
    let files = Arc::new(StatFails(local_ctx_files(), &[], &[], control.clone()));
    let body = lines(400, |i| format!("row{i}-{}", "x".repeat(50)));
    let seeds = (1..=4).map(|i| (format!("f{i}.txt"), body.clone())).collect();
    let ctx = context_seeded_local(&root, files, seeds);
    let tool = ReadTool::new(None, None);
    // The executor's `path` list shares one read's budget over its files.
    let out = run(&tool, &ctx, serde_json::json!({ "path": ["f1.txt", "f2.txt", "f3.txt", "f4.txt"] })).await;
    let p1 = out.find("f1.txt [ok]").expect("f1");
    let p2 = out.find("f2.txt [ok]").expect("f2");
    let p3 = out.find("f3.txt [ok]").expect("f3");
    let p4 = out.find("f4.txt [ok]").expect("f4");
    assert!(p1 < p2 && p2 < p3 && p3 < p4, "batch output must preserve deterministic order:\n{out}");
    assert!(out.contains("output capped"), "batch exceeded 50 KiB budget and must be trimmed:\n{out}");
    // `read` settles whether it runs under WSL from the kernel's version file, once per process, before any path.
    let reads: Vec<_> =
        control.reads.as_ref().unwrap().lock().unwrap().iter().filter(|p| p.as_path() != std::path::Path::new("/proc/version")).cloned().collect();
    assert_eq!(reads.len(), 4, "over-budget batch must read each file from disk once, not re-read during Pass 2: {reads:?}");

    // Part 2: batch entries execute concurrently (a 3-way barrier inside read() would deadlock sequentially).
    let (_dir2, root2) = small_dir();
    let barrier_files = Arc::new(BarrierFileService { inner: local_ctx_files(), barrier: Arc::new(tokio::sync::Barrier::new(3)) });
    let ctx2 = context_seeded_local(
        &root2,
        barrier_files,
        vec![("c1.txt".into(), b"one\n".to_vec()), ("c2.txt".into(), b"two\n".to_vec()), ("c3.txt".into(), b"three\n".to_vec())],
    );
    let concurrent =
        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), run(&tool, &ctx2, serde_json::json!({ "file_path": ["c1.txt", "c2.txt", "c3.txt"] })))
            .await
            .expect("batch read must run entries concurrently");
    let c1 = concurrent.find("c1.txt [ok]").expect("c1");
    let c2 = concurrent.find("c2.txt [ok]").expect("c2");
    let c3 = concurrent.find("c3.txt [ok]").expect("c3");
    assert!(c1 < c2 && c2 < c3, "concurrent batch must preserve entry order:\n{concurrent}");
}

#[tokio::test]
async fn read_one_windowed_output_matches_exact_lines_and_metadata() {
    let small = lines(20, |i| format!("r{i}"));
    // >128 KiB to exercise the streamed-window path inside off-worker decoding.
    let large = lines(2_000, |i| format!("big{i}-{}", "a".repeat(70)));
    let (_dir, ctx) = workspace(vec![("small.txt", small), ("large.txt", large)]).await;
    let tool = ReadTool::new(None, None);

    let window = run(&tool, &ctx, serde_json::json!({ "file_path": "small.txt", "offset": 5, "limit": 3 })).await;
    assert!(window.starts_with("5\tr5\n6\tr6\n7\tr7\n"), "{window}");
    assert!(window.contains("of 20; offset:8 for more"), "{window}");
    assert!(!has_row(&window, "r4") && !has_row(&window, "r8"), "{window}");

    let tail = run(&tool, &ctx, serde_json::json!({ "file_path": "small.txt", "tail": 3 })).await;
    assert_eq!(tail, "18\tr18\n19\tr19\n20\tr20");

    let batch = run(&tool, &ctx, serde_json::json!({ "file_path": [win("small.txt", 5, 2), win("small.txt", 12, 2)] })).await;
    assert!(batch.contains("5\tr5\n6\tr6\n") && batch.contains("12\tr12\n13\tr13"), "{batch}");
    assert!(!batch.lines().any(|l| l.starts_with("[lines ") && l.ends_with(']') && !l.contains(';')), "{batch}");
    assert!(!has_row(&batch, "r7") && !has_row(&batch, "r11"), "{batch}");

    let streamed = run(&tool, &ctx, serde_json::json!({ "file_path": "large.txt", "offset": 1000, "limit": 3 })).await;
    assert!(streamed.contains(&format!("big1000-{}", "a".repeat(70))), "{streamed}");
    assert!(streamed.contains(&format!("big1001-{}", "a".repeat(70))), "{streamed}");
    assert!(streamed.contains(&format!("big1002-{}", "a".repeat(70))), "{streamed}");
    assert!(!streamed.contains("big999-") && !streamed.contains("big1003-"), "{streamed}");
}

fn utf16_be(text: &str) -> Vec<u8> {
    let mut out = vec![0xFE, 0xFF];
    for unit in text.encode_utf16() {
        out.extend(unit.to_be_bytes());
    }
    out
}

#[tokio::test]
async fn utf16_le_and_be_windows_preserve_bom_crlf_tail_snapshot_and_omitted_ranges() {
    use crate::fs::read_state::LineRange;

    let big_le_src: String = (1..=2100).map(|i| format!("r{i:04}\r\n")).collect();
    let big_le_bytes = utf16(big_le_src.as_bytes());

    let bom_be_bytes = utf16_be("\u{feff}first\u{010a}\r\nsecond\r\nthird\r\n");

    let mut surrogate_bytes = vec![0xFF, 0xFE];
    for unit in "one\r\ntwo\r\nthree\r\n".encode_utf16() {
        surrogate_bytes.extend(unit.to_le_bytes());
    }
    surrogate_bytes.extend(0xD800_u16.to_le_bytes());

    let long_src = format!("{}{}{}\r\n", "A".repeat(1_500), "M".repeat(300), "Z".repeat(300));
    let long_bytes = utf16(long_src.as_bytes());

    let (_dir, mut ctx) = workspace(vec![
        ("big_le.txt", big_le_bytes),
        ("bom_be.txt", bom_be_bytes.clone()),
        ("surrogate.txt", surrogate_bytes),
        ("long_u16.txt", long_bytes.clone()),
    ])
    .await;
    ctx.thread_id = ThreadId::from("u16win");
    let state = Arc::new(ReadState::new(None));
    let tool = ReadTool::new(None, None).with_state(Arc::clone(&state));

    let ranged = run(&tool, &ctx, serde_json::json!({ "file_path": "big_le.txt", "offset": 1500, "limit": 3 })).await;
    assert!(ranged.starts_with("1500\tr1500\n1501\tr1501\n1502\tr1502\n"), "{ranged}");
    assert!(ranged.contains("of 2100; offset:1503 for more"), "{ranged}");
    assert!(!ranged.contains('\r'), "{ranged}");
    let big_key = read_state_key(&ctx.cwd.as_path().join("big_le.txt"));
    let snap = state.snapshot(Some("u16win"), &big_key).expect("ranged snapshot");
    assert_eq!(snap.ranges, vec![LineRange { start: 1500, end: Some(1502) }]);
    assert_eq!(snap.file_line_count, Some(2100));
    assert!(snap.content_hash.is_none());

    // Unranged UTF-16 over 2000 lines elides the middle and records only the visible head/tail ranges.
    state.forget_snapshots("u16win");
    let elided = run(&tool, &ctx, serde_json::json!({ "path": "big_le.txt", "mode": "full" })).await;
    assert!(elided.contains("lines 1201-1700 of 2100 omitted"), "{elided}");
    assert!(has_row(&elided, "r0001") && has_row(&elided, "r1200") && has_row(&elided, "r1701") && has_row(&elided, "r2100"), "{elided}");
    assert!(!has_row(&elided, "r1500"), "{elided}");
    let elided_snap = state.snapshot(Some("u16win"), &big_key).expect("elided snapshot");
    assert_eq!(elided_snap.ranges, vec![LineRange { start: 1, end: Some(1200) }, LineRange { start: 1701, end: Some(2100) }]);
    assert_eq!(elided_snap.file_line_count, Some(2100));
    assert!(elided_snap.content_hash.is_none());

    // UTF-16BE: strips leading BOM + inner line-1 BOM + CRLF, preserves U+010A, records full-view hash.
    let full_be = run(&tool, &ctx, serde_json::json!({ "file_path": "bom_be.txt" })).await;
    assert_eq!(full_be, "1\tfirst\u{010a}\n2\tsecond\n3\tthird");
    let be_key = read_state_key(&ctx.cwd.as_path().join("bom_be.txt"));
    let be_snap = state.snapshot(Some("u16win"), &be_key).expect("full BE snapshot");
    assert_eq!(be_snap.ranges, vec![LineRange::WHOLE]);
    assert_eq!(be_snap.file_line_count, Some(3));
    assert_eq!(be_snap.content_hash, crate::fs::read::content_hash_of(&bom_be_bytes));

    let tail_be = run(&tool, &ctx, serde_json::json!({ "file_path": "bom_be.txt", "tail": 2 })).await;
    assert_eq!(tail_be, "2\tsecond\n3\tthird");

    // Unpaired surrogate outside the requested window still produces the file-wide replacement note.
    let sur = run(&tool, &ctx, serde_json::json!({ "file_path": "surrogate.txt", "offset": 1, "limit": 2 })).await;
    assert!(sur.starts_with("[note: non-UTF-8 text; 2 invalid bytes replaced with U+FFFD]\n"), "{sur}");
    assert!(has_row(&sur, "one") && has_row(&sur, "two") && !has_row(&sur, "three"), "{sur}");
    assert!(sur.contains("of 4; offset:3 for more"), "{sur}");

    // Streaming UTF-16 line clipping preserves exact head/tail/char count and full-view content_hash.
    let clipped = run(&tool, &ctx, serde_json::json!({ "file_path": "long_u16.txt" })).await;
    assert!(clipped.contains("[line truncated: 2100 chars total]"), "{clipped}");
    assert!(clipped.ends_with(&"Z".repeat(300)), "{clipped}");
    let long_key = read_state_key(&ctx.cwd.as_path().join("long_u16.txt"));
    let long_snap = state.snapshot(Some("u16win"), &long_key).expect("clipped full-view snapshot");
    assert_eq!(long_snap.ranges, vec![LineRange::WHOLE]);
    assert_eq!(long_snap.content_hash, crate::fs::read::content_hash_of(&long_bytes));
}

#[tokio::test]
async fn utf16_over_budget_batch_rebudgets_from_retained_bytes_without_rereading_disk() {
    let (_dir, root) = small_dir();
    let control = Arc::new(StatControl { reads: Some(std::sync::Mutex::default()), ..StatControl::default() });
    let files = Arc::new(StatFails(local_ctx_files(), &[], &[], control.clone()));
    let body_src: String = (1..=400).map(|i| format!("row{i:03}-{}\r\n", "x".repeat(50))).collect();
    let le = utf16(body_src.as_bytes());
    let be = utf16_be(&body_src);
    let seeds = vec![("u1.txt".into(), le.clone()), ("u2.txt".into(), le), ("u3.txt".into(), be.clone()), ("u4.txt".into(), be)];
    let mut ctx = context_seeded_local(&root, files, seeds);
    ctx.thread_id = ThreadId::from("u16batch");
    let state = Arc::new(ReadState::new(None));
    let tool = ReadTool::new(None, None).with_state(Arc::clone(&state));

    let out = run(&tool, &ctx, serde_json::json!({ "path": ["u1.txt", "u2.txt", "u3.txt", "u4.txt"] })).await;
    let p1 = out.find("u1.txt [ok]").expect("u1");
    let p2 = out.find("u2.txt [ok]").expect("u2");
    let p3 = out.find("u3.txt [ok]").expect("u3");
    let p4 = out.find("u4.txt [ok]").expect("u4");
    assert!(p1 < p2 && p2 < p3 && p3 < p4, "UTF-16 batch must keep deterministic order:\n{out}");
    assert!(out.contains("output capped"), "UTF-16 batch over 50 KiB must re-budget:\n{out}");
    assert!(!out.contains('\r'), "CRLF must be stripped in UTF-16 batch output");

    let reads: Vec<_> =
        control.reads.as_ref().unwrap().lock().unwrap().iter().filter(|p| p.as_path() != std::path::Path::new("/proc/version")).cloned().collect();
    assert_eq!(reads.len(), 4, "over-budget UTF-16 batch must read each file once and re-slice from RetainedRead::Utf16: {reads:?}");

    let u1_key = read_state_key(&ctx.cwd.as_path().join("u1.txt"));
    let snap = state.snapshot(Some("u16batch"), &u1_key).expect("u1 snapshot");
    assert_eq!(snap.file_line_count, Some(400));
    assert!(snap.content_hash.is_none(), "capped UTF-16 batch child must not record full content_hash");
    assert_eq!(snap.ranges.len(), 1);
    assert_eq!(snap.ranges[0].start, 1);
    assert!(snap.ranges[0].end.is_some_and(|end| end > 0 && end < 400), "unexpected trimmed range: {:?}", snap.ranges);
}
