//! What a call reads more than once, and that nothing kept of a file answers for it once it has changed.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests build real work trees and change files behind the tools")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::common::{AbsPath, EventSource};
use mixdog_core_api::domain::fs::{
    DirEntry, FileBytes, FileService, FileStat, FsError, LocatorStat, ReadRange, SearchMatch, SearchRequest, VersionedReader, WalkRequest, WriteRequest,
};
use mixdog_core_api::domain::tool::{Tool, ToolContext};
use mixdog_protocol::{JsonValue, ThreadId};
use mixdog_rt::{DurabilityIo, InteractiveIo, MaintenanceIo};
use mixdog_workspace::ident::stat_version;
use mixdog_workspace::localfs::LocalFileService;
use serde_json::json;

use super::read_state::ReadState;
use super::tests::{context_seeded_local, small_dir, text_of};
use super::{GrepTool, ListTool, ReadTool};

/// The local files as if last changed a minute earlier than they were (unless `fresh`), with the searches asked of them and
/// the bytes asked of those under `root`: a process's first read on Linux also looks at `/proc/version`.
#[derive(Default)]
struct Aged {
    inner: LocalFileService,
    root: PathBuf,
    fresh: AtomicBool,
    reads: Mutex<Vec<usize>>,
    searches: AtomicUsize,
    before_read: Mutex<Option<Change>>,
    after_read: Mutex<Option<Change>>,
}

type Change = Box<dyn FnMut() + Send>;

/// `change`, the first time it is due.
fn once(change: impl FnOnce() + Send + 'static) -> Change {
    let mut change = Some(change);
    Box::new(move || {
        if let Some(change) = change.take() {
            change();
        }
    })
}

fn run(change: &Mutex<Option<Change>>) {
    if let Some(change) = change.lock().unwrap().as_mut() {
        change();
    }
}

impl Aged {
    fn take_reads(&self) -> Vec<usize> {
        std::mem::take(&mut self.reads.lock().unwrap())
    }

    fn of_root(&self, path: &AbsPath) -> bool {
        path.as_path().starts_with(&self.root)
    }

    fn aged(&self, mut stat: FileStat) -> FileStat {
        if self.fresh.load(Ordering::Relaxed) {
            return stat;
        }
        for time in [&mut stat.modified, &mut stat.ctime].into_iter().flatten() {
            *time -= Duration::from_secs(60);
        }
        stat
    }
}

#[async_trait]
impl FileService for Aged {
    async fn stat(&self, lane: InteractiveIo, path: AbsPath) -> Result<FileStat, FsError> {
        self.inner.stat(lane, path).await.map(|stat| self.aged(stat))
    }

    async fn stat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
        self.inner.stat_for_locator(lane, path).await
    }

    async fn lstat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
        self.inner.lstat_for_locator(lane, path).await
    }

    async fn read(&self, lane: InteractiveIo, path: AbsPath, range: ReadRange) -> Result<FileBytes, FsError> {
        if !self.of_root(&path) {
            return self.inner.read(lane, path, range).await;
        }
        run(&self.before_read);
        let read = self.inner.read(lane, path, range).await?;
        self.reads.lock().unwrap().push(read.bytes.len());
        run(&self.after_read);
        Ok(read)
    }

    async fn read_versioned(&self, lane: InteractiveIo, path: AbsPath, offset: u64, max_len: u64) -> Result<(FileStat, FileBytes), FsError> {
        run(&self.before_read);
        let (stat, read) = self.inner.read_versioned(lane, path, offset, max_len).await?;
        self.reads.lock().unwrap().push(read.bytes.len());
        run(&self.after_read);
        Ok((self.aged(stat), read))
    }

    async fn open_read_versioned(&self, lane: InteractiveIo, path: AbsPath, allow_symlink: bool) -> Result<Option<Box<dyn VersionedReader>>, FsError> {
        self.inner.open_read_versioned(lane, path, allow_symlink).await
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
        self.searches.fetch_add(1, Ordering::Relaxed);
        self.inner.search_text(lane, request)
    }

    fn search_summary(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        self.searches.fetch_add(1, Ordering::Relaxed);
        self.inner.search_summary(lane, request)
    }
}

fn workspace(seeds: Vec<(&str, String)>) -> (tempfile::TempDir, Arc<Aged>, ToolContext) {
    let (dir, root) = small_dir();
    let files = Arc::new(Aged { root: root.as_path().to_path_buf(), ..Aged::default() });
    let mut ctx = context_seeded_local(&root, files.clone(), seeds.into_iter().map(|(name, text)| (name.to_owned(), text.into_bytes())).collect());
    ctx.thread_id = ThreadId::from("repeated");
    (dir, files, ctx)
}

/// A read with line views, as the app has it.
fn reader() -> ReadTool {
    let state = Arc::new(ReadState::new(None));
    state.set_line_edits(true);
    ReadTool::new(None, None).with_state(state)
}

/// Writes `text` over the file and sets its modification time back.
fn rewrite_once(path: &Path, text: &str) {
    let before = std::fs::metadata(path).unwrap().modified().unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(before).unwrap();
}

/// Makes `change` until the file's stamps tell it. Those of a file a minute old always do, but these files are as new as the
/// test, and Linux keeps stamps to a clock tick of up to 10 ms.
fn stamped(path: &Path, change: impl Fn()) {
    let before = stat_version(path).unwrap();
    while stat_version(path).unwrap() == before {
        change();
    }
}

fn rewrite(path: &Path, text: &str) {
    stamped(path, || rewrite_once(path, text));
}

fn rows(count: usize, width: usize) -> String {
    (1..=count).map(|n| format!("row {n:07} {}\n", "x".repeat(width))).collect()
}

fn window(offset: usize, limit: usize) -> JsonValue {
    json!({ "file_path": "f.txt", "offset": offset, "limit": limit })
}

#[tokio::test]
async fn one_call_reads_a_file_once_for_all_its_windows_and_its_view_line() {
    let (_dir, files, ctx) = workspace(vec![("f.txt", rows(9000, 20))]);
    let windows: Vec<JsonValue> = (0..10).map(|n| window(1 + n * 900, 3)).collect();
    let (_, text) = text_of(reader().call(&ctx, json!({ "file_path": windows })).await);
    assert_eq!(files.take_reads().len(), 1, "{text}");
    for n in 0..10 {
        assert!(text.contains(&format!("{}\trow {:07} ", 1 + n * 900, 1 + n * 900)), "{text}");
    }
    assert!(text.contains("[f.txt#"), "{text}");
}

/// The caller looks a told file up by the path the call named.
#[tokio::test]
async fn a_read_tells_its_file_under_the_path_the_call_names() {
    let (_dir, _files, ctx) = workspace(vec![("d/f.txt", rows(5, 3))]);
    let whole = ctx.cwd.join("d/f.txt");
    for named in ["d/f.txt", "./d/../d/f.txt", whole.as_path().to_str().unwrap()] {
        let out = reader().call(&ctx, json!({ "file_path": named })).await.unwrap();
        let file = super::read_result_file(ctx.cwd.as_path(), named).unwrap();
        assert!(super::read_tells_bytes(&file));
        assert!(out.read_files.len() == 1 && out.read_files[0].0 == file, "{named}: {:?}, not {file:?}", out.read_files);
    }
}

/// Of a file a minute old, and of one just written, whose change may leave its stamps as they were.
#[tokio::test]
async fn a_file_changed_after_its_rows_were_read_gets_no_view_line() {
    for (fresh, change) in [(false, rewrite as fn(&Path, &str)), (true, rewrite_once)] {
        let (_dir, files, ctx) = workspace(vec![("f.txt", rows(5, 3))]);
        files.fresh.store(fresh, Ordering::Relaxed);
        let path = ctx.cwd.join("f.txt");
        *files.after_read.lock().unwrap() = Some(once(move || change(path.as_path(), &rows(5, 3).replace("0000002", "0000009"))));
        let out = reader().call(&ctx, window(1, 5)).await.unwrap();
        assert_eq!(files.take_reads().len(), 2, "the changed file is read again");
        assert!(out.read_files.len() == 2 && out.read_files[0].1 != out.read_files[1].1, "both states of the file are told: {:?}", out.read_files);
        let (_, text) = text_of(Ok(out));
        assert!(text.contains("row 0000002") && !text.contains("[f.txt#"), "{text}");
    }
}

/// Of a file read whole (up to 10 MB) and of one read by windows.
#[tokio::test]
async fn a_later_window_starts_near_its_rows_until_the_file_changes() {
    for count in [60_000, 130_000] {
        let text = rows(count, 80);
        let (_dir, files, ctx) = workspace(vec![("f.txt", text.clone())]);
        let read = reader();
        let far = window(count - 100, 3);
        let (_, first) = text_of(read.call(&ctx, far.clone()).await);
        assert!(files.take_reads().iter().sum::<usize>() > text.len() / 2);
        let (_, again) = text_of(read.call(&ctx, far.clone()).await);
        assert_eq!(again, first);
        let bytes: usize = files.take_reads().iter().sum();
        assert!(bytes < 1024 * 1024, "{bytes} bytes for three rows of {}", text.len());

        // One row in two, in as many bytes: every row after it moves down.
        let changed = text.replacen("row 0000002 xxxx", "row 0000002 xx\nx", 1);
        assert_eq!(changed.len(), text.len());
        rewrite(ctx.cwd.join("f.txt").as_path(), &changed);
        let (_, moved) = text_of(read.call(&ctx, far.clone()).await);
        assert_eq!(moved, text_of(reader().call(&ctx, far).await).1);
        assert!(moved.contains(&format!("{}\trow {:07} ", count - 100, count - 101)), "{moved}");
    }
}

#[tokio::test]
async fn a_change_while_a_later_window_is_read_is_answered_from_the_changed_file() {
    let text = rows(60_000, 80);
    let (_dir, files, ctx) = workspace(vec![("f.txt", text.clone())]);
    let read = reader();
    read.call(&ctx, window(1, 3)).await.unwrap();
    let changed = text.replacen("row 0000002 xxxx", "row 0000002 xx\nx", 1);
    let path = ctx.cwd.join("f.txt");
    *files.after_read.lock().unwrap() = Some(once(move || rewrite(path.as_path(), &changed)));
    let (_, moved) = text_of(read.call(&ctx, window(50_000, 3)).await);
    assert!(moved.contains("50000\trow 0049999 "), "{moved}");
}

/// Of a file read by the lines counted in it, of one read whole, and of one past the size a read takes whole: the answer
/// is that of the file it became, whose size decides how it is read.
#[tokio::test]
async fn a_file_replaced_as_it_is_read_is_read_again_as_what_it_became() {
    let becomes = rows(130_000, 81);
    for (count, counted) in [(60_000, true), (60_000, false), (10_000, false), (129_000, false)] {
        for before in [true, false] {
            let (_dir, files, ctx) = workspace(vec![("f.txt", rows(count, 80))]);
            let read = reader();
            if counted {
                read.call(&ctx, window(1, 3)).await.unwrap();
                files.take_reads();
            }
            let (path, text) = (ctx.cwd.join("f.txt"), becomes.clone());
            let due = if before { &files.before_read } else { &files.after_read };
            *due.lock().unwrap() = Some(once(move || std::fs::write(path.as_path(), text).unwrap()));
            let asked = json!({ "file_path": [window(9_000, 3), window(9_100, 3)] });
            let (_, text) = text_of(read.call(&ctx, asked.clone()).await);
            let most = files.take_reads().into_iter().max().unwrap();
            // The one byte more tells that the file is past the limit.
            assert!(most <= 10 * 1024 * 1024 + 1, "{most} bytes held of a file past the limit");
            // A whole read that ended before the file changed is an answer from one state too.
            let whole_before = !before && !counted && count <= 60_000;
            let widths: &[usize] = if whole_before { &[80, 81] } else { &[81] };
            for rows in [[9_000, 9_002], [9_100, 9_102]] {
                let all_of = |width: &usize| rows.iter().all(|row| text.lines().any(|line| line == format!("{row}\trow {row:07} {}", "x".repeat(*width))));
                assert!(widths.iter().any(all_of), "{count} {counted} {before}: {text}");
            }
            if !whole_before {
                assert_eq!(text, text_of(reader().call(&ctx, asked).await).1);
            }
        }
    }
}

#[tokio::test]
async fn a_log_that_grows_at_every_read_is_read_and_one_rewritten_at_every_read_says_so() {
    for count in [500, 60_000, 130_000] {
        for grows in [true, false] {
            let text = rows(count, 80);
            let (_dir, files, ctx) = workspace(vec![("f.txt", text.clone())]);
            let path = ctx.cwd.join("f.txt");
            let mut n = 0;
            *files.after_read.lock().unwrap() = Some(Box::new(move || {
                use std::io::Write as _;
                n += 1;
                if grows {
                    std::fs::OpenOptions::new().append(true).open(path.as_path()).unwrap().write_all(b"one more row\n").unwrap();
                } else {
                    let text = text.replace('x', if n % 2 == 0 { "x" } else { "y" });
                    stamped(path.as_path(), || std::fs::write(path.as_path(), &text).unwrap());
                }
            }));
            // The service's own check between two stats of one handle fails too, as it does while a writer is at work.
            let before = ctx.cwd.join("f.txt");
            let mut m = 0;
            *files.before_read.lock().unwrap() = Some(Box::new(move || {
                use std::io::Write as _;
                m += 1;
                if grows && m % 2 == 1 {
                    std::fs::OpenOptions::new().append(true).open(before.as_path()).unwrap().write_all(b"one more row\n").unwrap();
                }
            }));
            let state = Arc::new(ReadState::new(None));
            let read = ReadTool::new(None, None).with_state(state.clone());
            let answer = read.call(&ctx, window(count - 100, 3)).await;
            let told = answer.as_ref().is_ok_and(|output| !output.read_files.is_empty());
            let (failed, text) = text_of(answer);
            assert!(!failed, "{text}");
            assert!(!told || !text.contains("kept changing"), "rows not seen together are no answer to keep");
            let row = count - 100;
            assert!(text.contains(&format!("{row}\trow {row:07} ")), "{text}");
            assert!(!grows || !text.contains("kept changing"), "{count}: {text}");
            assert!(files.take_reads().len() < 80);
            let key = super::read_state::canonical_key(&super::common::fwd(ctx.cwd.join("f.txt").as_path()));
            assert!(!text.contains("kept changing") || state.snapshot(Some("repeated"), &key).is_none(), "rows not seen together are not told as read");
            let mixed = text.contains("xx") && text.contains("yy");
            assert!(!mixed || text.contains("kept changing"), "{text}");
            assert!(grows || count < 130_000 || text.contains("kept changing"), "{text}");
        }
    }
}

#[tokio::test]
async fn a_listing_counts_a_large_file_again_only_after_it_changed() {
    let text = rows(2000, 60);
    let (_dir, files, ctx) = workspace(vec![("big.txt", text.clone())]);
    let list = ListTool::new();
    let args = json!({ "meta": true });
    let count = |text: &str| text.trim_end().rsplit('\t').next().unwrap().to_owned();
    assert_eq!(count(&text_of(list.call(&ctx, args.clone()).await).1), "2000");
    assert_eq!(files.take_reads().len(), 1);
    assert_eq!(count(&text_of(list.call(&ctx, args.clone()).await).1), "2000");
    assert!(files.take_reads().is_empty());
    rewrite(ctx.cwd.join("big.txt").as_path(), &text.replacen("xx", "x\n", 1));
    assert_eq!(count(&text_of(list.call(&ctx, args).await).1), "2001");
}

#[tokio::test]
async fn a_listing_reads_no_file_it_has_no_room_to_show() {
    let names: Vec<String> = (0..1500).map(|n| format!("file-{n:04}.txt")).collect();
    let (_dir, files, ctx) = workspace(names.iter().map(|name| (name.as_str(), "a\nb\n".to_owned())).collect());
    let (_, text) = text_of(ListTool::new().call(&ctx, json!({ "meta": true, "head_limit": 0 })).await);
    let shown = text.lines().filter(|line| line.starts_with("file-")).count();
    assert!(text.lines().filter(|line| line.starts_with("file-")).all(|line| line.ends_with("\t2")), "{text}");
    assert!(text.contains(&format!("{shown} rows shown")) && shown < 700, "{text}");
    let read = files.take_reads().len();
    assert!((shown..shown + 150).contains(&read), "{read} files read for {shown} rows");
}

#[tokio::test]
async fn a_grep_answer_past_its_cap_is_rendered_from_the_scans_already_made() {
    let body = |word: &str| (0..600).map(|n| format!("{word} alpha beta gamma {n} {}\n", "y".repeat(40))).collect::<String>();
    let (_dir, files, ctx) = workspace(vec![("a/f.txt", body("a")), ("b/f.txt", body("b")), ("c/f.txt", body("c"))]);
    let paths = json!(["a", "b", "c"]);
    for (args, scans) in [
        // A combined scan of each path, which its hits overflow, then one of each path or section.
        (json!({ "pattern": "alpha", "path": paths, "limit": 0, "output_mode": "content" }), 6),
        (json!({ "pattern": ["alpha", "beta", "gamma"], "path": paths, "limit": 0, "output_mode": "content" }), 12),
    ] {
        let (failed, text) = text_of(GrepTool::new().call(&ctx, args.clone()).await);
        assert!(!failed && text.contains("alpha"), "{text}");
        let made = files.searches.swap(0, Ordering::Relaxed);
        assert!(made <= scans, "{made} scans of {args}");
    }
}

/// Through the real search and the real open file: the bytes of a match's rows are those of its own line, near the start
/// of the file and far into it.
#[tokio::test]
async fn context_far_into_a_file_is_the_rows_around_the_match() {
    for (mark, eol) in [("", "\n"), ("\u{feff}", "\r\n")] {
        let text: String =
            (1..=30_000).map(|n| format!("row {n} {}{}{eol}", "é".repeat(20), if [2, 9_000, 29_000].contains(&n) { " HIT" } else { "" })).collect();
        let (_dir, _files, ctx) = workspace(vec![("f.txt", format!("{mark}{text}"))]);
        let (_, text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "HIT", "path": "f.txt", "context": 1 })).await);
        for n in [2, 9_000, 29_000] {
            for (n, hit) in [(n - 1, ""), (n, " HIT"), (n + 1, "")] {
                let row = format!("{n}\t{}row {n} {}{hit}", if n == 1 { mark } else { "" }, "é".repeat(20));
                assert!(text.lines().any(|line| line == row), "{row}: {text}");
            }
        }
    }
}
