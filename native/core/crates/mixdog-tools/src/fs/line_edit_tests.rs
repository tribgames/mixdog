//! `edit` by lines of a `read` view, with the line-edit setting on and off.

use serde_json::json;

use super::*;

struct Session {
    _dir: tempfile::TempDir,
    root: AbsPath,
    /// Taken by each call, which runs as a call of the next model response ([`Session::same_response`] keeps the last).
    ctx: std::cell::Cell<Option<ToolContext>>,
    same: std::cell::Cell<bool>,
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
        read: ReadTool::new(None, None).with_state(Arc::clone(&state)),
        grep: GrepTool::new(),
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

    /// Edits the first row shown under `file`'s view line in `out` by that view's number, and checks that exactly that
    /// line of the file changed.
    async fn edit_first_row_of(&self, file: &str, out: &str) {
        let mut rest = out.lines().skip_while(|line| !line.starts_with(&format!("[{file}#")));
        let head = rest.next().unwrap_or_else(|| panic!("no view of {file} in:\n{out}"));
        let view = &head[head.rfind('#').unwrap() + 1..head.len() - 1];
        let (n, shown) = rest
            .find_map(|line| line.split_once('\t').and_then(|(n, text)| Some((n.parse::<usize>().ok()?, text.to_owned()))))
            .unwrap_or_else(|| panic!("no row under the view of {file} in:\n{out}"));
        let before = self.disk(file);
        let (failed, res) = self.lines(file, view, json!([{ "lines": [n, n], "text": format!("{shown}!") }])).await;
        assert!(!failed, "{res}");
        let mut want: Vec<&str> = before.lines().collect();
        assert_eq!(want[n - 1], shown, "row {n} of {file} is its line {n}");
        let edited = format!("{shown}!");
        want[n - 1] = &edited;
        assert_eq!(self.disk(file).lines().collect::<Vec<_>>(), want);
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
async fn a_view_printed_in_one_turn_takes_line_numbers_after_the_sessions_runtime_was_released() {
    let s = session(&[("a.txt", numbered(10).as_str())], true);
    let read = s.read("a.txt").await;
    // The turn ends: the session's runtime is released, and its next turn loads it again.
    s.state.release_session("lines");
    let (failed, out) = s.lines("a.txt", &tag(&read), json!([{ "lines": [2, 2], "text": "two" }])).await;
    assert!(!failed, "{out}");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [4, 4], "text": "four" }] })).await;
    assert!(failed && out.contains("newest read view"), "without view, the read's numbers no longer fit the changed file: {out}");
    s.read("a.txt").await;
    s.state.release_session("lines");
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [4, 4], "text": "four" }] })).await;
    assert!(!failed, "without view, the rows an earlier response delivered: {out}");
    assert_eq!(s.disk("a.txt"), "l1\ntwo\nl3\nfour\nl5\nl6\nl7\nl8\nl9\nl10\n");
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

#[tokio::test]
async fn repeated_text_is_placed_by_its_neighbours_or_refused_when_they_do_not_tell() {
    let s = session(&[("a.txt", "fn a() {\n    x\n}\nfn b() {\n    x\n}\n"), ("b.txt", "a\nx\nb\n")], true);
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", "// head\nfn a() {\n    x\n}\nfn b() {\n    x\n}\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [5, 5], "text": "    y" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "// head\nfn a() {\n    x\n}\nfn b() {\n    y\n}\n");

    let view = tag(&s.read("b.txt").await);
    s.change("b.txt", "a\nx\nb\na\nx\nb\n");
    let (failed, out) = s.lines("b.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(failed && out.contains("in the file 2 times"), "{out}");
    assert_eq!(s.disk("b.txt"), "a\nx\nb\na\nx\nb\n", "nothing was applied");
}

#[tokio::test]
async fn the_one_copy_left_of_text_the_view_held_twice_is_not_taken_for_the_other() {
    let view_text = "cfg = {\n    \"a\": [\n        \"shared\",\n    ],\n    \"b\": [\n        \"shared\",\n    ],\n}\n";
    let s = session(&[("a.py", view_text)], true);
    let view = tag(&s.read("a.py").await);
    let now = view_text.replacen("\"shared\"", "\"changed\"", 1);
    s.change("a.py", &now);
    let (failed, out) = s.lines("a.py", &view, json!([{ "after": 3, "text": "        \"new\"," }])).await;
    assert!(failed && out.contains("in the file 1 time and no stretch of the view around it"), "{out}");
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
    assert!(failed && out.contains("no stretch of the view"), "{out}");
    assert_eq!(s.disk("a.txt"), "A\nB\nL\nx\nR\n", "the second block's copy is not overwritten");
}

#[tokio::test]
async fn windows_grown_above_and_below_that_place_the_text_apart_leave_it_refused() {
    let s = session(&[("a.txt", "A\nx\nB\nC\n")], true);
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", "Q\nx\nB\nC\nA\nx\nB\nD\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(failed && out.contains("in the file 2 times"), "{out}");
    assert_eq!(s.disk("a.txt"), "Q\nx\nB\nC\nA\nx\nB\nD\n");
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
async fn a_blank_line_among_a_hundred_thousand_is_placed_by_the_lines_between_it_and_the_files_ends() {
    let blank = "\n".repeat(100_000);
    let s = session(&[("a.txt", blank.as_str())], true);
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", &format!("top\n{blank}"));
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [5, 5], "text": "x" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), format!("top\n{}x\n{}", "\n".repeat(4), "\n".repeat(99_995)));
}

#[tokio::test]
async fn a_repeated_line_whose_lines_above_still_tell_it_apart_is_placed() {
    let s = session(&[("a.txt", "a\nx\nb\nc\nx\nd\n")], true);
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", "a\nx\nB\nc\nx\nd\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "a\ny\nB\nc\nx\nd\n");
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
async fn text_once_in_the_view_and_twice_in_the_file_is_placed_by_a_wider_window_or_refused() {
    let s = session(&[("a.txt", "a\nx\nb\n"), ("b.txt", "a\nx\nb\n")], true);
    let view = tag(&s.read("a.txt").await);
    s.change("a.txt", "c\nx\nd\na\nx\nb\n");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "c\nx\nd\na\ny\nb\n");
    let view = tag(&s.read("b.txt").await);
    s.change("b.txt", "a\nx\nb\na\nx\nb\n");
    let (failed, out) = s.lines("b.txt", &view, json!([{ "lines": [2, 2], "text": "y" }])).await;
    assert!(failed && out.contains("in the file 2 times"), "{out}");
    assert_eq!(s.disk("b.txt"), "a\nx\nb\na\nx\nb\n");
}

#[tokio::test]
async fn a_view_line_above_copied_rows_in_text_goes_with_their_numbers() {
    let s = session(&[("a.txt", numbered(3).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [1, 1], "text": "[a.txt#12345678]\n1\tl1\nnew" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\nnew\nl2\nl3\n");
}

#[tokio::test]
async fn a_long_line_an_unknown_view_names_comes_back_whole_and_the_resend_applies() {
    let long = "z".repeat(2_500);
    let s = session(&[("a.txt", format!("l1\n{long}\nl3\n").as_str())], true);
    let edits = json!([{ "lines": [2, 2], "text": "two" }]);
    let (failed, out) = s.lines("a.txt", "00000000", edits.clone()).await;
    assert!(failed && out.contains(&format!("\n2\t{long}\n")), "{out}");
    let (failed, out) = s.lines("a.txt", &tag(&out), edits).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\ntwo\nl3\n");
}

#[tokio::test]
async fn a_long_line_the_view_never_showed_comes_back_whole_and_the_call_under_the_refusals_tag_applies() {
    let long = "z".repeat(2_500);
    let text = format!("{}{long}\nl21\n", numbered(19));
    let s = session(&[("a.txt", text.as_str())], true);
    let (_, out) = s.read_with(json!({ "file_path": "a.txt", "offset": 1, "limit": 3 })).await;
    let view = tag(&out);
    let edits = json!([{ "lines": [20, 20], "text": "twenty" }]);
    let (failed, out) = s.lines("a.txt", &view, edits.clone()).await;
    assert!(failed && out.contains("not shown") && out.contains(&format!("\n20\t{long}\n")), "{out}");
    let (failed, out) = s.lines("a.txt", &tag(&out), edits).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), format!("{}twenty\nl21\n", numbered(19)));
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
async fn text_that_repeats_the_line_beside_its_range_is_written_and_named() {
    let s = session(&[("a.txt", numbered(4).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "l1\ntwo" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\nl1\ntwo\nl3\nl4\n");
    assert!(out.contains("Note: the same line now stands twice at lines 1-2 (\"l1\")"), "{out}");
}

#[tokio::test]
async fn a_long_run_of_written_lines_shows_its_ends_and_only_they_count_as_shown() {
    let s = session(&[("a.txt", numbered(3).as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let written: Vec<String> = (1..=60).map(|i| format!("n{i}")).collect();
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": written.join("\n") }])).await;
    assert!(!failed, "{out}");
    assert!(out.contains("\n21\tn20\n...\n42\tn41\n") && !out.contains("\n30\tn29"), "{out}");
    let (failed, refused) = s.lines("a.txt", &tag(&out), json!([{ "lines": [30, 30], "text": "x" }])).await;
    assert!(failed && refused.contains("line 30 of #") && refused.contains("not shown") && refused.contains("\n30\tn29\n"), "{refused}");
    let (failed, out) = s.lines("a.txt", &tag(&refused), json!([{ "lines": [30, 30], "text": "x" }])).await;
    assert!(!failed, "{out}");
}

#[tokio::test]
async fn a_line_shown_truncated_is_refused_once_shown_whole_and_the_same_call_under_the_refusals_tag_applies() {
    let long = "z".repeat(2_500);
    let s = session(&[("a.txt", format!("l1\n{long}\nl3\n").as_str())], true);
    let read = s.read("a.txt").await;
    assert!(read.contains("[line truncated:"), "{read}");
    let view = tag(&read);
    let edits = json!([{ "lines": [1, 2], "text": "short" }]);
    let (failed, out) = s.lines("a.txt", &view, edits.clone()).await;
    assert!(failed && out.contains("line 2 of #") && out.contains("shown truncated") && out.contains(&format!("\n2\t{long}\n")), "{out}");
    assert_eq!(s.disk("a.txt"), format!("l1\n{long}\nl3\n"));
    let (failed, again) = s.lines("a.txt", &view, edits.clone()).await;
    assert!(failed && again.contains("shown truncated"), "what the refusal showed is not added to the view the call named: {again}");
    let (failed, out) = s.lines("a.txt", &tag(&out), edits).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "short\nl3\n");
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
async fn a_window_shows_a_view_numbered_as_the_whole_file() {
    let s = session(&[("a.txt", numbered(30).as_str())], true);
    let (failed, out) = s.read_with(json!({ "file_path": "a.txt", "offset": 12, "limit": 3 })).await;
    assert!(!failed && out.contains("\n12\tl12\n"), "{out}");
    s.edit_first_row_of("a.txt", &out).await;
    let (failed, out) = s.read_with(json!({ "file_path": "a.txt", "tail": 2 })).await;
    assert!(!failed && out.contains("\n29\tl29\n"), "{out}");
    s.edit_first_row_of("a.txt", &out).await;
}

#[tokio::test]
async fn every_file_of_a_batch_shows_its_own_view() {
    let s = session(&[("a.txt", numbered(5).as_str()), ("b.txt", "b1\nb2\nb3\n")], true);
    let (failed, out) = s.read_with(json!({ "file_path": ["a.txt", { "file_path": "b.txt", "offset": 2, "limit": 1 }] })).await;
    assert!(!failed, "{out}");
    s.edit_first_row_of("a.txt", &out).await;
    s.edit_first_row_of("b.txt", &out).await;
    let (failed, out) = s.read_with(json!({ "path": ["a.txt", "b.txt"] })).await;
    assert!(!failed, "{out}");
    s.edit_first_row_of("a.txt", &out).await;
    s.edit_first_row_of("b.txt", &out).await;
}

#[tokio::test]
async fn the_files_a_glob_names_and_a_glance_at_the_head_show_views() {
    let s = session(&[("a.txt", numbered(5).as_str()), ("b.txt", "b1\nb2\nb3\n"), ("c.md", "c1\nc2\n")], true);
    let (failed, out) = s.read_with(json!({ "file_path": "*.txt" })).await;
    assert!(!failed, "{out}");
    s.edit_first_row_of("a.txt", &out).await;
    s.edit_first_row_of("b.txt", &out).await;
    let (failed, out) = s.read_with(json!({ "path": ["*.md", "a.txt"] })).await;
    assert!(!failed, "{out}");
    s.edit_first_row_of("c.md", &out).await;
    let (failed, out) = s.read_with(json!({ "path": "b.txt", "mode": "head", "n": 2 })).await;
    assert!(!failed, "{out}");
    s.edit_first_row_of("b.txt", &out).await;
}

#[tokio::test]
async fn a_read_that_shows_no_numbered_line_of_a_text_file_has_no_view_line() {
    let s = session(&[("a.txt", numbered(3).as_str())], true);
    std::fs::write(s.root.as_path().join("c.bin"), [0u8, 1, 2, 0, 255, 10, 49, 10]).unwrap();
    let (_, out) = s.read_with(json!({ "file_path": "c.bin" })).await;
    assert!(!out.lines().any(is_view_header), "{out}");
    let (_, out) = s.read_with(json!({ "file_path": "missing.txt" })).await;
    assert!(out.starts_with("[path absent]") && !out.lines().any(is_view_header), "{out}");
    let (_, out) = s.read_with(json!({ "path": "a.txt", "mode": "count" })).await;
    assert!(!out.lines().any(is_view_header), "{out}");
}

#[tokio::test]
async fn with_the_setting_off_read_and_edit_answer_as_without_line_views() {
    let s = session(&[("a.txt", numbered(3).as_str())], false);
    let plain = s.call(&ReadTool::new(None, None), json!({ "file_path": "a.txt" })).await.1;
    assert_eq!(s.read("a.txt").await, plain);
    assert!(!plain.contains("#"), "{plain}");
    let (edit_off, edit_plain) = (s.edit.spec(), EditTool::new().spec().clone());
    assert_eq!((&edit_off.description, &edit_off.input_schema), (&edit_plain.description, &edit_plain.input_schema));
    assert_eq!(s.read.spec().description, ReadTool::new(None, None).spec().description);
    assert!(edit_off.input_schema["properties"].get("edits").is_none());
    let (failed, out) = s.lines("a.txt", "00000000", json!([{ "lines": [2, 2], "text": "two" }])).await;
    assert!(failed && out.contains("edit by lines is off"), "the refusal names the setting, not a missing argument: {out}");
    assert_eq!(s.disk("a.txt"), numbered(3));
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "l2", "new_string": "two" })).await;
    assert_eq!((failed, out.as_str()), (false, "Updated a.txt (1 replacement)"));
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
async fn a_batch_read_refused_whole_names_no_view() {
    let s = session(&[("a.txt", numbered(3).as_str())], true);
    let other = session(&[("a.txt", numbered(3).as_str())], true);
    let view = tag(&other.read("a.txt").await);
    let (failed, out) = s.read_with(json!({ "path": ["a.txt", "nope.txt"], "reject_partial": true })).await;
    assert!(out.contains("batch read rejected") && !out.lines().any(is_view_header), "failed={failed}: {out}");
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [2, 2], "text": "two" }])).await;
    assert!(failed && out.contains("is not a view of a.txt"), "the discarded read left no view: {out}");
    let (failed, out) = s.read_with(json!({ "path": ["a.txt"], "reject_partial": true })).await;
    assert!(!failed, "{out}");
    s.edit_first_row_of("a.txt", &out).await;
}

#[tokio::test]
async fn a_batch_read_delivered_whole_shows_the_views_of_the_files_its_glob_names() {
    let s = session(&[("a.txt", numbered(3).as_str()), ("b.txt", "b1\nb2\n")], true);
    let (failed, out) = s.read_with(json!({ "path": ["*.txt"], "reject_partial": true })).await;
    assert!(!failed, "{out}");
    assert!(!out.lines().any(|line| line.starts_with("[*.txt#")), "{out}");
    s.edit_first_row_of("a.txt", &out).await;
    s.edit_first_row_of("b.txt", &out).await;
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
async fn a_view_line_above_unnumbered_text_in_old_string_is_text_of_the_file() {
    for on in [true, false] {
        let text = "[x#ABCD1234]\nchanged\nother\nold\n";
        let s = session(&[("a.txt", text)], on);
        let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "[x#ABCD1234]\nold", "new_string": "new" })).await;
        assert!(failed, "the line is not dropped to match the last `old`: {out}");
        assert_eq!(s.disk("a.txt"), text);
        let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "[x#ABCD1234]\nchanged", "new_string": "[x#ABCD1234]\nnew" })).await;
        assert!(!failed, "{out}");
        assert_eq!(s.disk("a.txt"), "[x#ABCD1234]\nnew\nother\nold\n");
    }
}

#[tokio::test]
async fn with_the_setting_off_a_view_line_in_old_string_is_text_of_the_file() {
    let s = session(&[("a.txt", "old\nx\n")], false);
    let (failed, out) = s.edit(json!({ "file_path": "a.txt", "old_string": "[x#ABCD1234]\n1\told", "new_string": "new" })).await;
    assert!(failed, "the file holds no such line, so nothing matches: {out}");
    assert_eq!(s.disk("a.txt"), "old\nx\n");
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

/// Writes `count` other texts to `file`, reading each, so that the views the session held of it before are evicted.
async fn read_later_versions(s: &Session, file: &str, count: u32) {
    for i in 0..count {
        s.change(file, &format!("version {i}\n"));
        s.read(file).await;
    }
}

#[tokio::test]
async fn a_view_evicted_by_later_versions_still_edits_the_file_while_it_is_that_text() {
    let text = numbered(6);
    let s = session(&[("a.txt", text.as_str())], true);
    let view = tag(&s.read("a.txt").await);
    read_later_versions(&s, "a.txt", 5).await;
    s.change("a.txt", &text);
    let (failed, out) = s.lines("a.txt", &view, json!([{ "lines": [3, 3], "text": "three" }])).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\nl2\nthree\nl4\nl5\nl6\n");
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
    assert!(!view.contains("Required") && view.contains("after the file changed"), "{view}");
}

/// Whether `tag` stands whole in what an offload preview may keep of `text`: at most its first 307 and its last 205 UTF-16
/// units (`build_preview` in `mixdog-agent`'s `offload.rs`).
fn in_preview(text: &str, tag: &str) -> bool {
    let units: Vec<u16> = text.encode_utf16().collect();
    let tag: Vec<u16> = tag.encode_utf16().collect();
    let has = |part: &[u16]| part.windows(tag.len()).any(|w| w == tag.as_slice());
    has(&units[..units.len().min(307)]) || has(&units[units.len().saturating_sub(205)..])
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
async fn a_row_only_a_search_showed_comes_back_in_the_refusal_and_the_call_under_its_tag_applies() {
    let s = session(&[("a.txt", numbered(30).as_str())], true);
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("l20"), "{found}");
    let edits = json!([{ "lines": [20, 20], "text": "twenty" }]);
    let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": edits.clone() })).await;
    assert!(failed && refused.contains("a row a search showed must be read first") && refused.contains("\n20\tl20\n"), "{refused}");
    assert!(refused.contains(&format!("[a.txt#{}]\na.txt is now the view on the line above", tag(&refused))), "{refused}");
    assert_eq!(s.disk("a.txt"), numbered(30), "nothing was applied");
    let (failed, out) = s.lines("a.txt", &tag(&refused), edits).await;
    assert!(!failed, "no read between: {out}");
    assert_eq!(s.disk("a.txt").lines().nth(19), Some("twenty"));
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
async fn a_refusal_leaves_the_read_to_edits_without_a_view_and_to_its_own_tag_while_the_bytes_hold() {
    for named in [false, true] {
        let s = session(&[("a.txt", numbered(30).as_str())], true);
        let view = tag(&s.read_with(json!({ "file_path": "a.txt", "offset": 1, "limit": 5 })).await.1);
        // More refusals than a file keeps views, so the read's view is evicted for theirs.
        for _ in 0..5 {
            let (failed, refused) = s.edit(json!({ "file_path": "a.txt", "edits": [{ "lines": [20, 20], "text": "x" }] })).await;
            assert!(failed && refused.contains("line 20 of #") && refused.contains("not shown"), "{refused}");
        }
        assert_eq!(s.disk("a.txt"), numbered(30), "nothing was applied");
        let edits = json!([{ "lines": [4, 4], "text": "four" }]);
        let (failed, out) = if named { s.lines("a.txt", &view, edits).await } else { s.edit(json!({ "file_path": "a.txt", "edits": edits })).await };
        assert!(!failed, "named={named}: the refusals did not shadow the read: {out}");
        assert_eq!(s.disk("a.txt"), numbered(30).replacen("l4\n", "four\n", 1));
    }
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
async fn a_long_results_tag_stands_below_its_rows_where_no_preview_holds_it_and_only_that_tag_takes_them() {
    let long = "z".repeat(50_500);
    let s = session(&[("a.txt", format!("l1\n{long}\nl3\n").as_str())], true);
    let view = tag(&s.read("a.txt").await);
    let edits = json!([{ "lines": [2, 2], "text": "two" }]);
    let (failed, refused) = s.lines("a.txt", &view, edits.clone()).await;
    assert!(failed && refused.contains(&format!("\n2\t{long}\n")), "the row fits the refusal's budget: {}", refused.len());
    let shown = tag(&refused);
    assert!(refused.find(&format!("[a.txt#{shown}]")) > refused.find(&format!("\n2\t{long}")), "the tag stands below the rows");
    assert!(!in_preview(&refused, &shown), "a preview of the refusal names no view");
    let (failed, again) = s.lines("a.txt", &view, edits.clone()).await;
    assert!(failed && again.contains("shown truncated"), "the view the call named did not take the refusal's rows");
    let (failed, again) = s.edit(json!({ "file_path": "a.txt", "edits": edits.clone() })).await;
    assert!(failed && !again.contains("Updated"), "nor does an edit without a view");
    let (failed, out) = s.lines("a.txt", &shown, edits).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "l1\ntwo\nl3\n");
    let (failed, out) = s.lines("a.txt", &tag(&out), json!([{ "lines": [1, 1], "text": format!("{long}\none") }])).await;
    assert!(!failed && !in_preview(&out, &tag(&out)), "an edit's result too: {out}");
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

#[tokio::test]
async fn a_row_only_a_search_showed_is_refused_and_the_refusal_says_to_read_it_first() {
    let s = session(&[("a.txt", numbered(30).as_str())], true);
    let (failed, found) = s.grep(json!({ "pattern": "^l20$", "path": "a.txt", "context": 0 })).await;
    assert!(!failed && found.contains("l20") && !found.lines().any(is_view_header), "a search names no view: {found}");
    let view = tag(&s.read_with(json!({ "file_path": "a.txt", "offset": 1, "limit": 5 })).await.1);
    let (failed, refused) = s.lines("a.txt", &view, json!([{ "lines": [20, 20], "text": "twenty" }])).await;
    assert!(failed && refused.contains("line 20 of #") && refused.contains("a row a search showed must be read first"), "{refused}");
    assert_eq!(s.disk("a.txt"), numbered(30), "nothing was applied");
}

#[tokio::test]
async fn a_line_past_the_read_cap_is_counted_and_ended_as_the_whole_line() {
    let long = format!("{}END", "x".repeat(1_000_000));
    let streamed = format!("a\n{long}\nb\n");
    // Past the size cap a file is read in chunks.
    let huge = format!("{streamed}{}", "f\n".repeat(5_000_000));
    let s = session(&[("a.txt", streamed.as_str()), ("huge.txt", huge.as_str())], true);
    for file in ["a.txt", "huge.txt"] {
        let (failed, out) = s.read_with(json!({ "file_path": file, "offset": 1, "limit": 3 })).await;
        assert!(!failed && out.contains("[line truncated: 1000003 chars total] ... ") && out.contains("xxEND\n3\tb"), "{file}: {out}");
    }
}
