//! The recovery of a turn the process died in, killed for real at each write it makes: a child process (this test binary,
//! `recovery_kill_child`) opens the thread over the real store with a hook around every commit, holds there, and the parent
//! ends it (`Child::kill`). A fresh open after each kill, in the parent, must finish the recovery: the unconfirmed result and the restart line
//! once each, whichever write the kill cut (Node keeps the checkpoint until the recovery is saved).

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use mixdog_core_api::call::{CallContext, CoreRequest};
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::{ConnectionId, SubscriptionId};
use mixdog_core_api::ids::{ItemId, Method};
use mixdog_core_api::mock::{MockConnection, MockLimits};
use mixdog_core_api::sink::ConnectionSink;
use mixdog_core_api::{FeedSource, Reply, ThreadDirectory, ThreadHandle};
use serde_json::json;

use super::seams::RunOutcome;
use super::testing::{CallCounted, CommitHook, DataDir, Rig};
use super::tests::{real_store, real_store_and_index, start_thread, turn};
use super::worktree::worktree_tests::{cached_template, copy_dir};
use super::{ItemCommit, SessionDirectory};

const STAGE: &str = "MIXDOG_RECOVERY_KILL_STAGE";
const DIR: &str = "MIXDOG_RECOVERY_KILL_DIR";
const POINT: &str = "MIXDOG_RECOVERY_KILL_POINT";
const THREAD: &str = "MIXDOG_RECOVERY_KILL_THREAD";

/// What the child said before the parent let it go.
enum Ended {
    /// It stopped where asked (and the parent killed it), naming what it held.
    Held(String),
    /// It ran to its end.
    Done,
}

/// A report line. The test harness may print the test's name on the same line before it, so the parent finds it after the tag.
fn say(line: &str) {
    use std::io::Write;
    println!("{TAG}{line}");
    let _ = std::io::stdout().flush();
}

const TAG: &str = "RK:";

/// The child is about to do `what`: the parent names it when the child says nothing more.
fn at(what: &str) {
    say(&format!("AT {what}"));
}

/// Holds the calling thread until the parent kills the process.
fn held(what: &str) -> ! {
    say(&format!("HELD {what}"));
    loop {
        std::thread::park();
    }
}

/// A script whose turn commits a call named `call` and never ends (the process dies there); `told` fires once the row is durable.
fn dies_after_call(rig: &Rig, call: &'static str, told: Arc<tokio::sync::Notify>) {
    rig.set_script(Arc::new(move |run| {
        let told = told.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let body = json!({ "role": "assistant", "content": "Reading.", "toolCalls": [{ "id": call, "name": "read", "arguments": { "path": "a.txt" } }] });
            let item = ItemCommit { iid: ItemId::from(format!("itm_{call}")), role: Some("assistant".into()), model: true, visible: true, body, prompt: None };
            run.port.commit_item(item).await.expect("commit");
            told.notify_one();
            std::future::pending::<RunOutcome>().await
        })
    }));
}

/// `thread/modelMessages/list`: what a client reads, as (role, content) with the whole rows for the mark check.
async fn listed(directory: &SessionDirectory, id: &mixdog_core_api::ids::ThreadId) -> Vec<serde_json::Value> {
    let read = CoreRequest {
        method: Method("thread/modelMessages/list"),
        params: json!({ "threadId": id, "start": 0 }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    let Reply::Value(reply) = directory.request(read).await.expect("thread/modelMessages/list") else { panic!("a value reply") };
    reply["messages"].as_array().cloned().expect("the messages")
}

/// `normalizeStaleCompactingStage` (`compaction-runner.mjs`): only the transient `compacting` stage (or `inProgress: true`) is
/// rewritten, to `lastStage: 'interrupted'`, `inProgress: false` and `lastCheckedAt: now`; every other key and every terminal
/// stage stays as stored.
#[test]
fn only_a_transient_compacting_stage_is_normalized() {
    let header = |compaction: serde_json::Value| -> mixdog_store::schema::record::Header {
        serde_json::from_value(json!({ "id": "s", "compaction": compaction })).expect("a header")
    };
    let change =
        |compaction: serde_json::Value| super::actor::stale_compacting_change(&header(compaction), 77).map(|change| serde_json::Value::Object(change.set));
    assert_eq!(
        change(json!({ "lastCheckedAt": 5, "lastStage": "compacting", "compactCount": 2 })),
        Some(json!({ "compaction": { "lastCheckedAt": 77, "lastStage": "interrupted", "compactCount": 2, "inProgress": false } }))
    );
    assert_eq!(
        change(json!({ "lastStage": "post_turn", "inProgress": true })),
        Some(json!({ "compaction": { "lastStage": "interrupted", "inProgress": false, "lastCheckedAt": 77 } }))
    );
    for stage in ["post_turn", "manual", "auto_clear", "overflow_failed", "pre_send", "interrupted"] {
        assert_eq!(change(json!({ "lastStage": stage, "inProgress": false })), None, "{stage}");
    }
    assert_eq!(super::actor::stale_compacting_change(&header(json!(null)), 77), None);
}

/// The child half: a no-op in a normal run. `seed` leaves a thread whose process died with a tool call unanswered; `recover`
/// opens it with the commit hook that holds at the point `POINT` names; `linger` reports a result and stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, reason = "the child reads the variables the parent set")]
async fn recovery_kill_child() {
    let Ok(stage) = std::env::var(STAGE) else {
        return;
    };
    if stage == "linger" {
        say("DONE");
        loop {
            std::thread::park();
        }
    }
    let dir = PathBuf::from(std::env::var(DIR).expect("the data dir"));
    let rig = Rig::new();
    let committed = Arc::new(tokio::sync::Notify::new());
    dies_after_call(&rig, "call_1", committed.clone());
    if stage == "seed" {
        at("opening the store");
        let directory = SessionDirectory::new(rig.deps_on(real_store(&dir).await));
        at("starting the thread");
        let handle = start_thread(&directory).await;
        at("starting the turn");
        turn(&handle, "read a", "op-1").await;
        at("waiting for the call row");
        super::testing::awaiting(|| "the tool call row to be durable".to_owned(), committed.notified()).await;
        held(handle.id.as_str());
    }
    let id = mixdog_core_api::ids::ThreadId::from(std::env::var(THREAD).expect("the thread").as_str());
    at("opening the store");
    let point = std::env::var(POINT).expect("the point").parse::<usize>().expect("a point");
    let seen = AtomicUsize::new(0);
    let hook: CommitHook = Arc::new(move |_| {
        let at = seen.fetch_add(1, Ordering::SeqCst);
        if at == point {
            held(&at.to_string());
        }
    });
    let store = CallCounted::with_commit_hook(real_store(&dir).await, hook);
    at("opening the thread");
    let _reopened = reopen(&rig, store, &id).await;
    say("DONE");
}

/// Opens the thread over `store` as a restarted process does.
async fn reopen(rig: &Rig, store: Arc<dyn super::ThreadStore>, id: &mixdog_core_api::ids::ThreadId) -> (SessionDirectory, Arc<super::SessionHandle>) {
    // The product's transcript, as a client's attach shows the recovered rows through it (the rig's text stub shows none of them as Node does).
    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(super::transcript::RecordTranscript::new());
    let directory = SessionDirectory::new(Arc::new(deps));
    let reopened = directory.open_handle(id, &CallContext::internal("test")).await.expect("open");
    (directory, reopened)
}

/// Opens the killed child's store plainly and checks the conversation; `dir` closes its index. Every pass runs on the one runtime
/// (the process-wide ticker belongs to the first that uses it), and a static's drop never waits for what the session's tasks still run.
fn verify(dir: &DataDir, thread: &str) {
    static RUNTIME: LazyLock<tokio::runtime::Runtime> =
        LazyLock::new(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("a runtime"));
    RUNTIME.block_on(super::testing::awaiting(|| "the recovered thread to open and be read".to_owned(), async {
        let rig = Rig::new();
        dies_after_call(&rig, "call_1", Arc::default());
        let (store, index) = real_store_and_index(dir.path()).await;
        dir.index(index);
        let (directory, reopened) = reopen(&rig, store, &mixdog_core_api::ids::ThreadId::from(thread)).await;
        assert_recovered_once(&reopened).await;
        directory.shutdown().await;
    }));
}

/// The reopened conversation and a newly attached client both see the unconfirmed result once. The turn ends interrupted.
async fn assert_recovered_once(reopened: &Arc<super::SessionHandle>) {
    let read = CoreRequest { method: Method("thread/messages/read"), params: json!({}), op: None, ctx: CallContext::internal("test") };
    let Reply::Value(read) = reopened.request(read).await.expect("read") else { panic!("a value") };
    let messages = read["messages"].as_array().expect("messages");
    let shown: Vec<(&str, &str)> = messages.iter().map(|m| (m["role"].as_str().unwrap_or_default(), m["content"].as_str().unwrap_or_default())).collect();
    let [("user", "read a"), ("assistant", "Reading."), ("tool", result), ("user", "[Request interrupted by process restart]")] = shown[..] else {
        panic!("the reopened conversation: {read}");
    };
    assert!(result.starts_with("[status: outcome-unknown]\n"), "{result}");
    let connection = MockConnection::new(ConnectionId(1), MockLimits::default());
    let source: Arc<dyn FeedSource> = reopened.clone();
    let attached = mixdog_core_api::feed::subscribe(&source, SubscriptionId::from("sub1"), Window::LastItems(50), None, &connection).expect("attach");
    connection.send_control_release(bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let snapshot = connection
        .drain_text()
        .iter()
        .filter_map(|text| serde_json::from_str::<serde_json::Value>(text.split_once(':').expect("a rendered frame").1).ok())
        .find(|frame| frame["method"] == "thread/snapshot")
        .expect("the attach is answered with a snapshot");
    let items = snapshot["params"]["items"].as_array().expect("the snapshot's items");
    let count = |wanted: &dyn Fn(&serde_json::Value) -> bool| items.iter().filter(|item| wanted(item)).count();
    assert_eq!(count(&|item| item["type"] == "toolCall" && item["run"]["result"] == result), 1, "the same unconfirmed result once: {items:?}");
    assert_eq!(count(&|item| item["type"] == "turnEnd" && item["status"] == "cancelled"), 1, "the cancelled end of the turn once: {items:?}");
    assert_eq!(count(&|item| item["type"] == "statusRow" && item["kind"] == "loopdone"), 0, "the end closes the turn's loop, once: {items:?}");
}
#[allow(clippy::disallowed_methods, reason = "the parent starts the child from this test binary and reads its output on a thread")]
fn run_child(dir: &Path, stage: &str, point: Option<usize>, thread: Option<&str>) -> Ended {
    let mut command = Command::new(std::env::current_exe().expect("this test binary"));
    command
        .args(["--exact", &format!("{}::recovery_kill_child", module_path!().trim_start_matches("mixdog_core_session::")), "--nocapture", "--test-threads=1"])
        .env(STAGE, stage)
        .env(DIR, dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(point) = point {
        command.env(POINT, point.to_string());
    }
    if let Some(thread) = thread {
        command.env(THREAD, thread);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().expect("the child starts");
    // The child's lines come through a channel, so the wait for the next one has an end.
    let (tx, lines) = std::sync::mpsc::channel();
    let stdout = child.stdout.take().expect("piped");
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    let mut at = "starting".to_owned();
    loop {
        let line = match lines.recv_timeout(CHILD_SILENCE) {
            Ok(line) => line.expect("a line"),
            Err(RecvTimeoutError::Disconnected) => panic!("the {stage} child (point {point:?}) ended at \"{at}\" without finishing: {:?}", child.wait()),
            Err(RecvTimeoutError::Timeout) => silent(&mut child, stage, point, &at),
        };
        let Some((_, report)) = line.split_once(TAG) else { continue };
        if let Some(what) = report.strip_prefix("HELD ") {
            child.kill().expect("the child is killed");
            child.wait().expect("the child is gone");
            return Ended::Held(what.to_owned());
        }
        if let Some(phase) = report.strip_prefix("AT ") {
            at = phase.to_owned();
        }
        if report == "DONE" {
            // It says DONE after its last check, so its result is in. Its exit is not waited for: the runtime's drop joins every
            // worker and blocking thread with no bound, whatever the session's tasks still run, and a kill here is one more
            // boundary the next open has to take. It may have left by itself already.
            let _ = child.kill();
            child.wait().expect("the child is gone");
            return Ended::Done;
        }
    }
}

/// How long a child may say nothing before the parent fails with where it was: past the 30 s of the child's own waits
/// (`testing::awaiting`), which say what they waited for, and well inside the runner's limit for the test.
const CHILD_SILENCE: Duration = Duration::from_secs(40);

/// The child said nothing for [`CHILD_SILENCE`]: it is ended, and the test fails with the last place it reported and
/// what its threads were doing.
fn silent(child: &mut Child, stage: &str, point: Option<usize>, at: &str) -> ! {
    let running = matches!(child.try_wait(), Ok(None));
    let threads = threads_of(child.id());
    let _ = child.kill();
    let ended = child.wait();
    panic!(
        "the {stage} child (point {point:?}) said nothing for {CHILD_SILENCE:?} at \"{at}\"; still running: {running}; its threads: {threads}; ended as {ended:?}"
    );
}

/// Each thread of the process `pid` by name, with the system call it is in (its number and arguments, `proc(5)`
/// `/proc/<pid>/task/<tid>/syscall`): which thread waits, and on a lock, a flush or a read.
#[cfg(target_os = "linux")]
#[allow(clippy::disallowed_methods, reason = "the parent reads the state of the child it started")]
fn threads_of(pid: u32) -> String {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else { return "unreadable".to_owned() };
    let thread = |task: std::fs::DirEntry| {
        let read = |name: &str| std::fs::read_to_string(task.path().join(name)).map_or_else(|error| error.to_string(), |text| text.trim().to_owned());
        format!("{} [{}]", read("comm"), read("syscall"))
    };
    tasks.flatten().map(thread).collect::<Vec<_>>().join("; ")
}

#[cfg(not(target_os = "linux"))]
fn threads_of(_pid: u32) -> String {
    "not read on this system".to_owned()
}
/// A fork taken after a recovery inherits its rows, mark included; a kill in the fork's own turn and the recovery of it must close
/// only the fork's turn: the parent's unconfirmed result and restart line are not derived again, and no client read shows the mark.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recovery_in_a_fork_leaves_the_rows_of_the_recovered_parent_alone() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let told = Arc::new(tokio::sync::Notify::new());
    dies_after_call(&rig, "call_parent", told.clone());
    let first = SessionDirectory::new(rig.deps_on(store.clone()));
    let parent = start_thread(&first).await;
    turn(&parent, "one", "op-1").await;
    super::testing::awaiting(|| "the parent's call row to be durable".to_owned(), told.notified()).await;

    // The process dies; the next open recovers the parent, and a fork is taken from the recovered thread.
    let second = SessionDirectory::new(rig.deps_on(store.clone()));
    let recovered = second.open_handle(&parent.id, &CallContext::internal("test")).await.expect("the parent reopens");
    let fork = CoreRequest {
        method: Method("thread/fork"),
        params: json!({ "threadId": parent.id, "opId": "op-fork" }),
        op: Some(mixdog_core_api::ids::OpId::from("op-fork")),
        ctx: CallContext::internal("test"),
    };
    let Reply::Value(forked) = recovered.request(fork).await.expect("thread/fork") else { panic!("thread/fork answers a value") };
    let fork_id = mixdog_core_api::ids::ThreadId::from(forked["thread"]["id"].as_str().expect("the fork's id"));
    let parent_rows = listed(&second, &parent.id).await;
    assert_eq!(parent_rows.len(), 4, "{parent_rows:?}");

    dies_after_call(&rig, "call_fork", told.clone());
    let heir = second.open_handle(&fork_id, &CallContext::internal("test")).await.expect("the fork opens");
    turn(&heir, "two", "op-2").await;
    super::testing::awaiting(|| "the fork's call row to be durable".to_owned(), told.notified()).await;

    let third = SessionDirectory::new(rig.deps_on(store));
    third.open_handle(&fork_id, &CallContext::internal("test")).await.expect("the fork reopens");
    let heir_rows = listed(&third, &fork_id).await;
    let shown: Vec<(&str, &str)> = heir_rows.iter().map(|m| (m["role"].as_str().unwrap_or_default(), m["content"].as_str().unwrap_or_default())).collect();
    let restart = "[Request interrupted by process restart]";
    // The parent's four rows once, then the fork's own turn closed once (the inheritance boundary row, if any, is not a recovery row).
    let closed = shown.iter().filter(|(role, content)| *role == "tool" && content.starts_with("[status: outcome-unknown]\n")).count();
    assert_eq!(closed, 2, "one unconfirmed result per turn: {shown:?}");
    assert_eq!(shown.iter().filter(|(_, content)| *content == restart).count(), 2, "one restart line per turn: {shown:?}");
    // The inheritance boundary is stamped on the fork's last inherited row (`meta.sessionInheritances`), so the rows are compared by what they say.
    let said = |rows: &[serde_json::Value]| rows.iter().map(|m| (m["role"].clone(), m["content"].clone())).collect::<Vec<_>>();
    assert_eq!(said(&heir_rows[..4]), said(&parent_rows), "the parent's rows come first, as they were");
    assert!(heir_rows.iter().chain(&parent_rows).all(|row| row.pointer("/meta/restartRecovery").is_none()), "no read shows the stored mark");
}

/// The data folder a killed `seed` child left, and its thread: one seed for every test here, each pass on its own copy.
#[allow(clippy::disallowed_methods, reason = "the thread's id is kept beside the shared data folder")]
fn seeded() -> (PathBuf, String) {
    let template = cached_template("recovery-seed", "thread", |root| {
        let data = root.join("data");
        std::fs::create_dir(&data).expect("the data folder");
        let Ended::Held(thread) = run_child(&data, "seed", None, None) else { panic!("the seed holds") };
        std::fs::write(root.join("thread"), thread).expect("the thread's id");
    });
    (template.join("data"), std::fs::read_to_string(template.join("thread")).expect("the thread's id"))
}

/// The kill points are every boundary a kill can leave the store at, three kinds (`CommitPoint`): before a commit's batch reaches the
/// store, after the store acknowledged it, and between two records of one batch. The last kind is needed: the store's format
/// (`mixdog-store/FORMAT.md` §7, "a crash is recovered automatically") keeps every complete frame of a batch the crash cut, so a
/// kill inside one commit leaves a prefix of its records, a state neither commit boundary shows. The hooked log writes a batch a
/// record at a time to hold the process after each prefix; a cut inside one record's frame (a torn frame) is dropped by the open
/// and leaves the prefix before it. So every state a kill can leave is a prefix of the records the recovery writes, at every
/// position, and each is killed at here: the next open finishes the recovery with no row missing or doubled.
#[test]
fn a_kill_at_any_write_of_a_recovery_leaves_it_to_finish_at_the_next_open() {
    let (seeded, thread) = seeded();
    let mut killed_at = 0;
    for point in 0..64 {
        let dir = DataDir::default();
        copy_dir(&seeded, dir.path());
        let ended = run_child(dir.path(), "recover", Some(point), Some(&thread));
        killed_at += usize::from(matches!(ended, Ended::Held(_)));
        verify(&dir, &thread);
        if matches!(ended, Ended::Done) {
            assert!(killed_at >= 2, "the recovery wrote nothing to cut: {killed_at}");
            return;
        }
    }
    panic!("the recovery never ended within 64 points");
}
/// A child that reported its result and then never leaves (`linger`: its test thread stays, as a runtime whose drop waits for a
/// thread that does not end) does not hold the parent: the parent ends it.
#[test]
fn a_child_that_does_not_leave_after_its_result_is_ended_by_the_parent() {
    let dir = tempfile::tempdir().expect("data dir");
    assert!(matches!(run_child(dir.path(), "linger", None, None), Ended::Done));
}
/// A recovery killed at point `first`, then the recovery of that killed again at each of its own points, each pair on a fresh
/// copy of the post-first-kill data directory: the open after the second kill finishes the recovery with each row once. How many
/// second kills cut a write; `None` when the first recovery has no point `first` (it ended before it).
fn second_kills_after(first: usize) -> Option<usize> {
    let after_first = tempfile::tempdir().expect("first-kill data dir");
    let (seeded, thread) = seeded();
    copy_dir(&seeded, after_first.path());
    if !matches!(run_child(after_first.path(), "recover", Some(first), Some(&thread)), Ended::Held(_)) {
        return None;
    }
    let mut pairs = 0;
    for second in 0..64 {
        let dir = DataDir::default();
        copy_dir(after_first.path(), dir.path());
        let again = run_child(dir.path(), "recover", Some(second), Some(&thread));
        pairs += usize::from(matches!(again, Ended::Held(_)));
        verify(&dir, &thread);
        if matches!(again, Ended::Done) {
            break;
        }
    }
    Some(pairs)
}

/// Every pair of a first and a second kill, one test per first kill point: each is a row of the matrix, of the size of
/// `a_kill_at_any_write_of_a_recovery_leaves_it_to_finish_at_the_next_open`, so the matrix is not one test whose length is the
/// square of the recovery's writes. `past_the_last_point` fails when the recovery has a point no test here starts from.
mod a_second_kill_during_the_recovery_leaves_each_row_once {
    use super::second_kills_after;

    /// The first point no test below starts from.
    const PAST_THE_LAST: usize = 9;

    #[test]
    fn after_a_first_kill_at_point_0() {
        let pairs = second_kills_after(0).expect("the recovery wrote nothing to cut");
        assert!(pairs >= 2, "the second recovery wrote nothing to cut: {pairs}");
    }

    macro_rules! after_a_first_kill_at {
        ($($name:ident: $first:literal),* $(,)?) => {
            $(
                #[test]
                fn $name() {
                    const { assert!($first < PAST_THE_LAST) };
                    let _ = second_kills_after($first);
                }
            )*
        };
    }

    after_a_first_kill_at! {
        after_a_first_kill_at_point_1: 1,
        after_a_first_kill_at_point_2: 2,
        after_a_first_kill_at_point_3: 3,
        after_a_first_kill_at_point_4: 4,
        after_a_first_kill_at_point_5: 5,
        after_a_first_kill_at_point_6: 6,
        after_a_first_kill_at_point_7: 7,
        after_a_first_kill_at_point_8: 8,
    }

    #[test]
    fn past_the_last_point() {
        assert_eq!(second_kills_after(PAST_THE_LAST), None, "the recovery has a point {PAST_THE_LAST}: add its test and move the bound");
    }
}
/// A process that died while a compaction ran left `lastStage: 'compacting'` in the header: the next open of the session writes
/// `interrupted` over it, before any turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_opened_after_a_crash_in_a_compaction_is_no_longer_compacting() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::{HeaderChange, MetaRecord, Record};

    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let thread = start_thread(&first).await;
    let mut set = serde_json::Map::new();
    set.insert("compaction".into(), json!({ "lastStage": "compacting", "lastTrigger": "pre_send", "compactCount": 1 }));
    rig.store.append_record(
        &thread.id,
        Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, unset: Vec::new(), patch: Default::default() }) }),
    );

    let second = SessionDirectory::new(rig.deps());
    second.open_handle(&thread.id, &CallContext::internal("test")).await.expect("the thread reopens");
    let stored = super::testing::awaiting(|| "the normalized stage to be stored".to_owned(), async {
        loop {
            let compaction = rig.store.stored_header(&thread.id).and_then(|header| header.get("compaction").cloned());
            if let Some(compaction) = compaction.filter(|compaction| compaction["lastStage"] == "interrupted") {
                return compaction;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(stored["inProgress"], json!(false));
    assert_eq!(stored["lastTrigger"], json!("pre_send"));
    assert_eq!(stored["compactCount"], json!(1));
    assert!(stored["lastCheckedAt"].is_number());
}
