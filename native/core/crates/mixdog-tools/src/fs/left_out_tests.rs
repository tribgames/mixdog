//! `read` leaves out the rows its caller's context still shows unchanged, and only those.

use mixdog_protocol::SharedText;
use serde_json::json;

use super::*;

const FILE: &str = "a.txt";

/// A model's session: what its calls answered is its context, unless a test takes it out.
struct Chat {
    _dir: tempfile::TempDir,
    root: AbsPath,
    ctx: ToolContext,
    calls: u64,
    context: Vec<SharedText>,
    state: Arc<ReadState>,
    read: ReadTool,
    edit: EditTool,
}

fn row(n: u64) -> String {
    format!("row {n} {}", "x".repeat(40))
}

fn rows(a: u64, b: u64) -> String {
    (a..=b).map(|n| format!("{n}\t{}", row(n))).collect::<Vec<_>>().join("\n")
}

fn chat(lines: u64) -> Chat {
    let (dir, root) = small_dir();
    let text: String = (1..=lines).map(|n| row(n) + "\n").collect();
    let mut ctx = context_seeded_local(&root, local_ctx_files(), vec![(FILE.to_owned(), text.into_bytes())]);
    ctx.thread_id = ThreadId::from("chat");
    let state = Arc::new(ReadState::new(None));
    state.set_line_edits(true);
    let (read, edit) = (ReadTool::new(None, None).with_state(Arc::clone(&state)), EditTool::new().with_state(Arc::clone(&state)));
    Chat { _dir: dir, root, ctx, calls: 0, context: Vec::new(), state, read, edit }
}

impl Chat {
    fn next(&mut self) {
        self.calls += 1;
        self.ctx.call_id = ToolCallId::from(format!("c{}", self.calls));
        self.ctx.options.response = Some(self.calls);
        self.ctx.options.seen_results = Some(Arc::new(self.context.clone()));
    }

    async fn ask(&mut self, args: JsonValue) -> String {
        self.next();
        let (failed, out) = text_of(self.read.call(&self.ctx, args).await);
        assert!(!failed, "{out}");
        self.context.push(out.as_str().into());
        out
    }

    async fn window(&mut self, a: u64, b: u64) -> String {
        self.ask(json!({ "file_path": FILE, "offset": a, "limit": b - a + 1 })).await
    }

    async fn change(&mut self, args: JsonValue) -> String {
        self.next();
        let (failed, out) = text_of(self.edit.call(&self.ctx, args).await);
        assert!(!failed, "{out}");
        self.context.push(out.as_str().into());
        out
    }

    fn write(&self, bytes: Vec<u8>) {
        std::fs::write(self.root.as_path().join(FILE), bytes).unwrap();
    }

    fn disk(&self) -> String {
        std::fs::read_to_string(self.root.as_path().join(FILE)).unwrap()
    }
}

fn tag(out: &str) -> &str {
    let line = out.lines().find(|line| is_view_header(line)).unwrap_or_else(|| panic!("no view line in:\n{out}"));
    &line[line.rfind('#').unwrap() + 1..line.len() - 1]
}

fn whole(out: &str, a: u64, b: u64) -> bool {
    out.contains(&rows(a, b)) && !crate::fs::leaves_rows_out(out)
}

#[tokio::test]
async fn an_exact_repeat_is_one_line_and_the_same_rows_asked_again_come_in_full() {
    let mut chat = chat(200);
    let first = chat.window(1, 100).await;
    assert!(whole(&first, 1, 100), "{first}");
    let second = chat.window(1, 100).await;
    assert_eq!(second, format!("[lines 1-100 of {FILE} left out: unchanged since shown above in #{}]", tag(&first)));
    let third = chat.window(1, 100).await;
    assert!(whole(&third, 1, 100), "{third}");
}

#[tokio::test]
async fn an_overlapping_read_gives_the_new_rows_and_names_the_ones_shown() {
    let mut chat = chat(200);
    let first = chat.window(1, 100).await;
    let second = chat.window(51, 150).await;
    let head = format!("[{FILE}#{tag}]\n[lines 51-100 left out: unchanged since shown above in #{tag}]\n101\t", tag = tag(&first));
    assert!(second.starts_with(&head) && second.contains(&rows(101, 150)) && !second.contains("\n100\t"), "{second}");
    // What was left out is asked for within another window: given, and the rest of it left out.
    let third = chat.window(61, 150).await;
    assert!(third.contains(&rows(61, 100)) && third.contains("[lines 101-150 left out") && !third.contains("\n101\t"), "{third}");
}

#[tokio::test]
async fn rows_left_out_are_edited_by_number_as_rows_shown() {
    for named in [true, false] {
        let mut chat = chat(200);
        chat.window(1, 100).await;
        let second = chat.window(51, 150).await;
        let mut args = json!({ "file_path": FILE, "edits": [{ "lines": [60, 60], "text": "sixty" }, { "lines": [140, 140], "text": "last" }] });
        if named {
            args["view"] = tag(&second).into();
        }
        chat.change(args).await;
        let disk = chat.disk();
        let lines: Vec<&str> = disk.lines().collect();
        assert_eq!((lines[59], lines[139], lines.len()), ("sixty", "last", 200), "named {named}");
    }
}

#[tokio::test]
async fn the_rows_an_edit_printed_are_left_out_and_those_read_before_it_are_not() {
    let mut chat = chat(200);
    let first = chat.window(1, 100).await;
    let text = (1..=38).map(|n| format!("new {n} {}", "y".repeat(40))).collect::<Vec<_>>().join("\n");
    let edited = chat.change(json!({ "file_path": FILE, "view": tag(&first), "edits": [{ "lines": [31, 68], "text": text }] })).await;
    let out = chat.window(1, 100).await;
    let note = format!("[lines 29-70 left out: unchanged since shown above in #{}]", tag(&edited));
    assert!(out.contains(&note) && out.contains(&rows(1, 28)) && out.contains(&rows(71, 100)) && !out.contains("\n31\t"), "{out}");
    // The view the read names takes the number of a row it left out.
    assert_ne!(tag(&out), tag(&edited));
    chat.change(json!({ "file_path": FILE, "view": tag(&out), "edits": [{ "lines": [50, 50], "text": "fifty" }] })).await;
    assert_eq!(chat.disk().lines().nth(49), Some("fifty"));
}

#[tokio::test]
async fn rows_the_model_no_longer_has_are_sent() {
    // Rewound, cleared or dropped: the result is not in the context.
    let mut gone = chat(100);
    gone.window(1, 100).await;
    gone.context.clear();
    let out = gone.window(1, 100).await;
    assert!(whole(&out, 1, 100), "{out}");

    // Shortened: only rows it still shows are left out.
    let mut cut = chat(100);
    let first = cut.window(1, 100).await;
    let kept = first.split_once("\n31\t").unwrap().0;
    cut.context = vec![format!("{kept}\n… [5000 chars omitted]\n{}", rows(90, 100)).as_str().into()];
    let out = cut.window(1, 100).await;
    assert!(out.contains("[lines 1-30 left out") && out.contains(&rows(31, 100)), "{out}");

    // Compacted: nothing shown before counts, whatever the new context quotes.
    let mut compacted = chat(100);
    compacted.window(1, 100).await;
    compacted.state.forget_snapshots("chat");
    let out = compacted.window(1, 100).await;
    assert!(whole(&out, 1, 100), "{out}");

    // A caller that does not know the context.
    let mut unknown = chat(100);
    unknown.window(1, 100).await;
    unknown.next();
    unknown.ctx.options.seen_results = None;
    let (_, out) = text_of(unknown.read.call(&unknown.ctx, json!({ "file_path": FILE })).await);
    assert!(whole(&out, 1, 100), "{out}");
}

#[tokio::test]
async fn another_sessions_rows_are_sent() {
    let mut chat = chat(100);
    chat.window(1, 100).await;
    chat.ctx.thread_id = ThreadId::from("fork");
    let out = chat.window(1, 100).await;
    assert!(whole(&out, 1, 100), "{out}");
}

#[tokio::test]
async fn a_changed_or_re_encoded_file_is_sent() {
    let mut chat = chat(100);
    chat.window(1, 100).await;
    let text = chat.disk();
    chat.write(format!("{text}one more\n").into_bytes());
    let out = chat.window(1, 100).await;
    assert!(whole(&out, 1, 100), "{out}");
    chat.write([0xFF, 0xFE].into_iter().chain(format!("{text}one more\n").encode_utf16().flat_map(u16::to_le_bytes)).collect());
    let out = chat.window(1, 100).await;
    assert!(whole(&out, 1, 100), "{out}");
}

#[tokio::test]
async fn a_few_rows_are_sent_and_a_range_is_not_broken_into_many_pieces() {
    let mut few = chat(200);
    few.window(50, 55).await;
    let out = few.window(1, 100).await;
    assert!(whole(&out, 1, 100), "{out}");

    let mut many = chat(300);
    for (a, b) in [(21, 60), (81, 130), (151, 210)] {
        many.window(a, b).await;
    }
    let out = many.window(1, 250).await;
    assert!(out.contains("[lines 151-210 left out") && out.contains(&rows(1, 150)) && out.contains(&rows(211, 250)), "{out}");
}

#[tokio::test]
async fn a_batch_leaves_out_an_entry_shown_before_and_gives_the_others() {
    let mut chat = chat(100);
    let first = chat.window(1, 100).await;
    std::fs::write(chat.root.as_path().join("b.txt"), "bee\n").unwrap();
    let out = chat.ask(json!({ "file_path": [FILE, "b.txt"] })).await;
    let note = format!("{FILE} [ok]\n[lines 1-100 of {FILE} left out: unchanged since shown above in #{}]\n\n[b.txt#", tag(&first));
    assert!(out.contains(&note) && out.contains("\n1\tbee"), "{out}");
}
