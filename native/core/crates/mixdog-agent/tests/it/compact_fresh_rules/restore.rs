//! What a compaction brings back from disk: the files worked on last and the skills still in use, within their room.

use super::*;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mixdog_agent::boundary::{CompactPolicy, CompactSettings};
use mixdog_agent::compact::compactor::{SessionCompactor, TriggerSeams};
use mixdog_agent::compact::file_restore::{DiskFileRestorer, SessionReads};
use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};
use mixdog_agent::compact::triggers::ToolMediaMeter;
use mixdog_rt::{InLane, InteractiveIo};

struct Folder(PathBuf);

#[allow(clippy::disallowed_methods, reason = "test-only: fixture files on disk")]
impl Folder {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("mixdog-compact-restore-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).expect("a folder");
        Self(dir)
    }

    fn write(&self, name: &str, body: impl AsRef<[u8]>) {
        std::fs::write(self.0.join(name), body).expect("a file");
    }
}

#[allow(clippy::disallowed_methods, reason = "test-only: fixture files on disk")]
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A session whose `read` asks before it opens `asks.rs`.
struct Reads;

#[async_trait]
impl SessionReads for Reads {
    async fn may_read(&self, path: &Path) -> bool {
        !path.ends_with("asks.rs")
    }
    fn holds_secrets(&self, _: &InLane<InteractiveIo>, path: &Path) -> bool {
        path.ends_with(".env")
    }
}

/// The skills as they are on disk now.
#[derive(Default)]
struct Shelf(Mutex<HashMap<String, (String, Option<Value>)>>);

impl Shelf {
    fn put(&self, name: &str, text: &str, native: Option<Value>) {
        self.0.lock().unwrap().insert(name.to_owned(), (body_of(name, text), native));
    }
}

#[async_trait]
impl CurrentSkills for Shelf {
    async fn resolve(&self, name: &str, preview: bool) -> Result<Option<CurrentSkill>, String> {
        let Some((body, native)) = self.0.lock().unwrap().get(name).cloned() else { return Ok(None) };
        let result = (!preview).then(|| CurrentSkillResult { summary: format!("Loaded skill: {name}"), native });
        Ok(Some(CurrentSkill { body, result }))
    }
}

struct NoToolMedia;
impl ToolMediaMeter for NoToolMedia {
    fn bytes(&self, _: &Content, _: bool) -> u64 {
        0
    }
    fn count(&self, _: &Content, _: bool) -> u64 {
        0
    }
}

fn body_of(name: &str, text: &str) -> String {
    format!("<skill>\n<name>{name}</name>\n{text}\n</skill>")
}

fn settings(window: u64) -> CompactSettings {
    CompactSettings {
        auto: true,
        context_window: Some(window),
        buffer_ratio: 0.1,
        request_reserve_tokens: window / 20,
        token_calibration: 1.0,
        ..CompactSettings::default()
    }
}

/// A session's compactor over a window, as the daemon wires it, with or without the disk.
fn session(settings: CompactSettings, folder: &Folder, shelf: &Arc<Shelf>, disk: bool) -> Arc<FreshCompactor> {
    session_over(settings, folder, disk.then(|| (shelf.clone() as _, Arc::new(Reads) as _)))
}

fn session_over(settings: CompactSettings, folder: &Folder, disk: Option<(Arc<dyn CurrentSkills>, Arc<dyn SessionReads>)>) -> Arc<FreshCompactor> {
    let route = RouteSpec {
        step: summary_run::RouteStep::Maintainer,
        provider: "openai",
        model: "m",
        context_window: 2_000_000,
        calibration: 1.0,
        sender: Arc::new(Scripted::answering(vec![valid_summary("the restore")])),
    };
    let io = mixdog_rt::testing::tokens().interactive_io;
    let (skills, reads) = disk.unzip();
    FreshCompactor::for_session(SessionCompactor {
        settings,
        parts: Arc::new(FreshParts {
            media: Arc::new(TextOnly),
            replay_owner: replay_owner(),
            rows: Arc::new(Rows),
            archive: Arc::new(PreviewArchive { session: "s".into() }),
            attachments: Arc::new(NoAttachments),
            redactor: Arc::new(NoRedaction),
            blobs: Arc::new(NoBlobs),
            skills,
            file_restore: reads.map(|reads| Arc::new(DiskFileRestorer::new(Some(folder.0.clone()), io, reads)) as _),
        }),
        triggers: TriggerSeams { tool_media: Arc::new(NoToolMedia), native_pdf: false },
        fork: Arc::new(ColdFork),
        resolver: Arc::new(MapResolver(vec![route])),
        summary_mode: summary_run::SummaryMode::Maintainer,
        conversation_threshold_tokens: Some(1),
    })
    .expect("a compactor")
}

fn step(id: &str, name: &str, arguments: Value, result: &str) -> [AgentMessage; 2] {
    [AgentMessage::assistant(String::new(), vec![call(id, name, arguments)]), AgentMessage::tool_text(id, result, ToolKind::Normal)]
}

fn read(id: &str, path: &str, window: Option<(u64, u64)>) -> [AgentMessage; 2] {
    let arguments = match window {
        Some((offset, limit)) => json!({ "file_path": path, "offset": offset, "limit": limit }),
        None => json!({ "file_path": path }),
    };
    step(id, "read", arguments, &format!("1\tstale content of {path} {}", "old ".repeat(100)))
}

fn edit(id: &str, path: &str, line: &str) -> [AgentMessage; 2] {
    step(id, "edit", json!({ "file_path": path, "old_string": "what stood there", "new_string": line }), &format!("Updated {path} (1 replacement)"))
}

/// The skills the one row asks to load again.
fn named_skills(messages: &[AgentMessage]) -> Vec<String> {
    let rows: Vec<String> = messages.iter().filter(|m| m.source == Some(Source::CompactSkillReload)).map(AgentMessage::text).collect();
    assert!(rows.len() <= 1, "{rows:?}");
    let Some(row) = rows.first() else { return Vec::new() };
    let names = row
        .strip_prefix("[mixdog-runtime] Skills used earlier whose instructions are no longer in this conversation: ")
        .and_then(|row| row.strip_suffix(". Reload each applicable one with `Skill` before work it covers."))
        .expect("the row's wording");
    names.split(", ").map(str::to_owned).collect()
}

fn load(id: &str, name: &str) -> Vec<AgentMessage> {
    let [ask, answer] = step(id, "Skill", json!({ "name": name }), &format!("Loaded skill: {name}"));
    vec![ask, answer, AgentMessage::sourced(Source::Skill, body_of(name, "Text as first loaded."))]
}

/// Shell work that fills the conversation to the trigger of `compactor`.
fn fill(compactor: &FreshCompactor, messages: &mut Vec<AgentMessage>, policy: &CompactPolicy, tag: &str) {
    let chunk = policy.trigger_tokens as usize / 36;
    let mut n = 0;
    while compactor.estimate_tokens(messages) + policy.request_reserve_tokens < policy.trigger_tokens {
        messages.extend(step(
            &format!("{tag}{n}"),
            "shell",
            json!({ "command": format!("cargo test {tag}{n}") }),
            &format!("{tag}{n} {}", "row ".repeat(chunk)),
        ));
        n += 1;
    }
}

async fn compact(compactor: &FreshCompactor, messages: &[AgentMessage], policy: &CompactPolicy) -> Vec<AgentMessage> {
    let request = CompactRequest { budget_tokens: policy.target_budget(), active_turn: true, ..request(messages, true) };
    let out = compactor.compact(request).await.expect("compacts");
    assert!(!out.skipped && pairs_whole(&out.messages));
    // As the store gives it back.
    out.messages.iter().map(|m| mixdog_agent::message_row::message_of(&mixdog_agent::message_row::row_of(m)).expect("the row decodes")).collect()
}

fn restored(messages: &[AgentMessage]) -> String {
    let rows: Vec<&AgentMessage> = messages.iter().filter(|m| m.source == Some(Source::CompactFileRestore)).collect();
    assert_eq!(rows.len(), 1, "one row names what is left out");
    rows[0].text()
}

fn long_file(marker: &str) -> String {
    (1..=1_500).map(|n| if n == 1_200 { format!("    {marker}\n") } else { format!("    let value_{n} = compute({n});\n") }).collect()
}

/// The conversation of a turn that read and edited files under two skills, then ran commands until its context was full.
fn worked() -> Vec<AgentMessage> {
    let mut messages = vec![system("rules"), AgentMessage::user("Finish the restore.")];
    messages.extend(load("s1", "tests"));
    messages.extend(load("s2", "office"));
    messages.extend(load("s3", "huge"));
    messages.extend(read("r1", "long.rs", Some((100, 50))));
    messages.extend(step(
        "e1",
        "edit",
        json!({ "file_path": "long.rs", "edits": [{ "lines": [1200], "text": "    let the_edited_line = restore_everything();" }] }),
        "Updated long.rs (1 edit)",
    ));
    messages.extend(edit("e2", "small.rs", "fn small() { now_on_disk() }"));
    // Read after its edit, it is still an edited file.
    messages.extend(read("r2", "small.rs", None));
    messages.extend(read("r3", "read.rs", None));
    for (id, path) in [("e3", ".env"), ("e4", "asks.rs"), ("e5", "blob.dat"), ("e6", "gone.rs")] {
        messages.extend(edit(id, path, "API_KEY=do-not-show"));
    }
    messages
}

fn disk() -> (Folder, Arc<Shelf>) {
    let folder = Folder::new();
    folder.write("small.rs", "fn small() { now_on_disk() }\n");
    folder.write("read.rs", "fn only_read() {}\n");
    folder.write("long.rs", long_file("let the_edited_line = restore_everything();"));
    folder.write(".env", "API_KEY=do-not-show\n");
    folder.write("asks.rs", "fn asks() { not_without_asking() }\n");
    folder.write("blob.dat", b"\x00\x01binary_bytes");
    let shelf = Arc::new(Shelf::default());
    shelf.put("tests", "Text as it is on disk now: one heavy run at a time.", None);
    shelf.put("office", "Render every page.", Some(json!({ "provider": "openai", "toolReferences": ["office"], "openaiTools": [{ "name": "office" }] })));
    shelf.put("huge", &"A rule nobody could keep in mind. ".repeat(8_000), None);
    (folder, shelf)
}

/// Small windows and large ones, and a limit set far below the window: what comes back is what is on disk, what may not be
/// shown is not, what does not fit is named, and the next compaction stays at least as far away as this one's content is large.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_and_skills_come_back_as_they_are_on_disk_well_below_the_next_compaction() {
    let (folder, shelf) = disk();
    let limited = CompactSettings { auto_limit: Some(60_000), request_reserve_tokens: 10_000, ..settings(1_000_000) };
    for settings in [settings(32_000), settings(200_000), settings(1_000_000), limited] {
        let policy = CompactPolicy::resolve(&settings).expect("a policy");
        let window = policy.boundary_tokens;
        let compactor = session(settings.clone(), &folder, &shelf, true);
        let mut messages = worked();
        fill(&compactor, &mut messages, &policy, "run");
        let before = compactor.estimate_tokens(&messages);
        let out = compact(&compactor, &messages, &policy).await;
        let after = compactor.estimate_tokens(&out);
        let named_only = compactor.estimate_tokens(&compact(&session(settings, &folder, &shelf, false), &messages, &policy).await);
        println!("window {window}, trigger {}: {before} -> {after} tokens, {named_only} with names alone", policy.trigger_tokens);
        assert!((after + policy.request_reserve_tokens) * 2 <= policy.trigger_tokens, "{window}: {after} of {}", policy.trigger_tokens);
        assert!(after > named_only && after - named_only <= 25_000, "{window}: {after} beside {named_only}");

        // A compaction right after it shows the same.
        for out in [&out, &compact(&compactor, &out, &policy).await] {
            let files = restored(out);
            assert!(files.contains("### small.rs [lines 1-1 of 1]\nfn small() { now_on_disk() }"), "{window}: {files}");
            assert!(files.contains("the_edited_line = restore_everything") && !files.contains("let value_100 ="), "{window}: the edited part: {files}");
            assert!(files.contains("- `asks.rs`") && files.contains("- `.env`") && files.contains("read what else you need"), "{window}: {files}");
            assert!(files.contains("- `read.rs`") && !files.contains("### read.rs"), "{window}: a file only read is a name: {files}");
            for hidden in ["do-not-show", "not_without_asking", "binary_bytes", "gone.rs", "stale content"] {
                assert!(!files.contains(hidden), "{window}: {hidden}: {files}");
            }
        }

        let texts = texts(&out);
        let skills: Vec<&String> = texts.iter().filter(|text| text.starts_with("<skill>")).collect();
        assert_eq!(skills.len(), 2, "{window}: {skills:?}");
        assert!(skills.iter().any(|text| text.contains("Text as it is on disk now")), "{window}: {skills:?}");
        assert_eq!(named_skills(&out), ["huge"], "{window}");
        let natives = out.iter().filter(|m| m.message.native_tool_search.is_some()).count();
        assert_eq!(natives, 1, "{window}: the tools of a restored skill are defined once");
    }
}

/// More files and skills than there is room for: the ones used last come back, up to the budget, and the others are named.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_used_last_fills_the_room_and_the_rest_is_named() {
    let (folder, shelf) = disk();
    let settings = settings(200_000);
    let policy = CompactPolicy::resolve(&settings).expect("a policy");
    let compactor = session(settings.clone(), &folder, &shelf, true);
    let mut messages = vec![system("rules"), AgentMessage::user("Finish the restore.")];
    for n in 0..4 {
        shelf.put(&format!("skill{n}"), &format!("skill{n} on disk. {}", "Follow this rule. ".repeat(900)), None);
        messages.extend(load(&format!("s{n}"), &format!("skill{n}")));
    }
    for n in 0..8 {
        let name = format!("file{n}.rs");
        folder.write(&name, (0..330).map(|line| format!("    let value_{line} = compute({line});\n")).collect::<String>());
        messages.extend(edit(&format!("e{n}"), &name, "    let value_200 = compute(200);"));
    }
    fill(&compactor, &mut messages, &policy, "run");
    let out = compact(&compactor, &messages, &policy).await;
    let names_alone = compactor.estimate_tokens(&compact(&session(settings, &folder, &shelf, false), &messages, &policy).await);
    let (before, after) = (compactor.estimate_tokens(&messages), compactor.estimate_tokens(&out));
    let files = restored(&out);
    let shown: Vec<usize> = (0..8).filter(|n| files.contains(&format!("### file{n}.rs"))).collect();
    let skills: Vec<usize> = (0..4).filter(|n| texts(&out).iter().any(|text| text.contains(&format!("skill{n} on disk")))).collect();
    println!("{before} -> {after} tokens, {names_alone} with names alone; files {shown:?}, skills {skills:?}");
    assert!((8_000..=14_000).contains(&(after - names_alone)), "{after} beside {names_alone}");
    assert_eq!(shown, [6, 7]);
    let excerpts = files.split_once("<restored-files>").expect("excerpts").1;
    let excerpts = compactor.estimate_tokens(&[AgentMessage::user(excerpts)]);
    assert!(excerpts <= 3_150, "{excerpts}");
    assert!((2..8).all(|n| files.contains(&format!("- `file{n}.rs`"))), "{files}");
    assert!(!skills.is_empty() && skills.ends_with(&[3]) && skills.len() < 4, "{skills:?}");
    let lines = named_skills(&out).len();
    assert_eq!(lines + skills.len(), 4, "each skill is there or named");
}

/// Defect caught: a file too large to restore and a line longer than one file's share took a place and showed nothing. The
/// line is cut to the share, and the file edited before the large one has its place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_gives_nothing_takes_no_place() {
    let (folder, shelf) = disk();
    let settings = settings(200_000);
    let policy = CompactPolicy::resolve(&settings).expect("a policy");
    let compactor = session(settings, &folder, &shelf, true);
    let long = "편집한 줄입니다 ".repeat(2_000);
    folder.write("korean.md", format!("# 제목\n{long}\n끝\n"));
    folder.write("large.txt", "a line of the large file\n".repeat(100_000));
    let mut messages = vec![system("rules"), AgentMessage::user("Finish the restore.")];
    messages.extend(edit("e1", "small.rs", "fn small() { now_on_disk() }"));
    messages.extend(edit("e2", "korean.md", &long));
    messages.extend(edit("e3", "large.txt", "a line of the large file"));
    fill(&compactor, &mut messages, &policy, "run");
    let files = restored(&compact(&compactor, &messages, &policy).await);
    assert!(files.contains("### small.rs [lines 1-1 of 1]\nfn small() { now_on_disk() }"), "{files}");
    let line = files.split_once("### korean.md [lines 2-2 of 3]\n").expect("the edited line").1.split_once("\n[truncated at restore cap;").expect("cut").0;
    assert!(long.starts_with(line) && line.chars().count() > 500, "{files}");
    assert!(files.contains("- `large.txt`") && !files.contains("### large.txt") && !files.contains("[omitted"), "{files}");
}

/// Pass after pass: nothing piles up, a skill nothing loads again becomes a line, a file nothing touches again a name, and a
/// new load or edit brings them back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_work_left_behind_does_not_come_back_for_good() {
    let (folder, shelf) = disk();
    let settings = settings(200_000);
    let policy = CompactPolicy::resolve(&settings).expect("a policy");
    let compactor = session(settings, &folder, &shelf, true);
    let mut messages = worked();
    let mut seen = Vec::new();
    for pass in 0..6 {
        fill(&compactor, &mut messages, &policy, &format!("run{pass}x"));
        let out = compact(&compactor, &messages, &policy).await;
        let bodies = |name: &str| out.iter().filter(|m| m.text().starts_with(&format!("<skill>\n<name>{name}<"))).count();
        let lines = named_skills(&out).len();
        assert_eq!(bodies("tests") + bodies("office") + lines, 3, "pass {pass}: each skill once, as text or as a line");
        let loads = out.iter().filter(|m| m.source == Some(Source::CompactSkillRestore)).count();
        assert_eq!(loads, bodies("office"), "pass {pass}: its tools stand with its text");
        assert!((compactor.estimate_tokens(&out) + policy.request_reserve_tokens) * 2 <= policy.trigger_tokens, "pass {pass}");
        seen.push((bodies("tests"), restored(&out).contains("### small.rs")));
        messages = out;
        if pass == 4 {
            messages.extend(load("again", "tests"));
            messages.extend(edit("again-file", "small.rs", "fn small() { now_on_disk() }"));
        }
    }
    assert_eq!(seen, [(1, true), (1, true), (1, false), (0, false), (0, false), (1, true)]);
}

/// A conversation 1.5.9 or 1.5.10 compacted holds those releases' rows: they are read as they are, and what they carried goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_the_last_release_compacted_goes_on() {
    use mixdog_agent::message_row::message_of;
    let (folder, shelf) = disk();
    let settings = settings(200_000);
    let policy = CompactPolicy::resolve(&settings).expect("a policy");
    let compactor = session(settings, &folder, &shelf, true);
    let native = json!({ "provider": "openai", "toolReferences": ["office"], "openaiTools": [{ "name": "office" }] });
    let rows = [
        json!({ "role": "system", "content": "rules" }),
        json!({ "role": "user", "content": format!("{SUMMARY_PREFIX}\nmessages=9 sha256=00 roles=user:9\n\n{}", valid_summary("old")), "meta": { "source": "compact-summary" } }),
        json!({ "role": "assistant", "content": ".", "meta": { "source": "context-ack" } }),
        json!({ "role": "user", "content": "[mixdog-runtime] Compact boundary.", "meta": { "span": 6, "source": "compact-skill-window", "synthetic": true } }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "skill-restore-0123456789abcdef01234567", "name": "Skill", "arguments": { "name": "office" } }], "meta": { "source": "compact-skill-restore" } }),
        json!({ "role": "tool", "toolCallId": "skill-restore-0123456789abcdef01234567", "content": "Loaded skill: office", "nativeToolSearch": native }),
        json!({ "role": "user", "content": body_of("office", "Old text."), "meta": "skill" }),
        json!({ "role": "user", "content": "[mixdog-runtime] Skill \"tests\" was active earlier, but Compact did not keep its instructions.", "meta": { "skill": "tests", "idle": 1, "source": "compact-skill-reload", "synthetic": true } }),
        json!({ "role": "user", "content": "[mixdog-runtime] Skill \"huge\" was active earlier; its instructions are no longer in this conversation. Load it again with the Skill tool before any work it covers.", "meta": { "skill": "huge", "source": "compact-skill-reload", "synthetic": true } }),
        json!({ "role": "user", "content": "<system-reminder>\n<compacted-exploration-index>\n- `small.rs`\n</compacted-exploration-index>\n</system-reminder>", "meta": { "source": "compact-file-restore", "synthetic": true, "fileRestore": { "files": [{ "path": "small.rs", "modified": true, "directRead": true, "window": { "offset": 1, "limit": 1 } }], "queries": [{ "key": "list:.", "label": "[list] . -> 3 entries" }], "names": ["src/other.rs", "913409ddfa"] } } }),
        json!({ "role": "user", "content": "Go on." }),
    ];
    let mut messages: Vec<AgentMessage> = rows.iter().map(|row| message_of(row).expect("a stored row")).collect();
    fill(&compactor, &mut messages, &policy, "run");
    let out = compact(&compactor, &messages, &policy).await;
    assert!(!restored(&out).contains("now_on_disk()"), "what was edited before that compaction, and where, it does not say");
    let texts = texts(&out);
    assert_eq!(texts.iter().filter(|text| text.contains("Render every page.")).count(), 1, "{texts:?}");
    assert!(restored(&out).contains("- `small.rs`"));
    assert_eq!(named_skills(&out), ["tests", "huge"], "the skills of the lines are named in one");
    assert_eq!(out.iter().filter(|m| m.source == Some(Source::CompactSkillRestore)).count(), 1);
    assert!(out.iter().all(|m| m.source != Some(Source::CompactSkillWindow)));
}

/// A session whose PreToolUse hook answers late: after 3 s for `slow*.rs`, never for `stuck.rs`.
struct LateReads(Arc<std::sync::atomic::AtomicUsize>);

/// Counts one judgement under way for as long as it lives.
struct UnderWay(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl SessionReads for LateReads {
    async fn may_read(&self, path: &Path) -> bool {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _under_way = UnderWay(self.0.clone());
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if name.starts_with("slow") {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        } else if name == "stuck.rs" {
            std::future::pending::<()>().await;
        }
        true
    }
    fn holds_secrets(&self, _: &InLane<InteractiveIo>, _: &Path) -> bool {
        false
    }
}

/// A hook or a drive that does not answer holds a compaction for one short time in all: what was read by then is there, the
/// rest is named, and a cancel ends the wait at once.
#[tokio::test(start_paused = true)]
async fn a_permission_that_does_not_come_holds_a_compaction_only_shortly() {
    let (folder, shelf) = disk();
    let settings = settings(200_000);
    let policy = CompactPolicy::resolve(&settings).expect("a policy");
    let under_way = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let compactor = session_over(settings, &folder, Some((shelf, Arc::new(LateReads(under_way.clone())))));
    let mut messages = vec![system("rules"), AgentMessage::user("Finish the restore.")];
    for name in ["slow2.rs", "slow1.rs", "stuck.rs", "slow0.rs", "quick.rs"] {
        let line = format!("fn body_of_{}() {{}}", name.trim_end_matches(".rs"));
        folder.write(name, &line);
        messages.extend(edit(name, name, &line));
    }
    fill(&compactor, &mut messages, &policy, "run");

    let started = tokio::time::Instant::now();
    let out = tokio::time::timeout(std::time::Duration::from_secs(60), compact(&compactor, &messages, &policy)).await.expect("the compaction ends");
    assert!(started.elapsed() <= std::time::Duration::from_secs(6), "{:?}", started.elapsed());
    let files = restored(&out);
    assert!(files.contains("fn body_of_quick") && files.contains("fn body_of_slow0"), "{files}");
    for name in ["stuck", "slow1", "slow2"] {
        assert!(files.contains(&format!("- `{name}.rs`")) && !files.contains(&format!("fn body_of_{name}")), "{files}");
    }

    let started = tokio::time::Instant::now();
    let cancel = tokio_util::sync::CancellationToken::new();
    let stop = async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert_eq!(under_way.load(std::sync::atomic::Ordering::SeqCst), 1, "the restore is under way");
        cancel.cancel();
    };
    let (cancelled, ()) = tokio::join!(mixdog_agent::env::or_cancelled(&cancel, compact(&compactor, &messages, &policy)), stop);
    assert!(cancelled.is_none() && started.elapsed() < std::time::Duration::from_millis(1_100), "{:?}", started.elapsed());
    assert_eq!(under_way.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing goes on");
}

/// The current Goal stands beside the summary: where little is left below the size before, the skill's text gives way, not the
/// compaction.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restored_skill_never_costs_the_compaction_its_reduction() {
    let (folder, shelf) = disk();
    let settings = settings(200_000);
    let policy = CompactPolicy::resolve(&settings).expect("a policy");
    let compactor = session(settings.clone(), &folder, &shelf, true);
    shelf.put("rules", &"Follow this rule. ".repeat(1_800), None);
    let mut messages = vec![system("rules"), AgentMessage::user("Finish the restore.")];
    messages.extend(load("s1", "rules"));
    for n in 0..30 {
        messages.extend(step(&format!("run{n}"), "shell", json!({ "command": format!("cargo test {n}") }), &"row ".repeat(1_500)));
    }
    let before = compactor.estimate_tokens(&messages);
    let names_alone = session(settings, &folder, &shelf, false);
    let compacted = async |compactor: &FreshCompactor, goal: &str| {
        let request = CompactRequest { budget_tokens: policy.target_budget(), active_turn: true, latest_user_prefix: goal, ..request(&messages, true) };
        compactor.compact(request).await.expect("compacts")
    };
    let holds_text = |out: &[AgentMessage]| out.iter().any(|m| m.source == Some(Source::Skill));
    assert!(holds_text(&compacted(&compactor, "").await.messages), "with room to spare its text comes back");
    // A Goal that leaves the names alone about 3,000 tokens smaller than the conversation was: less than the skill's text.
    let goal = |words: u64| format!("<system-reminder>\n<goal_state>\n{}\n</goal_state>\n</system-reminder>", "goal ".repeat(words as usize));
    let left = before - compactor.estimate_tokens(&compacted(&names_alone, "").await.messages) - 3_000;
    let goal = goal(left * 1_000 / compactor.estimate_tokens(&[AgentMessage::user(goal(1_000))]));
    let named = compacted(&names_alone, &goal).await;
    assert!(!named.skipped, "without the skill's text the compaction passes");
    let tight = compacted(&compactor, &goal).await;
    let after = compactor.estimate_tokens(&tight.messages);
    println!("{before} -> {after} tokens, {} with names alone", compactor.estimate_tokens(&named.messages));
    assert!(!tight.skipped && after < before, "{after} of {before}");
    assert!(!holds_text(&tight.messages));
    assert_eq!(named_skills(&tight.messages), ["rules"], "it is named");
}

/// A skill whose text the kept steps hold takes nothing of the room of the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skill_the_kept_steps_hold_leaves_the_room_to_the_others() {
    let (folder, shelf) = disk();
    let settings = settings(200_000);
    let policy = CompactPolicy::resolve(&settings).expect("a policy");
    let compactor = session(settings, &folder, &shelf, true);
    for name in ["earlier", "newest"] {
        shelf.put(name, &format!("{name} on disk. {}", "Follow this rule. ".repeat(1_500)), None);
    }
    let mut messages = vec![system("rules"), AgentMessage::user("Finish the restore.")];
    messages.extend(load("s1", "earlier"));
    fill(&compactor, &mut messages, &policy, "run");
    messages.extend(load("s2", "newest"));
    let out = compact(&compactor, &messages, &policy).await;
    for name in ["earlier", "newest"] {
        assert_eq!(texts(&out).iter().filter(|text| text.contains(&format!("{name} on disk"))).count(), 1, "{name}");
    }
    assert!(out.iter().any(|m| m.tool_call_id() == Some("s2")), "the newest load is a kept step");
}

/// The spellings of `path` that `read` takes and the file system does not.
#[allow(clippy::disallowed_methods, reason = "test-only: the home folder `read` expands `~` to")]
fn spellings(path: &Path) -> Vec<String> {
    let slashed = path.to_string_lossy().replace('\\', "/");
    let mut out = Vec::new();
    if cfg!(windows) {
        out.push(format!("/{}{}", slashed[..1].to_ascii_lowercase(), &slashed[2..]));
    }
    let home = PathBuf::from(std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default());
    if home.is_absolute() && home.components().next() == path.components().next() {
        let below_root = |path: &Path| path.components().filter(|part| matches!(part, std::path::Component::Normal(_))).count();
        let from_root = if cfg!(windows) { &slashed[3..] } else { &slashed[1..] };
        out.push(format!("~/{}{from_root}", "../".repeat(below_root(&home))));
    }
    out
}

/// A file edited as `~/…` or `/c/…` is the file the tools opened, not one that is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_named_as_only_read_understands_it_comes_back() {
    let (folder, shelf) = disk();
    let settings = settings(200_000);
    let policy = CompactPolicy::resolve(&settings).expect("a policy");
    let compactor = session(settings, &folder, &shelf, true);
    let spelled = spellings(&folder.0.join("small.rs"));
    println!("{spelled:?}");
    assert!(!spelled.is_empty());
    for path in spelled {
        let mut messages = vec![system("rules"), AgentMessage::user("Finish the restore.")];
        messages.extend(edit("e1", &path, "fn small() { now_on_disk() }"));
        fill(&compactor, &mut messages, &policy, "run");
        let files = restored(&compact(&compactor, &messages, &policy).await);
        assert!(files.contains("### small.rs [lines 1-1 of 1]\nfn small() { now_on_disk() }") && files.contains("- `small.rs`"), "{path}: {files}");
    }
}

/// A catalogue that cannot read `broken`, or never answers for it.
struct Faulty {
    shelf: Arc<Shelf>,
    hangs: bool,
}

#[async_trait]
impl CurrentSkills for Faulty {
    async fn resolve(&self, name: &str, preview: bool) -> Result<Option<CurrentSkill>, String> {
        if name != "broken" {
            return self.shelf.resolve(name, preview).await;
        }
        if self.hangs {
            std::future::pending::<()>().await;
        }
        Err("the catalogue could not be read".to_owned())
    }
}

/// A skill the catalogue cannot give is named, and the compaction goes on.
#[tokio::test(start_paused = true)]
async fn a_skill_that_cannot_be_read_is_named_and_fails_nothing() {
    let (folder, shelf) = disk();
    let settings = settings(200_000);
    let policy = CompactPolicy::resolve(&settings).expect("a policy");
    for hangs in [false, true] {
        let skills = Arc::new(Faulty { shelf: shelf.clone(), hangs });
        let compactor = session_over(settings.clone(), &folder, Some((skills, Arc::new(Reads))));
        let mut messages = vec![system("rules"), AgentMessage::user("Finish the restore.")];
        messages.extend(load("s1", "tests"));
        messages.extend(load("s2", "broken"));
        fill(&compactor, &mut messages, &policy, "run");
        let started = tokio::time::Instant::now();
        let request = CompactRequest { budget_tokens: policy.target_budget(), active_turn: true, ..request(&messages, true) };
        let out = tokio::time::timeout(std::time::Duration::from_secs(60), compactor.compact(request)).await.expect("the compaction ends");
        let out = out.expect("the compaction goes on");
        assert!(!out.skipped && started.elapsed() <= std::time::Duration::from_secs(6), "{:?}", started.elapsed());
        let texts = texts(&out.messages);
        assert!(named_skills(&out.messages).contains(&"broken".to_owned()), "{texts:?}");
        // One that never answers uses up the time of all.
        let named = named_skills(&out.messages).contains(&"tests".to_owned());
        assert_eq!((texts.iter().any(|text| text.contains("Text as it is on disk now")), named), (!hangs, hangs), "{texts:?}");
    }
}
