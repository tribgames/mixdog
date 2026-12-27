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

/// Files named without a range share one read's budget, each cut one naming the offset after its last row; a range named
/// beside them, or of one of them, is served as asked.
#[tokio::test]
async fn files_named_without_a_range_share_one_budget_and_leave_a_named_range_whole() {
    let big = || lines(300, |i| format!("r{i:04}-{}", "y".repeat(194)));
    let (_dir, ctx) = workspace(vec![("a.txt", small()), ("b1.txt", big()), ("b2.txt", big()), ("b3.txt", big()), ("b4.txt", big())]).await;
    let cap = super::super::common::output_max_bytes();
    let tool = ReadTool::new(None, None);
    let section = |out: &str, file: &str| {
        let at = out.find(&format!("{file} [ok]")).unwrap_or_else(|| panic!("{file} is not named:\n{out}"));
        out[at..].split("\n\nb").next().unwrap().to_owned()
    };
    let last_row = |text: &str| text.lines().filter_map(|l| l.split_once("\tr")?.0.parse::<u64>().ok()).max().unwrap();

    let out = run(&tool, &ctx, serde_json::json!({ "file_path": ["a.txt", "b1.txt", "b2.txt", "b3.txt", "b4.txt"] })).await;
    assert!(out.len() <= cap && out.len() > cap / 2, "{} bytes", out.len());
    assert!(has_row(&out, "a1") && has_row(&out, "a3"), "a small file is whole");
    for file in ["b1.txt", "b2.txt", "b3.txt", "b4.txt"] {
        let part = section(&out, file);
        assert!(part.contains(&format!("re-read this file with offset:{} ", last_row(&part) + 1)), "{file}:\n{part}");
    }

    let out = run(&tool, &ctx, serde_json::json!({ "file_path": ["b2.txt", win("b1.txt", 21, 200), "b3.txt"] })).await;
    let part = section(&out, "b1.txt");
    assert!((21..=220).all(|i| part.contains(&format!("\n{i}\tr{i:04}-"))) && !part.contains("NOT returned"), "{part}");
    assert!(section(&out, "b2.txt").len() + section(&out, "b3.txt").len() <= cap);

    let out = run(&tool, &ctx, serde_json::json!({ "file_path": ["b1.txt", "b2.txt", "b3.txt", win("b1.txt", 150, 50)] })).await;
    assert!(last_row(&section(&out, "b1.txt")) >= 199, "a range named beside its whole file");
}

#[tokio::test]
async fn batch_windows_of_utf8_text_end_on_whole_rows() {
    let row = |i: u64| format!("r{i:04}-{}", "é".repeat(300));
    let (_dir, ctx) = workspace(vec![("a.txt", small()), ("u8.txt", lines(300, row))]).await;
    let delivered = follow_to_completion(&ctx, vec![win("u8.txt", 1, 300)], r"^r(\d{4})-é{300}$").await;
    assert_eq!(delivered["u8.txt"], all(1..=300));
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
async fn a_utf16_tail_counts_decoded_lines_not_lf_bytes_or_bom() {
    let (_dir, ctx) = workspace(vec![("notes.txt", utf16("first\u{010a}\nsecond\nthird\n".as_bytes()))]).await;
    let text = run(&ReadTool::new(None, None), &ctx, serde_json::json!({ "file_path": "notes.txt", "tail": 2 })).await;
    assert_eq!(text, "2\tsecond\n3\tthird");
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
