//! `edit` by lines of a `read` view, with the line-edit setting on and off.

use serde_json::json;

use super::*;

struct Session {
    _dir: tempfile::TempDir,
    root: AbsPath,
    /// Taken by each call, which runs as a call of the next model response ([`Session::same_response`] keeps the last).
    ctx: std::cell::Cell<Option<ToolContext>>,
    same: std::cell::Cell<bool>,
    /// Calls made so far: the next one's id is `c` and its ordinal.
    calls: std::cell::Cell<u32>,
    read: ReadTool,
    state: Arc<ReadState>,
    edit: EditTool,
    grep: GrepTool,
}

fn session(files: &[(&str, &str)], on: bool) -> Session {
    let (dir, root) = small_dir();
    let seeds = files.iter().map(|(name, text)| ((*name).to_owned(), text.as_bytes().to_vec())).collect();
    let mut ctx = context_seeded_local(&root, local_ctx_files(), seeds);
    ctx.thread_id = ThreadId::from("lines");
    let state = Arc::new(ReadState::new(None));
    state.set_line_edits(on);
    Session {
        _dir: dir,
        root,
        ctx: std::cell::Cell::new(Some(ctx)),
        same: std::cell::Cell::default(),
        calls: std::cell::Cell::default(),
        read: ReadTool::new(None, None).with_state(Arc::clone(&state)),
        grep: GrepTool::new().with_state(Arc::clone(&state)),
        edit: EditTool::new().with_state(Arc::clone(&state)),
        state,
    }
}

impl Session {
    /// `(failed, text)` of `tool` called with `args` in the next model response, or in the last one again after
    /// [`Session::same_response`].
    async fn call(&self, tool: &dyn Tool, args: JsonValue) -> (bool, String) {
        let mut ctx = self.ctx.take().expect("one call at a time");
        let last = ctx.options.response.unwrap_or(0);
        ctx.options.response = Some(if self.same.replace(false) { last.max(1) } else { last + 1 });
        self.calls.set(self.calls.get() + 1);
        ctx.call_id = ToolCallId::from(format!("c{}", self.calls.get()));
        let outcome = tool.call(&ctx, args).await;
        self.ctx.set(Some(ctx));
        text_of(outcome)
    }

    /// The next call is one of the same model response as the last.
    fn same_response(&self) {
        self.same.set(true);
    }

    async fn read(&self, file: &str) -> String {
        self.call(&self.read, json!({ "file_path": file })).await.1
    }

    async fn read_with(&self, args: JsonValue) -> (bool, String) {
        self.call(&self.read, args).await
    }

    /// `(failed, text)` of an edit call.
    async fn edit(&self, args: JsonValue) -> (bool, String) {
        self.call(&self.edit, args).await
    }

    async fn grep(&self, args: JsonValue) -> (bool, String) {
        self.call(&self.grep, args).await
    }

    async fn lines(&self, file: &str, view: &str, edits: JsonValue) -> (bool, String) {
        self.edit(json!({ "file_path": file, "view": view, "edits": edits })).await
    }

    fn disk(&self, file: &str) -> String {
        std::fs::read_to_string(self.root.as_path().join(file)).unwrap()
    }

    fn change(&self, file: &str, text: &str) {
        std::fs::write(self.root.as_path().join(file), text).unwrap();
    }
}

/// The tag of the `[path#TAG]` line in a result.
fn tag(out: &str) -> String {
    let line = out.lines().find(|line| is_view_header(line)).unwrap_or_else(|| panic!("no view line in:\n{out}"));
    line[line.rfind('#').unwrap() + 1..line.len() - 1].to_owned()
}

fn numbered(count: u32) -> String {
    (1..=count).map(|i| format!("l{i}\n")).collect()
}

#[tokio::test]
async fn an_unchanged_file_takes_the_lines_its_read_showed_and_the_result_names_the_next_view() {
    let s = session(&[("a.txt", numbered(10).as_str())], true);
    let read = s.read("a.txt").await;
    assert!(read.starts_with("[a.txt#") && read.contains("\n2\tl2\n"), "{read}");
    let (failed, out) = s.lines("a.txt", &tag(&read), json!([{ "lines": [2, 3], "text": "two\nthree\nthree-b" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\ntwo\nthree\nthree-b\nl4\nl5\nl6\nl7\nl8\nl9\nl10\n");
    assert!(out.contains("\n1\tl1\n2\ttwo\n3\tthree\n4\tthree-b\n5\tl4\n6\tl5"), "the changed lines with their context: {out}");
    // Line 10 (l9) was not in the result's rows and the read showed it as line 9: the result's view does not take it as
    // line 10, the read's view takes it as its line 9 with no further read.
    let (failed, refused) = s.lines("a.txt", &tag(&out), json!([{ "lines": [10, 10], "text": "nine" }])).await;
    assert!(failed && refused.contains("line 10 of #") && refused.contains("not shown at that number"), "{refused}");
    let (failed, out) = s.lines("a.txt", &tag(&read), json!([{ "lines": [9, 9], "text": "nine" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\ntwo\nthree\nthree-b\nl4\nl5\nl6\nl7\nl8\nnine\nl10\n");
}

#[tokio::test]
async fn a_view_whose_file_an_earlier_edit_shifted_still_names_its_own_lines() {
    let s = session(&[("a.txt", numbered(10).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "l1\n", "new_string": "x\ny\nl1\n" })).await;
    assert!(!failed, "{out}");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [5, 5], "text": "five" }, { "after": 7, "text": "after-seven" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "x\ny\nl1\nl2\nl3\nl4\nfive\nl6\nl7\nafter-seven\nl8\nl9\nl10\n");
}

#[tokio::test]
async fn lines_whose_text_is_gone_are_refused_with_the_rows_that_let_one_resend_succeed() {
    let s = session(&[("a.txt", numbered(6).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", "l1\nl2\nchanged\nl4\nl5\nl6\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [3, 3], "text": "three" }])).await;
    assert!(failed && out.contains("no longer in the file") && out.contains("\n3\tchanged\n"), "{out}");
    assert_eq!(s.disk("a.txt"), "l1\nl2\nchanged\nl4\nl5\nl6\n", "nothing was applied");
    let (failed, out) = s.lines("a.txt", &tag(&out), json!([{ "lines": [3, 3], "text": "three" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\nl2\nthree\nl4\nl5\nl6\n");
}

/// A line whose text repeats is followed through this session's own edits; after any other change it is placed where
/// the lines right above and below it stand once with it, and refused where they do not.
#[tokio::test]
async fn repeated_text_is_followed_through_the_sessions_own_edits_and_placed_by_the_lines_beside_it_after_any_other_change() {
    let text = "fn a() {\n    x\n}\nfn b() {\n    x\n}\n";
    let s = session(&[("a.txt", text), ("b.txt", text), ("c.txt", "a\nx\nb\n")], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "fn a() {", "new_string": "// head\nfn a() {" })).await;
    assert!(!failed, "{out}");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [5, 5], "text": "    y" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "// head\nfn a() {\n    x\n}\nfn b() {\n    y\n}\n");

    let view = tag(&s.read("b.txt").await);
    s.change("b.txt", &format!("// head\n{text}"));
    let (failed, out) = s.lines("b.txt", &view, json!([{ "lines": [5, 5], "text": "    y" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("b.txt"), "// head\nfn a() {\n    x\n}\nfn b() {\n    y\n}\n");

    let view = tag(&s.read("c.txt").await);
    s.change("c.txt", "a\nx\nb\na\nx\nb\n");
    let (failed, out) = s.lines("c.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(failed && out.contains("in the file 2 times"), "{out}");
    assert_eq!(s.disk("c.txt"), "a\nx\nb\na\nx\nb\n", "nothing was applied");
}

#[tokio::test]
async fn the_one_copy_left_of_text_the_view_held_twice_is_not_taken_for_the_other() {
    let view_text = "cfg = {\n    \"a\": [\n        \"shared\",\n    ],\n    \"b\": [\n        \"shared\",\n    ],\n}\n";
    let s = session(&[("a.py", view_text)], true);
    let view = tag(&s.read("a.py").await);
    let now = view_text.replacen("\"shared\"", "\"changed\"", 1);
    s.change("a.py", &now);
    let (failed, out) = s.lines("a.py", &view, json!([{ "after": 3, "text": "        \"new\"," }])).await;
    assert!(failed && out.contains("in the file 1 time now"), "{out}");
    assert_eq!(s.disk("a.py"), now, "nothing landed in list b");
    let (failed, out) = s.lines("a.py", &tag(&out), json!([{ "after": 3, "text": "        \"new\"," }])).await;
    assert!(!failed, "the refusal's rows let one resend succeed: {out}");
    assert_eq!(s.disk("a.py"), now.replacen("\"changed\",\n", "\"changed\",\n        \"new\",\n", 1));
}

#[tokio::test]
async fn the_copy_left_whose_neighbours_match_but_whose_wider_window_does_not_is_refused() {
    let s = session(&[("a.txt", "A\nL\nx\nR\nB\nL\nx\nR\n")], true);
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", "A\nB\nL\nx\nR\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [3, 3], "text": "y" }])).await;
    assert!(failed && out.contains("which copy"), "{out}");
    assert_eq!(s.disk("a.txt"), "A\nB\nL\nx\nR\n", "the second block's copy is not overwritten");
}

#[tokio::test]
async fn text_twice_in_the_file_is_placed_where_the_lines_beside_it_stand_with_it() {
    let s = session(&[("a.txt", "A\nx\nB\nC\n")], true);
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", "Q\nx\nB\nC\nA\nx\nB\nD\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "Q\nx\nB\nC\nA\ny\nB\nD\n");
}

/// Two repeated lines, each told apart by the lines beside it, that another writer's change moved by different
/// amounts are not placed in one call.
#[tokio::test]
async fn repeated_lines_that_moved_apart_are_not_placed_together() {
    let s = session(&[("a.txt", "a\nx\nb\nc\nx\nd\n")], true);
    let view = tag(&s.read("a.txt").await);
    let now = "n\na\nx\nb\nm\nm\nc\nx\nd\n";
    s.change("a.txt", now);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "y" }, { "lines": [5, 5], "text": "z" }])).await;
    assert!(failed && out.contains("moved together"), "{out}");
    assert_eq!(s.disk("a.txt"), now);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [5, 5], "text": "z" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "n\na\nx\nb\nm\nm\nc\nz\nd\n");
}

#[tokio::test]
async fn an_ambiguous_range_is_refused_with_the_rows_of_each_place_it_may_be() {
    let s = session(&[("a.txt", "p\nx\nq\n")], true);
    let view = tag(&s.read("a.txt").await);
    let now: Vec<String> = (1..=50).map(|i| if i == 20 || i == 40 { "x".to_owned() } else { format!("f{i}") }).collect();
    s.change("a.txt", &(now.join("\n") + "\n"));
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(failed && out.contains("\n20\tx\n") && out.contains("\n40\tx\n") && out.contains("show each"), "{out}");
    let (failed, out) = s.lines("a.txt", &tag(&out), json!([{ "lines": [40, 40], "text": "y" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt").lines().nth(39), Some("y"));
}

#[tokio::test]
async fn text_once_in_the_view_and_once_in_the_file_is_placed_whatever_now_stands_beside_it() {
    let s = session(&[("a.txt", "a\nx\nb\n")], true);
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", "z\nq\nx\nw\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "z\nq\ny\nw\n");
}

#[tokio::test]
async fn a_range_whose_second_number_reads_as_a_count_is_refused_with_the_last_line_meant() {
    let s = session(&[("a.txt", numbered(8).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [5, 2], "text": "x" }])).await;
    assert!(failed && out.contains("the second number is the last line, not a count") && out.contains("[5, 6]"), "{out}");
    assert_eq!(s.disk("a.txt"), numbered(8));
}

#[tokio::test]
async fn text_copied_with_row_numbers_is_read_as_edit_reads_new_string() {
    let s = session(&[("a.txt", numbered(4).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 3], "text": "2\tl2\nnew" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\nl2\nnew\nl4\n");
    let view = tag(&out);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [3, 3], "text": "9\tnine" }])).await;
    assert!(failed && out.contains("without line-number prefixes"), "{out}");
    assert_eq!(s.disk("a.txt"), "l1\nl2\nnew\nl4\n");
}

#[tokio::test]
async fn a_line_shown_whole_at_another_number_and_truncated_at_its_own_is_not_taken_as_shown_whole() {
    let long = "z".repeat(2_500);
    let s = session(&[("a.txt", format!("l1\n{long}\nl3\nl4\n").as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "x" }])).await;
    assert!(failed && out.contains(&format!("\n2\t{long}\n")), "line 2 is shown whole at 2: {out}");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "l1\n", "new_string": "l0\nl1\n" })).await;
    assert!(!failed, "{out}");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [5, 5], "text": "four" }] })).await;
    assert!(failed && out.contains("\n3\tzzz") && !out.contains(&format!("\n3\t{long}\n")), "a refusal shows it truncated at 3: {out}");
    let (failed, refused) = s.lines("a.txt", &tag(&out), json!([{ "lines": [3, 3], "text": "short" }])).await;
    assert!(failed && refused.contains("line 3 of #") && refused.contains("shown truncated") && refused.contains(&format!("\n3\t{long}\n")), "{refused}");
    assert_eq!(s.disk("a.txt"), format!("l0\nl1\n{long}\nl3\nl4\n"));
    let (failed, out) = s.lines("a.txt", &tag(&refused), json!([{ "lines": [3, 3], "text": "short" }])).await;
    assert!(!failed, "the refusal showed it whole at 3: {out}");
    assert_eq!(s.disk("a.txt"), "l0\nl1\nshort\nl3\nl4\n");
}

#[tokio::test]
async fn an_unknown_view_is_refused_with_the_current_rows_and_their_view() {
    let s = session(&[("a.txt", numbered(5).as_str())], true);
    let (failed, out) = s.lines("a.txt", "00000000", json!([{ "lines": [2, 2], "text": "two" }])).await;
    assert!(failed && out.contains("#00000000 is not a view of a.txt") && out.contains("\n2\tl2\n"), "{out}");
    assert_eq!(s.disk("a.txt"), numbered(5), "nothing was applied");
    let (failed, out) = s.lines("a.txt", &tag(&out), json!([{ "lines": [2, 2], "text": "two" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\ntwo\nl3\nl4\nl5\n");
}

#[tokio::test]
async fn several_entries_of_one_call_all_take_the_views_numbers() {
    let s = session(&[("a.txt", numbered(8).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let edits = json!([
        { "lines": [2, 2], "text": "B" },
        { "after": 4, "text": "new" },
        { "lines": [6, 7], "text": "" },
        { "before": 1, "text": "top" },
    ]);
    let (failed, out) = s.lines("a.txt", &view, edits).await;
    assert!(!failed, "{out}");
    assert!(out.starts_with("Updated a.txt (4 edits)"), "{out}");
    assert_eq!(s.disk("a.txt"), "top\nl1\nB\nl3\nl4\nnew\nl5\nl8\n");
}

#[tokio::test]
async fn a_line_or_anchor_the_view_did_not_show_whole_is_refused_with_its_rows() {
    let long = "z".repeat(2_500);
    let s = session(&[("a.txt", numbered(30).as_str()), ("b.txt", format!("l1\n{long}\nl3\n").as_str())], true);
    let (_, out) = s.read_with(json!({ "file_path": "a.txt", "offset": 12, "limit": 3 })).await;
    let view = tag(&out);
    let (failed, refused) = s.lines("a.txt", &view, json!([{ "lines": [20, 20], "text": "x" }])).await;
    assert!(failed && refused.contains("line 20 of #") && refused.contains("not shown") && refused.contains("\n20\tl20\n"), "{refused}");
    // The refusal showed lines 18-22; line 26 is still unseen.
    let (failed, anchor) = s.lines("a.txt", &view, json!([{ "after": 26, "text": "x" }])).await;
    assert!(failed && anchor.contains("line 26 of #") && anchor.contains("not shown") && anchor.contains("\n26\tl26\n"), "{anchor}");
    assert_eq!(s.disk("a.txt"), numbered(30));
    let (failed, out) = s.lines("a.txt", &tag(&refused), json!([{ "lines": [20, 20], "text": "x" }])).await;
    assert!(!failed, "the rows a refusal returned can be edited: {out}");
    for edit in [json!({ "before": 2, "text": "x" }), json!({ "after": 2, "text": "x" })] {
        let s = session(&[("b.txt", format!("l1\n{long}\nl3\n").as_str())], true);
        let truncated = tag(&s.read("b.txt").await);
        let (failed, refused) = s.lines("b.txt", &truncated, json!([edit])).await;
        assert!(failed && refused.contains("line 2 of #") && refused.contains("shown truncated"), "{refused}");
    }
    assert_eq!(s.disk("b.txt"), format!("l1\n{long}\nl3\n"));
}

#[tokio::test]
async fn rows_a_batch_cut_after_they_were_tagged_are_not_in_the_view() {
    let row = "y".repeat(350);
    let a: String = (1..=25).map(|i| format!("{i:02}{row}\n")).collect();
    let big: String = (1..=200).map(|i| format!("{i}{row}\n")).collect();
    let names: Vec<String> = (0..6).map(|i| format!("big{i}.md")).collect();
    let mut files = vec![("a.txt", a.as_str())];
    files.extend(names.iter().map(|name| (name.as_str(), big.as_str())));
    let s = session(&files, true);
    let mut paths = vec![json!("a*.txt")];
    paths.extend(names.iter().map(|name| json!(name)));
    let (failed, out) = s.read_with(json!({ "path": paths })).await;
    assert!(!failed, "{out}");
    let mut rest = out.lines().skip_while(|line| !line.starts_with("[a.txt#"));
    let view = tag(rest.next().unwrap_or_else(|| panic!("no view of a.txt in:\n{out}")));
    let last = rest.take_while(|line| !line.is_empty()).filter_map(|line| line.split_once('\t').and_then(|(n, _)| n.parse::<u64>().ok())).last().unwrap();
    assert!(last < 25, "the batch's budget cut a.txt short: {out}");
    let (failed, refused) = s.lines("a.txt", &view, json!([{ "lines": [25, 25], "text": "x" }])).await;
    assert!(failed && refused.contains("line 25 of #") && refused.contains("not shown"), "{refused}");
    assert_eq!(s.disk("a.txt"), a);
}

#[tokio::test]
async fn an_edit_by_lines_leaves_the_other_bytes_as_they_were() {
    let s = session(&[("a.txt", "a\nb\r")], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [1, 1], "text": "x" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "x\nb\r");
}

#[tokio::test]
async fn a_view_line_copied_above_numbered_rows_into_old_string_is_no_file_text() {
    let s = session(&[("a.txt", numbered(4).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let old = format!("[a.txt#{view}]\n2\tl2\n3\tl3");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": old, "new_string": "L2\nl3" })).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\nL2\nl3\nl4\n");
}

#[tokio::test]
async fn text_edits_of_one_call_are_made_in_order_and_all_or_none_with_line_edits_on_or_off() {
    for on in [true, false] {
        let s = session(&[("a.txt", "one\ntwo\n")], on);
        for (edits, why) in [
            (
                json!([{ "old_string": "one", "new_string": "1" }, { "old_string": "three", "new_string": "3" }]),
                "Error: edits[1]: edit failed (old_string not found",
            ),
            (
                json!([{ "old_string": "one", "new_string": "two" }, { "old_string": "two", "new_string": "2" }]),
                "Error: edits[1]: edit failed (old_string found 2 times",
            ),
        ] {
            let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": edits })).await;
            assert!(failed && out.starts_with(why) && out.contains("nothing was written"), "{out}");
            assert!(out.contains("\nwith the edits before it, file excerpt lines 1-"), "{out}");
        }
        for args in [
            json!({ "file_path": "a.txt", "edits": [{ "old_string": "one", "new_string": "1" }, { "after": 0, "text": "top" }] }),
            json!({ "file_path": "a.txt", "old_string": "one", "new_string": "1", "edits": [{ "old_string": "two", "new_string": "2" }] }),
            json!({ "file_path": "a.txt", "edits": [{ "old_string": "one", "new_string": "1" }, { "old_string": "", "new_string": "2" }] }),
        ] {
            let (failed, out) = s.edit(args).await;
            assert!(failed && out.contains("edits"), "{out}");
        }
        assert_eq!(s.disk("a.txt"), "one\ntwo\n", "no refused call wrote anything");
        let edits = json!([{ "old_string": "one", "new_string": "uno" }, { "old_string": "uno\ntwo", "new_string": "o o", }, { "old_string": "o", "new_string": "x", "replace_all": true }]);
        let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": edits })).await;
        assert!(!failed && out.starts_with("Updated a.txt (4 replacements)"), "{out}");
        assert_eq!(s.disk("a.txt"), "x x\n");
    }
}

#[tokio::test]
async fn edits_beside_another_form_are_refused_before_any_write_and_only_line_edits_are_called_off() {
    for on in [true, false] {
        let s = session(&[("a.txt", "one\ntwo\n")], on);
        s.read("a.txt").await;
        let line = json!([{ "lines": [2, 2], "text": "2" }]);
        for args in [
            json!({ "file_path": "a.txt", "old_string": "one", "new_string": "1", "edits": line }),
            json!({ "file_path": "a.txt", "old_str": "one", "new_str": "1", "edits": [{ "oldText": "two", "newText": "2" }] }),
            json!({ "file_path": "a.txt", "op": "delete", "edits": line }),
            json!({ "file_path": "a.txt", "op": "delete", "edits": [{ "old_string": "two", "new_string": "2" }] }),
            json!({ "file_path": "a.txt", "op": "overwrite", "new_string": "1", "edits": line }),
            json!({ "file_path": "a.txt", "edits": [] }),
            json!({ "file_path": "a.txt", "edits": [{ "oldText": "two", "newText": "2" }] }),
        ] {
            let (failed, out) = s.edit(args.clone()).await;
            assert!(failed && !out.contains("is off") && out.contains("old_string"), "{args}: {out}");
            assert_eq!(s.disk("a.txt"), "one\ntwo\n", "{args}");
        }
        let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": line })).await;
        assert_eq!((failed, out.contains("edit by lines is off")), (!on, !on), "{out}");
    }
}

/// The braces repeat, so only what the call's edits did to the lines tells which one the old view's number names.
#[tokio::test]
async fn an_older_views_lines_are_followed_through_every_text_edit_of_a_call() {
    let s = session(&[("a.txt", "a\n}\nb\n}\nc\n}\n")], true);
    let view = tag(&s.read("a.txt").await);
    let edits = json!([
        { "old_string": "a\n}\n", "new_string": "a\n" },
        { "old_string": "b\n", "new_string": "b\nb2\nb3\nb4\n" },
        { "old_string": "b3\nb4\n", "new_string": "b3\n" }
    ]);
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": edits })).await;
    assert!(!failed, "{out}");
    let now = "a\nb\nb2\nb3\n}\nc\n}\n";
    assert_eq!(s.disk("a.txt"), now);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "gone" }])).await;
    assert!(failed, "the brace the first edit removed is no other brace: {out}");
    assert_eq!(s.disk("a.txt"), now);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [4, 4], "text": "end" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "a\nb\nb2\nb3\nend\nc\n}\n");
}

/// Writes `count` other texts to `file`, reading each, so that the views the session held of it before are evicted.
async fn read_later_versions(s: &Session, file: &str, count: u32) {
    for i in 0..count {
        s.change(file, &format!("version {i}\n"));
        s.read(file).await;
    }
}

#[tokio::test]
async fn a_view_evicted_by_later_versions_is_refused_once_the_file_changed_and_says_so() {
    let s = session(&[("a.txt", numbered(6).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    read_later_versions(&s, "a.txt", 5).await;
    let now = "l1\nl2\nl3\nchanged\nl5\nl6\n";
    s.change("a.txt", now);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [3, 3], "text": "three" }])).await;
    assert!(failed && out.contains(&format!("#{view} was evicted for later views of a.txt, and the file has changed")), "{out}");
    assert_eq!(s.disk("a.txt"), now, "nothing was applied");
}

#[tokio::test]
async fn edits_without_a_view_take_the_newest_views_numbers_while_the_file_is_its_bytes() {
    let s = session(&[("a.txt", numbered(4).as_str())], true);
    s.read("a.txt").await;
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [2, 2], "text": "two" }] })).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\ntwo\nl3\nl4\n");
    let spec = s.edit.spec();
    assert!(spec.input_schema.get("dependentRequired").is_none(), "the schema holds only keywords every provider takes");
    let view = spec.input_schema["properties"]["view"]["description"].as_str().unwrap_or_default();
    assert!(!view.contains("Required") && view.contains("followed through later changes"), "{view}");
}

#[tokio::test]
async fn edits_without_a_view_are_refused_once_the_file_changed_and_name_the_current_tag() {
    let s = session(&[("a.txt", numbered(4).as_str())], true);
    let shown = tag(&s.read("a.txt").await);
    let now = "l0\nl1\nl2\nl3\nl4\n";
    s.change("a.txt", now);
    let edits = json!({ "file_path": "a.txt", "edits": [{ "lines": [2, 2], "text": "two" }] });
    let (failed, out) = s.edit(edits.clone()).await;
    let current = tag(&out);
    assert!(failed && out.contains(&format!("newest read view, #{shown}, and the file has changed")) && current != shown, "{out}");
    assert!(out.contains(&format!("\n4\tl3\n[a.txt#{current}]\na.txt is now the view on the line above")), "the current tag stands below the rows: {out}");
    assert_eq!(s.disk("a.txt"), now, "the newest view's numbers were not taken for the changed file");
    let (failed, again) = s.edit(edits).await;
    assert!(
        failed && again.contains(&format!("newest read view, #{shown}, and the file has changed")),
        "a refusal's rows serve no edit without a view: {again}"
    );
    let (failed, out) = s.lines("a.txt", &current, json!([{ "lines": [2, 2], "text": "two" }])).await;
    assert!(!failed, "the refusal's rows are numbered in the file as it is: {out}");
    assert_eq!(s.disk("a.txt"), "l0\ntwo\nl2\nl3\nl4\n");
}

#[tokio::test]
async fn a_row_a_search_showed_is_edited_by_its_number_and_one_it_did_not_show_comes_back_in_the_refusal() {
    let s = session(&[("a.txt", numbered(30).as_str())], true);
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("l20"), "{found}");
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [25, 25], "text": "x" }] })).await;
    assert!(failed && refused.contains("line 25 of #") && refused.contains("not shown at that number") && refused.contains("\n25\tl25\n"), "{refused}");
    assert_eq!(s.disk("a.txt"), numbered(30), "nothing was applied");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [20, 20], "text": "twenty" }] })).await;
    assert!(!failed, "no read between: {out}");
    assert_eq!(s.disk("a.txt").lines().nth(19), Some("twenty"));
}

#[tokio::test]
async fn a_row_a_search_showed_serves_no_edit_of_its_own_response_nor_once_its_text_left_that_number() {
    let s = session(&[("a.txt", numbered(30).as_str()), ("b.txt", numbered(30).as_str())], true);
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("l20"), "{found}");
    s.same_response();
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [20, 20], "text": "twenty" }] })).await;
    assert!(
        failed && refused.contains("no line of a.txt is held as a read, a search or an edit showed it to you"),
        "the model wrote the edit before the search answered: {refused}"
    );
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "path": "b.txt", "context": 0 })).await;
    assert!(!failed && found.contains("l20"), "{found}");
    s.change("b.txt", &format!("top\n{}", numbered(30)));
    let (failed, refused) = s.edit(json!({ "file_path": "b.txt", "edits": [{ "lines": [20, 20], "text": "twenty" }] })).await;
    assert!(failed && refused.contains("\n20\tl19\n"), "line 20 is other text now: {refused}");
    assert_eq!(s.disk("b.txt"), format!("top\n{}", numbered(30)), "nothing was applied");
}

#[tokio::test]
async fn rows_a_refusal_shows_are_bounded_as_a_reads_and_only_those_become_editable() {
    let row = "y".repeat(100);
    let text: String = (1..=3000).map(|i| format!("{i}{row}\n")).collect();
    let s = session(&[("a.txt", text.as_str())], true);
    let view = tag(&s.read_with(json!({ "file_path": "a.txt", "offset": 1, "limit": 1 })).await.1);
    let (failed, refused) = s.lines("a.txt", &view, json!([{ "lines": [2, 3000], "text": "x" }])).await;
    let cap = super::super::common::output_max_bytes();
    assert!(failed && refused.len() <= cap + 1024 && refused.contains(&format!("\n2\t2{row}\n")) && refused.contains("rows left out"), "{}", refused.len());
    let last = refused.lines().filter_map(|line| line.split_once('\t').and_then(|(n, _)| n.parse::<u64>().ok())).last().unwrap();
    assert!(last < 3000, "{last}");
    let shown = tag(&refused);
    let (failed, out) = s.lines("a.txt", &shown, json!([{ "lines": [3000, 3000], "text": "x" }])).await;
    assert!(failed && out.contains("line 3000 of #") && out.contains("not shown"), "a row left out is not editable: {out}");
    let (failed, out) = s.lines("a.txt", &shown, json!([{ "lines": [last, last], "text": "x" }])).await;
    assert!(!failed, "a row the refusal showed is: {out}");
}

#[tokio::test]
async fn rows_an_edit_moved_are_not_taken_without_a_view_and_the_refusals_tag_takes_them() {
    let s = session(&[("a.txt", numbered(10).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "before": 1, "text": "top" }])).await;
    assert!(!failed, "{out}");
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [8, 8], "text": "eight" }] })).await;
    assert!(failed && refused.contains("newest read view, #") && refused.contains("has changed since") && refused.contains("\n8\tl7\n"), "{refused}");
    assert_eq!(s.disk("a.txt"), format!("top\n{}", numbered(10)), "line 8 of the read is not taken for line 8 now");
    let (failed, out) = s.lines("a.txt", &tag(&refused), json!([{ "lines": [8, 8], "text": "eight" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "top\nl1\nl2\nl3\nl4\nl5\nl6\neight\nl8\nl9\nl10\n");
}

#[tokio::test]
async fn a_second_edit_without_a_view_after_an_edit_is_refused_with_its_rows_and_not_written() {
    let s = session(&[("a.txt", "A\nB\nC\n")], true);
    s.read("a.txt").await;
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "before": 1, "text": "X" }] })).await;
    assert!(!failed, "{out}");
    // Numbered in the read, as the model wrote both calls of one response before either result reached it.
    s.same_response();
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [2, 2], "text": "B2" }] })).await;
    assert!(failed && refused.contains("has changed since") && refused.contains("\n1\tX\n2\tA\n3\tB\n4\tC\n[a.txt#"), "{refused}");
    assert_eq!(s.disk("a.txt"), "X\nA\nB\nC\n", "the first edit applied and the second wrote nothing");
    let (failed, out) = s.lines("a.txt", &tag(&refused), json!([{ "lines": [3, 3], "text": "B2" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "X\nA\nB2\nC\n");
}

#[tokio::test]
async fn an_edit_without_a_view_in_the_response_of_a_read_takes_none_of_that_reads_rows() {
    let s = session(&[("a.txt", numbered(10).as_str())], true);
    s.read("a.txt").await;
    // Another agent rewrites the file; one response reads it again and edits by the numbers of the read the model had.
    let now = format!("new\n{}", numbered(10));
    s.change("a.txt", &now);
    s.read("a.txt").await;
    s.same_response();
    let edits = json!({ "file_path": "a.txt", "edits": [{ "lines": [2, 2], "text": "two" }] });
    let (failed, refused) = s.edit(edits.clone()).await;
    assert!(failed && refused.contains("as earlier responses delivered it") && refused.contains("not shown"), "{refused}");
    assert_eq!(s.disk("a.txt"), now, "line 2 of the read the model had is not written over the line now at 2");
    let (failed, out) = s.edit(edits).await;
    assert!(!failed, "the next response has the second read: {out}");
    assert_eq!(s.disk("a.txt"), format!("new\ntwo\n{}", numbered(10).replacen("l1\n", "", 1)));
}

#[tokio::test]
async fn a_caller_that_does_not_number_its_responses_gets_no_edit_without_a_view() {
    let s = session(&[("a.txt", numbered(4).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let mut ctx = s.ctx.take().expect("the session's context");
    ctx.options.response = None;
    let (failed, out) = text_of(s.edit.call(&ctx, json!({ "file_path": "a.txt", "edits": [{ "lines": [2, 2], "text": "two" }] })).await);
    assert!(failed && out.contains(&format!("does not number its responses: name the view they come from (a.txt's newest read view is #{view})")), "{out}");
    assert!(out.contains(&format!("[a.txt#{}]\na.txt is now the view on the line above", tag(&out))), "{out}");
    let (failed, out) = text_of(s.edit.call(&ctx, json!({ "file_path": "a.txt", "view": view, "edits": [{ "lines": [2, 2], "text": "two" }] })).await);
    assert!(!failed, "a named view still serves it: {out}");
    assert_eq!(s.disk("a.txt"), "l1\ntwo\nl3\nl4\n");
}

#[tokio::test]
async fn a_tag_two_texts_share_is_refused_once_one_of_them_was_evicted() {
    let (first, second) = ("version 712\n", "version 10007\n");
    let tag_of = |text: &str| super::super::view::tag_of_lines(&super::super::view::text_lines(text));
    assert_eq!(tag_of(first), tag_of(second), "the two texts share a tag");
    let s = session(&[("a.txt", first)], true);
    let view = tag(&s.read("a.txt").await);
    read_later_versions(&s, "a.txt", 5).await;
    s.change("a.txt", second);
    let out = s.read("a.txt").await;
    assert!(out.contains("version 10007") && !out.contains(&format!("#{view}]")), "the second text is not named by the first's tag: {out}");
    let (failed, refused) = s.lines("a.txt", &view, json!([{ "lines": [1, 1], "text": "edited" }])).await;
    assert!(failed && refused.contains(&format!("#{view} was evicted for later views of a.txt, and the file has changed")), "{refused}");
    assert_eq!(s.disk("a.txt"), second, "the second text is not edited under the first's tag");
}

#[tokio::test]
async fn an_evicted_view_is_refused_when_only_the_files_bytes_changed() {
    for now in ["l1\r\nl2\r\nl3\r\n", "l1\nl2\nl3", "\u{feff}l1\nl2\nl3\n"] {
        let s = session(&[("a.txt", "l1\nl2\nl3\n")], true);
        let view = tag(&s.read("a.txt").await);
        read_later_versions(&s, "a.txt", 5).await;
        s.change("a.txt", now);
        let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "two" }])).await;
        assert!(failed && out.contains(&format!("#{view} was evicted for later views of a.txt, and the file has changed")), "{now:?}: {out}");
        assert_eq!(s.disk("a.txt"), now, "nothing was applied");
    }
}

#[tokio::test]
async fn rows_an_evicted_view_showed_do_not_carry_to_the_same_text_in_other_bytes() {
    let s = session(&[("a.txt", numbered(6).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    read_later_versions(&s, "a.txt", 5).await;
    let crlf = numbered(6).replace('\n', "\r\n");
    s.change("a.txt", &crlf);
    let (failed, one) = s.read_with(json!({ "file_path": "a.txt", "offset": 1, "limit": 1 })).await;
    assert!(!failed && one.contains(&format!("#{view}]")), "the same text has the same tag: {one}");
    let (failed, refused) = s.lines("a.txt", &view, json!([{ "lines": [5, 5], "text": "five" }])).await;
    assert!(failed && refused.contains("line 5 of #") && refused.contains("not shown"), "{refused}");
    assert_eq!(s.disk("a.txt"), crlf, "nothing was applied");
}

fn with_line(count: u32, at: u32, text: &str) -> String {
    (1..=count).map(|i| if i == at { format!("{text}\n") } else { format!("l{i}\n") }).collect()
}

#[tokio::test]
async fn a_broad_search_shows_the_sample_for_editing_but_not_the_other_match_numbers() {
    let body = "  common first\n  common second\n";
    let s = session(&[("a.txt", body), ("b.txt", body), ("c.txt", body), ("d.txt", body)], true);
    let (failed, found) = s.grep(json!({ "pattern": "common" })).await;
    assert!(!failed && found.contains("1\t  common first") && !found.contains("common second"), "{found}");
    let change = |file: &str, n: u64| json!({ "file_path": file, "edits": [{ "lines": [n, n], "text": "changed" }] });
    assert!(s.edit(change("a.txt", 2)).await.0);
    assert_eq!(s.disk("a.txt"), body);
    let (failed, out) = s.edit(change("b.txt", 1)).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("b.txt"), "changed\n  common second\n");
}

#[tokio::test]
async fn only_matching_is_not_a_source_view_even_when_a_match_covers_the_line() {
    let s = session(&[("a.txt", "needle\n")], true);
    let (failed, found) = s.grep(json!({ "pattern": "needle", "path": "a.txt", "-o": true })).await;
    assert!(!failed && found.contains("needle"), "{found}");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [1, 1], "text": "x" }] })).await;
    assert!(failed, "{out}");
    assert_eq!(s.disk("a.txt"), "needle\n");
}

#[tokio::test]
async fn a_long_search_answer_cut_to_a_grouped_page_shows_only_the_rows_it_prints() {
    let row = "m".repeat(100);
    let text: String = (1..=300).map(|i| format!("{i}{row}\n")).collect();
    let s = session(&[("a.txt", text.as_str())], true);
    let (failed, found) = s.grep(json!({ "pattern": "m{100}", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains(&format!("\n5\t5{row}")) && !found.contains("\n150\t"), "{found}");
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [150, 150], "text": "x" }] })).await;
    assert!(failed, "the page leaves the row out: {refused}");
    assert_eq!(s.disk("a.txt"), text, "nothing was applied");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [5, 5], "text": "x" }] })).await;
    assert!(!failed && s.disk("a.txt").lines().nth(4) == Some("x"), "the page shows the row: {out}");
}

#[tokio::test]
async fn a_row_a_later_read_showed_as_another_line_is_not_taken_from_the_search_before_it() {
    let s = session(&[("a.txt", numbered(30).as_str())], true);
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("l20"), "{found}");
    s.change("a.txt", &with_line(30, 20, "other"));
    assert!(s.read("a.txt").await.contains("20\tother"));
    s.change("a.txt", &numbered(30));
    s.read_with(json!({ "file_path": "a.txt", "offset": 1, "limit": 5 })).await;
    // Refusals in between push the read that showed the other line out of the views kept.
    for _ in 0..4 {
        let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [20, 20], "text": "x" }] })).await;
        assert!(failed, "the newest showing of line 20 was another line: {refused}");
    }
    assert_eq!(s.disk("a.txt"), numbered(30), "nothing was applied");
}

/// The file as read has `x` twice; another writer removed the first with the line below it. The one `x` left could be
/// either, so neither number is placed on it, with the view named or without.
#[tokio::test]
async fn one_copy_left_of_two_is_neither_of_them() {
    for named in [true, false] {
        for line in [2, 4] {
            let s = session(&[("a.txt", "A\nx\nB\nx\nC\n")], true);
            let view = tag(&s.read("a.txt").await);
            s.change("a.txt", "A\nx\nC\n");
            let edits = json!([{ "lines": [line, line], "text": "y" }]);
            let (failed, out) = if named { s.lines("a.txt", &view, edits).await } else { s.edit(json!({ "file_path": "a.txt", "edits": edits })).await };
            assert!(failed, "line {line}, named {named}: {out}");
            assert_eq!(s.disk("a.txt"), "A\nx\nC\n");
        }
    }
}

/// Three copies of `A x B` and another writer's change elsewhere: what stands around a copy does not prove which it is.
#[tokio::test]
async fn copies_are_not_told_apart_by_what_stands_around_them_after_another_writers_change() {
    let text = "U\nA\nx\nB\nV\nD\nA\nx\nB\nW\nU\nA\nx\nZ\nL\n";
    let s = session(&[("a.txt", text)], true);
    let view = tag(&s.read("a.txt").await);
    let now = text.replace("V\n", "V2\n");
    s.change("a.txt", &now);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [3, 3], "text": "first" }])).await;
    assert!(failed && out.contains("in the file 3 times"), "{out}");
    assert_eq!(s.disk("a.txt"), now);
}

/// This session's own edit removed the first `x` and the line below it and changed the last line.
/// The view's line 2 is the one removed, not the `x` that now stands at line 2; its line 4 is that one.
#[tokio::test]
async fn a_line_this_sessions_edit_removed_is_not_the_copy_of_it_that_was_kept() {
    let s = session(&[("a.txt", "A\nx\nB\nx\nC\n")], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 3], "text": "" }, { "lines": [5, 5], "text": "D" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "A\nx\nD\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(failed && out.contains("changed or removed it"), "{out}");
    assert_eq!(s.disk("a.txt"), "A\nx\nD\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [4, 4], "text": "y" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "A\ny\nD\n");
}

/// A string edit removed `x`, a line and the front of `prefix-x`: the `x` left of that line is no line of the text
/// before, so neither the read's tag nor the result's names it by the number of the `x` removed.
#[tokio::test]
async fn text_a_string_edit_laid_bare_is_not_the_line_it_removed() {
    let s = session(&[("a.txt", "A\nx\nB\nprefix-x\nC\nx\nD\n")], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "x\nB\nprefix-", "new_string": "" })).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "A\nx\nC\nx\nD\n");
    for named in [view.clone(), tag(&out)] {
        let (failed, refused) = s.lines("a.txt", &named, json!([{ "lines": [2, 2], "text": "y" }])).await;
        assert!(failed, "#{named}: {refused}");
    }
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [6, 6], "text": "y" }])).await;
    assert!(!failed, "the last x was left alone: {out}");
    assert_eq!(s.disk("a.txt"), "A\nx\nC\ny\nD\n");
}

/// With no read: a search showed line 1 and the second `x` at line 8, then two lines went in above. An edit of line 1
/// without a view does not make the search's stale row a row of its result's view.
#[tokio::test]
async fn a_search_row_of_a_file_changed_since_is_no_row_of_a_later_results_view() {
    let s = session(&[("a.txt", "L1\nL2\nL3\nL4\nA\nx\nB\nx\nC\n")], true);
    let (failed, found) = s.grep(json!({ "pattern": "^(L1|x)$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("8\tx"), "{found}");
    let now = "L1\nL2\nL3\nL4\nn1\nn2\nA\nx\nB\nx\nC\n";
    s.change("a.txt", now);
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [1, 1], "text": "one" }] })).await;
    assert!(!failed, "{out}");
    let (failed, refused) = s.lines("a.txt", &tag(&out), json!([{ "lines": [8, 8], "text": "y" }])).await;
    assert!(failed, "{refused}");
    assert_eq!(s.disk("a.txt"), now.replace("L1\n", "one\n"));
}

/// A view of line 1 only is named after two lines went in above; a search then showed the first `x`, now line 4. The
/// view's line 4 is the other `x`: the search's row is not a row of it.
#[tokio::test]
async fn a_search_row_is_not_taken_for_the_named_views_line_at_that_number() {
    let s = session(&[("a.txt", "A\nx\nB\nx\nC\n")], true);
    let view = tag(&s.read_with(json!({ "file_path": "a.txt", "offset": 1, "limit": 1 })).await.1);
    let now = "n1\nn2\nA\nx\nB\nx\nC\n";
    s.change("a.txt", now);
    let (failed, found) = s.grep(json!({ "pattern": "^x$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("4\tx"), "{found}");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [4, 4], "text": "second" }])).await;
    assert!(failed, "{out}");
    assert_eq!(s.disk("a.txt"), now);
}

/// A file written whole shows no numbered row: its lines are edited by number under the result's tag, not without one.
#[tokio::test]
async fn a_file_written_whole_is_edited_by_number_only_under_its_tag() {
    let s = session(&[("a.txt", "old\n")], true);
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "op": "overwrite", "new_string": numbered(30) })).await;
    assert!(!failed, "{out}");
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [20, 20], "text": "x" }] })).await;
    assert!(failed, "{refused}");
    let (failed, out) = s.lines("a.txt", &tag(&out), json!([{ "lines": [20, 20], "text": "x" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), numbered(30).replace("l20\n", "x\n"));
}

/// A replacement over lines that end differently keeps each line's own ending.
#[tokio::test]
async fn a_replacement_keeps_each_replaced_lines_own_ending() {
    let s = session(&[("a.txt", "a\r\nb\nc\r\n")], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [1, 2], "text": "A\nB" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "A\r\nB\nc\r\n");
}

#[tokio::test]
async fn rows_of_a_call_whose_result_was_cut_short_afterwards_are_no_rows_shown() {
    let s = session(&[("a.txt", numbered(30).as_str()), ("b.txt", numbered(30).as_str())], true);
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("l20"), "{found}");
    s.state.withhold_results("lines", 1, &["c1".to_owned()]);
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [20, 20], "text": "x" }] })).await;
    assert!(failed, "the answer reached the model as a preview: {refused}");
    let view = tag(&s.read("b.txt").await);
    let (failed, out) = s.lines("b.txt", &view, json!([{ "lines": [10, 10], "text": "ten" }])).await;
    assert!(!failed, "{out}");
    s.state.withhold_results("lines", 4, &["c4".to_owned()]);
    let (failed, refused) = s.edit(json!({ "file_path": "b.txt", "edits": [{ "lines": [10, 10], "text": "x" }] })).await;
    assert!(failed, "the edit's result too: {refused}");
    assert_eq!(s.disk("a.txt"), numbered(30), "nothing was applied");
}

/// A read of line 20 joined the view an earlier read named, and its result never reached the model: the tag names the
/// first read's row still, and not that one.
#[tokio::test]
async fn a_row_taken_back_is_no_row_of_the_view_it_joined_under_its_tag_either() {
    let s = session(&[("a.txt", numbered(30).as_str())], true);
    let view = tag(&s.read_with(json!({ "file_path": "a.txt", "offset": 1, "limit": 1 })).await.1);
    let (failed, out) = s.read_with(json!({ "file_path": "a.txt", "offset": 20, "limit": 1 })).await;
    assert!(!failed && tag(&out) == view, "{out}");
    s.state.withhold_results("lines", 2, &["c2".to_owned()]);
    let (failed, refused) = s.lines("a.txt", &view, json!([{ "lines": [20, 20], "text": "x" }])).await;
    assert!(failed, "{refused}");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [1, 1], "text": "one" }])).await;
    assert!(!failed, "the row the first read delivered stands: {out}");
}

/// The lines above the one copy left are the first copy's and the line below it the second's: more lines agreeing on
/// one side do not make it the first.
#[tokio::test]
async fn a_copy_another_copys_neighbour_stands_beside_is_not_placed() {
    for (named, line) in [(true, 3), (true, 5), (false, 3)] {
        let s = session(&[("a.txt", "P\nA\nx\nB\nx\nC\n")], true);
        let view = tag(&s.read("a.txt").await);
        s.change("a.txt", "P\nA\nx\nC\n");
        let edits = json!([{ "lines": [line, line], "text": "y" }]);
        let (failed, out) = if named { s.lines("a.txt", &view, edits).await } else { s.edit(json!({ "file_path": "a.txt", "edits": edits })).await };
        assert!(failed, "line {line}, named {named}: {out}");
        assert_eq!(s.disk("a.txt"), "P\nA\nx\nC\n");
    }
}

/// Both copies had `C` right below them, and one was removed with two lines beside it. Another writer made the change,
/// so the copy left is taken for the one whose lines right above and below it still stand with it.
#[tokio::test]
async fn a_copy_left_is_the_one_whose_lines_beside_it_stand_with_it() {
    for named in [true, false] {
        let s = session(&[("a.txt", "P\nA\nx\nC\nB\nx\nC\nD\n")], true);
        let view = tag(&s.read("a.txt").await);
        s.change("a.txt", "P\nA\nx\nC\nD\n");
        for line in [6, 3] {
            let edits = json!([{ "lines": [line, line], "text": "y" }]);
            let (failed, out) = if named { s.lines("a.txt", &view, edits).await } else { s.edit(json!({ "file_path": "a.txt", "edits": edits })).await };
            assert_eq!(failed, line == 6, "line {line}, named {named}: {out}");
        }
        assert_eq!(s.disk("a.txt"), "P\nA\ny\nC\nD\n");
    }
}

/// Every `x` with a `B` below it was removed; the `x` left is line 2 now, where the first removed one stood.
#[tokio::test]
async fn lines_removed_all_over_do_not_lend_their_numbers_either() {
    let s = session(&[("a.txt", "A\nx\nB\nx\nC\nx\nB\nD\n")], true);
    s.read("a.txt").await;
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "x\nB\n", "new_string": "", "replace_all": true })).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "A\nx\nC\nD\n");
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [2, 2], "text": "y" }] })).await;
    assert!(failed, "{refused}");
}

/// A call that named no view placed only the line it named; the read it took its numbers from is of other bytes, so
/// its other rows are not rows of the call's result.
#[tokio::test]
async fn a_bare_edit_after_a_change_does_not_pass_on_rows_it_did_not_place() {
    let s = session(&[("a.txt", "L1\nL2\nL3\nL4\nA\nx\nB\nx\nC\n")], true);
    s.read("a.txt").await;
    s.change("a.txt", "L1\nL2\nL3\nL4\nn1\nn2\nA\nx\nB\nx\nC\n");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [1, 1], "text": "one" }] })).await;
    assert!(!failed, "{out}");
    let (failed, refused) = s.lines("a.txt", &tag(&out), json!([{ "lines": [8, 8], "text": "second" }])).await;
    assert!(failed, "line 8 of the read was the other x: {refused}");
    assert_eq!(s.disk("a.txt"), "one\nL2\nL3\nL4\nn1\nn2\nA\nx\nB\nx\nC\n");
}

/// A replacement removed the first `x` with the line below it, so the second is line 2 now. The read's line 2 is gone:
/// its number is not the copy's that is left.
#[tokio::test]
async fn a_line_a_replacement_removed_does_not_lend_its_number_to_the_copy_left() {
    let s = session(&[("a.txt", "A\nx\nB\nx\nC\n")], true);
    s.read("a.txt").await;
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "x\nB\n", "new_string": "" })).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "A\nx\nC\n");
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [2, 2], "text": "y" }] })).await;
    assert!(failed, "{refused}");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [1, 1], "text": "a" }] })).await;
    assert!(!failed, "line 1 kept its number: {out}");
    assert_eq!(s.disk("a.txt"), "a\nx\nC\n");
}

/// A list of files or of counts shows no row, under the mode's older spelling too.
#[tokio::test]
async fn an_answer_that_lists_files_or_counts_shows_no_row_however_its_mode_is_spelled() {
    let s = session(&[("a.txt", numbered(30).as_str())], true);
    for args in [
        json!({ "pattern": "^l20$", "mode": "files" }),
        json!({ "pattern": "^l20$", "output_mode": "files_with_matches" }),
        json!({ "pattern": "^l20$", "mode": "count" }),
        json!({ "pattern": "^l20$", "output_mode": "count" }),
    ] {
        let (failed, found) = s.grep(args.clone()).await;
        assert!(!failed && found.contains("a.txt"), "{args}: {found}");
        let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [20, 20], "text": "x" }] })).await;
        assert!(failed, "{args}: {refused}");
    }
    assert_eq!(s.disk("a.txt"), numbered(30), "nothing was applied");
}

/// One response reads `a.txt` whole and searches both files; the search's answer is the one cut short. The read's rows
/// stand, in the file the search also showed and at a number both showed, and the search's own rows do not.
#[tokio::test]
async fn a_call_cut_short_takes_back_its_own_rows_and_not_those_of_the_calls_beside_it() {
    let s = session(&[("a.txt", numbered(30).as_str()), ("b.txt", numbered(30).as_str())], true);
    s.read("a.txt").await;
    s.same_response();
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "context": 0 })).await;
    assert!(!failed && found.contains("a.txt") && found.contains("b.txt"), "{found}");
    s.state.withhold_results("lines", 1, &["c2".to_owned()]);
    let (failed, refused) = s.edit(json!({ "file_path": "b.txt", "edits": [{ "lines": [20, 20], "text": "x" }] })).await;
    assert!(failed, "only the search showed b.txt, and it was cut short: {refused}");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [20, 20], "text": "twenty" }] })).await;
    assert!(!failed, "the read beside the search reached the model whole: {out}");
    assert_eq!(s.disk("b.txt"), numbered(30), "nothing of b.txt was applied");
}

/// A read showed `x` at line 4; two lines then went in above. Line 4 is `x` again, but the other one: the number the read
/// showed names the line that moved to 6, so without a view it is refused, and the read's view places it by the lines
/// beside it.
#[tokio::test]
async fn a_line_that_reads_the_same_at_its_number_but_is_another_occurrence_is_not_taken_without_a_view() {
    let s = session(&[("a.txt", "A\nx\nB\nx\nC\n")], true);
    let view = tag(&s.read("a.txt").await);
    let now = "n1\nn2\nA\nx\nB\nx\nC\n";
    s.change("a.txt", now);
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [4, 4], "text": "second" }] })).await;
    assert!(failed && refused.contains("has changed since"), "{refused}");
    assert_eq!(s.disk("a.txt"), now, "the first x was not written over");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [4, 4], "text": "second" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "n1\nn2\nA\nx\nB\nsecond\nC\n");
}

/// A repeated line that kept its number still serves an edit without a view after this session's own edit above it,
/// and after another writer's change where the lines beside it still stand with it.
#[tokio::test]
async fn a_repeated_line_that_kept_its_place_is_taken_without_a_view_after_a_change_elsewhere() {
    let s = session(&[("a.txt", "A\nx\nB\nx\nC\n"), ("b.txt", "A\nx\nB\nx\nC\n")], true);
    s.read("a.txt").await;
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "A", "new_string": "A2" })).await;
    assert!(!failed, "{out}");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [4, 4], "text": "second" }] })).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "A2\nx\nB\nsecond\nC\n");
    s.read("b.txt").await;
    s.change("b.txt", "A2\nx\nB\nx\nC\n");
    let (failed, refused) = s.edit(json!({ "file_path": "b.txt", "edits": [{ "lines": [2, 2], "text": "first" }] })).await;
    assert!(failed, "the line above it is not the one the read showed: {refused}");
    let (failed, out) = s.edit(json!({ "file_path": "b.txt", "edits": [{ "lines": [4, 4], "text": "second" }] })).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("b.txt"), "A2\nx\nB\nsecond\nC\n");
}

/// A read showed lines 2 and 3; this session's string edit then removed them, leaving another `x` at line 2, and a
/// search showed line 3. The read's line 2 is not the line there now, whatever the search showed beside it.
#[tokio::test]
async fn a_reads_row_this_sessions_edit_removed_does_not_stand_for_the_copy_now_at_its_number() {
    let s = session(&[("a.txt", "A\nx\nB\nx\nC\n")], true);
    s.read("a.txt").await;
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "x\nB\n", "new_string": "" })).await;
    assert!(!failed, "{out}");
    let (failed, found) = s.grep(json!({ "pattern": "^C$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("3\tC"), "{found}");
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [2, 3], "text": "y" }] })).await;
    assert!(failed, "{refused}");
    assert_eq!(s.disk("a.txt"), "A\nx\nC\n");
}

/// Another writer put back the text this session's edit had changed, and a read showed it: what that edit kept says
/// nothing of the file after the next change by another writer.
#[tokio::test]
async fn an_edit_of_a_text_another_writer_put_back_says_nothing_of_a_later_read_of_it() {
    let s = session(&[("a.txt", "x\nx\nz\n")], true);
    s.read("a.txt").await;
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "x\nz\n", "new_string": "z\n" })).await;
    assert!(!failed, "{out}");
    s.change("a.txt", "x\nx\nz\n");
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", "x\nz\n");
    let (failed, refused) = s.lines("a.txt", &view, json!([{ "lines": [1, 1], "text": "Y" }])).await;
    assert!(failed, "{refused}");
    assert_eq!(s.disk("a.txt"), "x\nz\n");
}

/// A search showed the first `x`, at line 2, of a file another writer changed. A call under an older view names that
/// number twice: in a range that still stands there, and as the anchor of an insert, which the view's lines place at
/// the other `x`. The search's row is no row of the anchor.
#[tokio::test]
async fn a_search_row_serves_no_entry_whose_own_lines_stand_elsewhere() {
    let s = session(&[("a.txt", "A\nx\nB\nC\n")], true);
    let view = tag(&s.read_with(json!({ "file_path": "a.txt", "offset": 3, "limit": 2 })).await.1);
    let now = "Z\nx\nB\nC\nA\nx\nB\n";
    s.change("a.txt", now);
    let (failed, found) = s.grep(json!({ "pattern": "^x$", "path": "a.txt", "context": 0, "limit": 1 })).await;
    assert!(!failed && found.contains("2\tx"), "{found}");
    let (failed, refused) = s.lines("a.txt", &view, json!([{ "before": 2, "text": "new" }, { "lines": [2, 4], "text": "y" }])).await;
    assert!(failed, "{refused}");
    assert_eq!(s.disk("a.txt"), now);
}

/// A range that reaches past the end of the text a read showed is taken only where the lines the read did show of it
/// are placed.
#[tokio::test]
async fn a_range_past_the_end_of_the_text_read_is_placed_by_the_lines_read_of_it() {
    let s = session(&[("a.txt", "A\nx\nx\n")], true);
    s.read("a.txt").await;
    let now = "A\nx\nC\nD\n";
    s.change("a.txt", now);
    let (failed, found) = s.grep(json!({ "pattern": "^[CD]$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("4\tD"), "{found}");
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [2, 4], "text": "Y" }] })).await;
    assert!(failed, "{refused}");
    assert_eq!(s.disk("a.txt"), now);
}

/// With no read: a search showed both `x`. A string edit that removed the first leaves its row no row of the one left;
/// one that changed another line leaves both rows where they were.
#[tokio::test]
async fn a_searchs_rows_go_with_their_lines_through_a_string_edit() {
    let s = session(&[("a.txt", "A\nx\nB\nx\nC\n"), ("b.txt", "A\nx\nB\nx\nC\n")], true);
    for file in ["a.txt", "b.txt"] {
        let (failed, found) = s.grep(json!({ "pattern": "^x$", "path": file, "context": 0 })).await;
        assert!(!failed && found.contains("4\tx"), "{found}");
    }
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "x\nB\n", "new_string": "" })).await;
    assert!(!failed, "{out}");
    for named in [None, Some(tag(&out))] {
        let edits = json!([{ "lines": [2, 2], "text": "y" }]);
        let (failed, refused) = match &named {
            Some(view) => s.lines("a.txt", view, edits).await,
            None => s.edit(json!({ "file_path": "a.txt", "edits": edits })).await,
        };
        assert!(failed, "{named:?}: {refused}");
    }
    assert_eq!(s.disk("a.txt"), "A\nx\nC\n");
    let (failed, out) = s.edit(json!({ "file_path": "b.txt", "old_string": "C", "new_string": "D" })).await;
    assert!(!failed, "{out}");
    let (failed, out) = s.edit(json!({ "file_path": "b.txt", "edits": [{ "lines": [2, 2], "text": "y" }] })).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("b.txt"), "A\ny\nB\nx\nD\n");
}

/// A search showed `x` at line 4; two lines then went in above, so line 4 is the other `x`. The search kept no text of
/// the file to place its row by, and that text stands twice: the number is refused. A line whose text stands once is
/// still taken at its number after a change elsewhere, and so is a repeated one after this session's own edit below it.
#[tokio::test]
async fn a_row_a_search_showed_is_taken_after_a_change_only_where_it_cannot_be_another_occurrence() {
    let s = session(&[("a.txt", "A\nx\nB\nx\nC\n"), ("b.txt", "A\nx\nB\nx\nC\n"), ("c.txt", "A\nx\nB\nx\nC\n")], true);
    for file in ["a.txt", "b.txt", "c.txt"] {
        let (failed, found) = s.grep(json!({ "pattern": "^[xB]$", "path": file, "context": 0 })).await;
        assert!(!failed && found.contains('x'), "{found}");
    }
    let now = "n1\nn2\nA\nx\nB\nx\nC\n";
    s.change("a.txt", now);
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [4, 4], "text": "second" }] })).await;
    assert!(failed, "{refused}");
    assert_eq!(s.disk("a.txt"), now, "the first x was not written over");
    s.change("b.txt", "A2\nx\nB\nx\nC\n");
    let (failed, out) = s.edit(json!({ "file_path": "b.txt", "edits": [{ "lines": [3, 3], "text": "b" }] })).await;
    assert!(!failed, "B stands once: {out}");
    assert_eq!(s.disk("b.txt"), "A2\nx\nb\nx\nC\n");
    let (failed, out) = s.edit(json!({ "file_path": "c.txt", "edits": [{ "lines": [3, 3], "text": "b" }] })).await;
    assert!(!failed, "{out}");
    let (failed, out) = s.edit(json!({ "file_path": "c.txt", "edits": [{ "lines": [2, 2], "text": "first" }] })).await;
    assert!(!failed, "the session's own edit moved no line above it: {out}");
    assert_eq!(s.disk("c.txt"), "A\nfirst\nb\nx\nC\n");
}

/// A search showed line 20; a later response searched it again and that answer was cut short. The first showing stands.
#[tokio::test]
async fn a_repeat_search_cut_short_leaves_the_row_an_earlier_search_showed() {
    let s = session(&[("a.txt", numbered(30).as_str())], true);
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("l20"), "{found}");
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("l20"), "{found}");
    s.state.withhold_results("lines", 2, &["c2".to_owned()]);
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [20, 20], "text": "twenty" }] })).await;
    assert!(!failed, "the first search reached the model whole: {out}");
    assert_eq!(s.disk("a.txt").lines().nth(19), Some("twenty"));
}
