//! `edit` by lines of a `read` view, with the line-edit setting on and off.

use serde_json::json;

use super::*;

struct Session {
    _dir: tempfile::TempDir,
    root: AbsPath,
    ctx: ToolContext,
    read: ReadTool,
    edit: EditTool,
}

fn session(files: &[(&str, &str)], on: bool) -> Session {
    let (dir, root) = small_dir();
    let seeds = files.iter().map(|(name, text)| ((*name).to_owned(), text.as_bytes().to_vec())).collect();
    let mut ctx = context_seeded_local(&root, local_ctx_files(), seeds);
    ctx.thread_id = ThreadId::from("lines");
    let state = Arc::new(ReadState::new(None));
    state.set_line_edits(on);
    Session { _dir: dir, root, ctx, read: ReadTool::new(None, None).with_state(Arc::clone(&state)), edit: EditTool::new().with_state(state) }
}

impl Session {
    async fn read(&self, file: &str) -> String {
        text_of(self.read.call(&self.ctx, json!({ "file_path": file })).await).1
    }

    async fn read_with(&self, args: JsonValue) -> (bool, String) {
        text_of(self.read.call(&self.ctx, args).await)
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
        text_of(self.edit.call(&self.ctx, args).await)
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
    // Line 10 (l9) was not in the result's rows; the read showed it, so the next edit needs no read.
    let (failed, out) = s.lines("a.txt", &tag(&out), json!([{ "lines": [10, 10], "text": "nine" }])).await;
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
async fn a_long_line_the_view_never_showed_comes_back_whole_and_the_same_call_applies() {
    let long = "z".repeat(2_500);
    let text = format!("{}{long}\nl21\n", numbered(19));
    let s = session(&[("a.txt", text.as_str())], true);
    let (_, out) = s.read_with(json!({ "file_path": "a.txt", "offset": 1, "limit": 3 })).await;
    let view = tag(&out);
    let edits = json!([{ "lines": [20, 20], "text": "twenty" }]);
    let (failed, out) = s.lines("a.txt", &view, edits.clone()).await;
    assert!(failed && out.contains("not shown") && out.contains(&format!("\n20\t{long}\n")), "{out}");
    let (failed, out) = s.lines("a.txt", &view, edits).await;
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
async fn a_line_shown_truncated_is_refused_once_shown_whole_and_the_same_call_then_applies() {
    let long = "z".repeat(2_500);
    let s = session(&[("a.txt", format!("l1\n{long}\nl3\n").as_str())], true);
    let read = s.read("a.txt").await;
    assert!(read.contains("[line truncated:"), "{read}");
    let view = tag(&read);
    let edits = json!([{ "lines": [1, 2], "text": "short" }]);
    let (failed, out) = s.lines("a.txt", &view, edits.clone()).await;
    assert!(failed && out.contains("line 2 of #") && out.contains("shown truncated") && out.contains(&format!("\n2\t{long}\n")), "{out}");
    assert_eq!(s.disk("a.txt"), format!("l1\n{long}\nl3\n"));
    let (failed, out) = s.lines("a.txt", &view, edits).await;
    assert!(!failed, "{out}");
    assert_eq!(s.disk("a.txt"), "short\nl3\n");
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
    let plain = text_of(ReadTool::new(None, None).call(&s.ctx, json!({ "file_path": "a.txt" })).await).1;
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
