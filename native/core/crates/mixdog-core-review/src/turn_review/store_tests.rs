//! The per-turn change-record file against Node's recording of it (`fixtures/turn-change-store`): the lines a run of
//! upserts and updates leaves in `changes/<hash>.jsonl`, the records a read answers, and a previous-format
//! `changes/<hash>.json` read as it is and migrated by the first write. Timestamps are the one normalised field (the
//! recording counts `Date.now`; a core stamps real time).
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: real directories")]

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use serde_json::json;

use super::disk::LaneDisk;
use super::ports::ReviewDisk;
use super::store::Store;

fn store_in(data: &Path) -> Store {
    let disk: Arc<dyn ReviewDisk> = Arc::new(LaneDisk::new(mixdog_rt::testing::tokens()));
    Store::new(disk, data)
}

fn changes_dir(data: &Path) -> PathBuf {
    data.join("turn-snapshots").join("changes")
}

async fn read_back(store: &Store, session: &str) -> Vec<Value> {
    store.load_turn_change_records(session).await.iter().map(|r| Value::Object((**r).clone())).collect()
}

fn big(checkpoint: &str, patch_bytes: usize, tag: &str) -> Value {
    json!({"checkpointId": checkpoint, "kind": "git", "root": "/work/repo", "files": [{"path": "big.txt", "patch": format!("{tag}{}", "x".repeat(patch_bytes))}]})
}

/// Superseded bytes are not rewritten away until they outgrow the live ones (and a floor): the third upsert of one
/// turn's 600 KB finds 1.2 MB dead against 600 KB live and compacts the file to one line; the fourth appends again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn superseded_bytes_are_compacted_once_they_outgrow_the_live_ones() {
    let data = tempfile::tempdir().unwrap();
    let store = store_in(data.path());
    let lines = |_: ()| {
        let dir = changes_dir(data.path());
        let name = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).find(|n| n.ends_with(".jsonl")).unwrap();
        std::fs::read_to_string(dir.join(name)).unwrap().lines().count()
    };
    for (n, expected) in [(0, 1), (1, 2), (2, 1), (3, 2)] {
        store.upsert_turn_change_record("compact", big("cp", 600 * 1024, &n.to_string()).as_object().unwrap()).await.unwrap();
        assert_eq!(lines(()), expected, "after upsert {n}");
    }
    let records = read_back(&store, "compact").await;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["revision"], 4);
    assert!(records[0]["files"][0]["patch"].as_str().unwrap().starts_with('3'));
}

/// A session past its budget (32 KiB here, in place of 32 MiB) drops its oldest turns, in the line that stores the newest:
/// `evict` names them, and a reader of the file (the core after a restart, or Node) drops them too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upsert_over_the_budget_appends_its_evictions() {
    let data = tempfile::tempdir().unwrap();
    let store = store_in(data.path());
    store.set_change_budget(32 * 1024);
    for id in ["cp-1", "cp-2", "cp-3"] {
        store.upsert_turn_change_record("budget", big(id, 12 * 1024, id).as_object().unwrap()).await.unwrap();
    }
    let ids = |records: Vec<Value>| records.iter().map(|r| r["checkpointId"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(ids(read_back(&store, "budget").await), ["cp-2", "cp-3"]);
    let file = std::fs::read_dir(changes_dir(data.path())).unwrap().next().unwrap().unwrap().path();
    let text = std::fs::read_to_string(file).unwrap();
    assert_eq!(text.lines().count(), 3, "the third upsert is an appended line");
    assert!(text.lines().last().unwrap().ends_with("\"evict\":[\"cp-1\"]}"));
    assert_eq!(ids(read_back(&store_in(data.path()), "budget").await), ["cp-2", "cp-3"]);
}

/// View-only patches of `worktree` (shell-made) entries must drop before evicting an earlier
/// turn's replayable undo record, and an earlier shell-only turn must evict before an undoable one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_shell_diff_does_not_evict_an_earlier_turns_undo_record() {
    let data = tempfile::tempdir().unwrap();
    let store = store_in(data.path());
    store.set_change_budget(32 * 1024);

    // Turn 1: 20 KiB replayable tool undo record.
    store.upsert_turn_change_record("shell-budget", big("cp-undo", 20 * 1024, "u").as_object().unwrap()).await.unwrap();

    // Turn 2: 16 KiB view-only shell-made diff (would exceed the 32 KiB session budget if kept).
    let shell_turn = json!({
        "checkpointId": "cp-shell",
        "kind": "git",
        "root": "/work/repo",
        "files": [],
        "worktree": [{
            "path": "gen.txt",
            "status": "A",
            "additions": 1000,
            "deletions": 0,
            "revertable": false,
            "outsideTools": true,
            "reason": "changed during this turn, outside file tools",
            "patch": null,
            "viewPatch": "s".repeat(16 * 1024)
        }],
        "outside": []
    });
    store.upsert_turn_change_record("shell-budget", shell_turn.as_object().unwrap()).await.unwrap();

    let records = read_back(&store, "shell-budget").await;
    assert_eq!(ids_of(&records), ["cp-undo", "cp-shell"], "earlier undo record must survive large shell diff");
    assert_eq!(records[0]["files"][0]["patch"].as_str().map(str::len), Some(1 + 20 * 1024));
    assert_eq!(records[1]["worktree"][0]["patchOmitted"], json!(true));
    assert!(records[1]["worktree"][0].get("viewPatch").is_none());
    assert_eq!(records[1]["worktree"][0]["reason"], json!("changed during this turn, outside file tools"));

    // Also verify: if an earlier shell-only turn fit under the budget, a later undoable turn evicts
    // the shell-only turn before an even earlier undoable turn.
    let data2 = tempfile::tempdir().unwrap();
    let store2 = store_in(data2.path());
    store2.set_change_budget(32 * 1024);
    store2.upsert_turn_change_record("evict-order", big("cp-1-undo", 10 * 1024, "a").as_object().unwrap()).await.unwrap();
    let mid_shell = json!({
        "checkpointId": "cp-2-shell",
        "kind": "git",
        "root": "/work/repo",
        "files": [],
        "worktree": [{
            "path": "mid.txt",
            "status": "A",
            "additions": 500,
            "deletions": 0,
            "revertable": false,
            "outsideTools": true,
            "reason": "changed during this turn, outside file tools",
            "patch": null,
            "viewPatch": "m".repeat(15 * 1024)
        }],
        "outside": []
    });
    store2.upsert_turn_change_record("evict-order", mid_shell.as_object().unwrap()).await.unwrap();
    store2.upsert_turn_change_record("evict-order", big("cp-3-undo", 12 * 1024, "c").as_object().unwrap()).await.unwrap();
    assert_eq!(ids_of(&read_back(&store2, "evict-order").await), ["cp-1-undo", "cp-3-undo"], "view-only shell turn must evict before an earlier undoable turn");
}

fn turn(checkpoint: &str) -> Value {
    json!({"checkpointId": checkpoint, "kind": "git", "root": "/work/repo", "files": [{"path": "a.txt"}]})
}

fn store_with_faults(data: &Path) -> (Store, Arc<LaneDisk>) {
    let disk = Arc::new(LaneDisk::new(mixdog_rt::testing::tokens()));
    (Store::new(disk.clone(), data), disk)
}

fn ids_of(records: &[Value]) -> Vec<String> {
    records.iter().map(|r| r["checkpointId"].as_str().unwrap().to_owned()).collect()
}

/// An upsert whose line the file does not show whole (a write cut short that reported success) fails, and the bytes it left
/// are cut away: the file is what it was, a later upsert lands cleanly, and no read ever applies the half line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upsert_whose_line_the_file_does_not_show_whole_fails_and_leaves_nothing_of_it() {
    let data = tempfile::tempdir().unwrap();
    let (store, disk) = store_with_faults(data.path());
    let jsonl = || {
        let name = std::fs::read_dir(changes_dir(data.path()))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .find(|n| n.ends_with(".jsonl"))
            .unwrap();
        changes_dir(data.path()).join(name)
    };
    store.upsert_turn_change_record("short", turn("one").as_object().unwrap()).await.unwrap();
    let before = std::fs::read(jsonl()).unwrap();
    disk.faults.short_append.store(true, std::sync::atomic::Ordering::SeqCst);
    let error = store.upsert_turn_change_record("short", turn("two").as_object().unwrap()).await.unwrap_err();
    assert!(error.to_string().contains("not written whole"), "{error}");
    assert_eq!(std::fs::read(jsonl()).unwrap(), before, "the half line is cut away");
    assert_eq!(ids_of(&read_back(&store, "short").await), ["one"], "the upsert is not stored");
    disk.faults.short_append.store(false, std::sync::atomic::Ordering::SeqCst);
    store.upsert_turn_change_record("short", turn("three").as_object().unwrap()).await.unwrap();
    assert_eq!(ids_of(&read_back(&store_in(data.path()), "short").await), ["one", "three"]);
}

const CHILD_DATA: &str = "MIXDOG_REVIEW_CHANGES_CHILD_DATA";

/// The child of the two-process test: one upsert of `MIXDOG_REVIEW_CHANGES_CHILD_TURN` into the parent's data directory, waiting
/// for the session's lock at most `MIXDOG_REVIEW_CHANGES_CHILD_WAIT_MS` when given; its outcome is printed as `upsert-result`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changes_child() {
    let Ok(data) = std::env::var(CHILD_DATA) else { return };
    let (store, disk) = store_with_faults(Path::new(&data));
    if let Ok(ms) = std::env::var("MIXDOG_REVIEW_CHANGES_CHILD_WAIT_MS") {
        *disk.faults.lock_wait_cap.lock().unwrap() = Some(std::time::Duration::from_millis(ms.parse().unwrap()));
    }
    let session = std::env::var("MIXDOG_REVIEW_CHANGES_CHILD_SESSION").unwrap();
    let checkpoint = std::env::var("MIXDOG_REVIEW_CHANGES_CHILD_TURN").unwrap();
    let outcome = match store.upsert_turn_change_record(&session, turn(&checkpoint).as_object().unwrap()).await {
        Ok(_) => "stored".to_owned(),
        Err(error) => format!("refused {error}"),
    };
    println!("upsert-result {outcome}");
}

/// One upsert by another process over `data`: its `upsert-result`. The child is killed at the deadline.
fn upsert_in_another_process(data: &Path, session: &str, checkpoint: &str, wait_ms: Option<&str>) -> String {
    const DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "turn_review::store_tests::changes_child", "--nocapture", "--test-threads=1"])
        .env(CHILD_DATA, data)
        .env("MIXDOG_REVIEW_CHANGES_CHILD_SESSION", session)
        .env("MIXDOG_REVIEW_CHANGES_CHILD_TURN", checkpoint)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(ms) = wait_ms {
        command.env("MIXDOG_REVIEW_CHANGES_CHILD_WAIT_MS", ms);
    }
    let running = command.spawn().unwrap();
    let pid = running.id();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(running.wait_with_output());
    });
    let output = match waited.recv_timeout(DEADLINE) {
        Ok(output) => output.unwrap(),
        Err(_) => {
            let killed = std::process::Command::new(if cfg!(windows) { "taskkill" } else { "kill" })
                .args(if cfg!(windows) { vec!["/PID".to_owned(), pid.to_string(), "/T".into(), "/F".into()] } else { vec!["-9".to_owned(), pid.to_string()] })
                .output();
            panic!("timed out after {DEADLINE:?} awaiting the child test (pid {pid}, killed: {:?})", killed.map(|o| o.status));
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    // libtest prints the test's name and then, on the same line, what the test printed.
    stdout
        .lines()
        .find_map(|line| line.split_once("upsert-result ").map(|(_, result)| result.to_owned()))
        .unwrap_or_else(|| panic!("the child printed no upsert-result (status {:?}):\n{stdout}\n{}", output.status, String::from_utf8_lossy(&output.stderr)))
}

/// Two processes write one session's file under its lock and lose no record. This process stops inside its write, holding the lock, as a writer slow on its disk does; a real second process that tries the lock
/// then gives up and stores nothing (it would otherwise write at once, and this process's rewrite from what it read before would
/// take the record away); once this one is done, the same upsert of the second process lands beside the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_processes_writing_one_sessions_file_lose_no_record() {
    use std::sync::Mutex;
    use std::sync::mpsc::channel;

    let session = "shared";
    let data = tempfile::tempdir().unwrap();
    store_in(data.path()).upsert_turn_change_record(session, turn("earlier").as_object().unwrap()).await.unwrap();
    let old = vec!["earlier".to_owned()];

    let (store, disk) = store_with_faults(data.path());
    let (inside, entered) = channel::<()>();
    let (go, released) = channel::<()>();
    let (inside, released) = (Mutex::new(inside), Mutex::new(released));
    *disk.faults.before_write.lock().unwrap() = Some(Arc::new(move || {
        inside.lock().unwrap().send(()).unwrap();
        released.lock().unwrap().recv().unwrap();
    }));
    let store = Arc::new(store);
    let first = tokio::spawn({
        let (store, session) = (store.clone(), session.to_owned());
        async move { store.upsert_turn_change_record(&session, turn("from-parent").as_object().unwrap()).await }
    });
    entered.recv_timeout(std::time::Duration::from_secs(60)).expect("this process's write stopped inside the lock");

    let refused = upsert_in_another_process(data.path(), session, "from-child", Some("300"));
    assert!(refused.starts_with("refused") && refused.contains("timeout"), "the other process took the lock this one holds: {refused}");

    go.send(()).unwrap();
    first.await.unwrap().unwrap();
    assert_eq!(upsert_in_another_process(data.path(), session, "from-child", None), "stored");
    let mut want: Vec<String> = old.into_iter().chain(["from-parent".to_owned(), "from-child".to_owned()]).collect();
    want.sort();
    let mut got = ids_of(&read_back(&store_in(data.path()), session).await);
    got.sort();
    assert_eq!(got, want);
}

fn jsonl_of(data: &Path) -> PathBuf {
    let name =
        std::fs::read_dir(changes_dir(data)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).find(|n| n.ends_with(".jsonl")).unwrap();
    changes_dir(data).join(name)
}

/// An upsert appends its one line and never rewrites the file; a fresh store reads what the last one wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upsert_appends_a_line_and_a_new_store_reads_what_the_last_one_wrote() {
    let data = tempfile::tempdir().unwrap();
    let store = store_in(data.path());
    store.upsert_turn_change_record("s", turn("cp-1").as_object().unwrap()).await.unwrap();
    let first = std::fs::read_to_string(jsonl_of(data.path())).unwrap();
    store.upsert_turn_change_record("s", turn("cp-2").as_object().unwrap()).await.unwrap();
    let second = std::fs::read_to_string(jsonl_of(data.path())).unwrap();
    assert_eq!(second.lines().count(), 2);
    assert!(second.starts_with(&first), "the first line is untouched");
    assert_eq!(store.count_turn_change_records("s").await, 2);
    assert_eq!(ids_of(&read_back(&store_in(data.path()), "s").await), ["cp-1", "cp-2"]);
}

/// The previous format's `.json` is read as it is, and the first write moves it into the `.jsonl` and removes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_previous_format_file_is_read_and_migrated_by_the_first_write() {
    let data = tempfile::tempdir().unwrap();
    let probe = tempfile::tempdir().unwrap();
    let writer = store_in(probe.path());
    writer.upsert_turn_change_record("s", turn("old-1").as_object().unwrap()).await.unwrap();
    writer.upsert_turn_change_record("s", turn("old-2").as_object().unwrap()).await.unwrap();
    let document = writer.changes_document("s").await.unwrap();
    let hash = jsonl_of(probe.path()).file_stem().unwrap().to_string_lossy().into_owned();

    std::fs::create_dir_all(changes_dir(data.path())).unwrap();
    let legacy = changes_dir(data.path()).join(format!("{hash}.json"));
    std::fs::write(&legacy, document).unwrap();
    let store = store_in(data.path());
    assert_eq!(ids_of(&read_back(&store, "s").await), ["old-1", "old-2"]);
    assert_eq!(store.count_turn_change_records("s").await, 2);

    store.upsert_turn_change_record("s", turn("new").as_object().unwrap()).await.unwrap();
    assert!(!legacy.exists(), "the previous format's file is gone");
    assert_eq!(ids_of(&read_back(&store_in(data.path()), "s").await), ["old-1", "old-2", "new"]);
}

/// A line that does not parse (damage in the middle, a torn tail) is skipped; every other turn is still read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_damaged_line_is_skipped_and_the_next_upsert_lands_after_it() {
    let data = tempfile::tempdir().unwrap();
    let store = store_in(data.path());
    store.upsert_turn_change_record("s", turn("cp-1").as_object().unwrap()).await.unwrap();
    store.upsert_turn_change_record("s", turn("cp-2").as_object().unwrap()).await.unwrap();
    let file = jsonl_of(data.path());
    let mut lines: Vec<String> = std::fs::read_to_string(&file).unwrap().lines().map(str::to_owned).collect();
    lines.insert(1, "{\"put\":{\"checkpointId\":\"cp-9\",\"fil".to_owned());
    std::fs::write(&file, format!("{}\n{{\"put\":", lines.join("\n"))).unwrap();

    let reader = store_in(data.path());
    assert_eq!(ids_of(&read_back(&reader, "s").await), ["cp-1", "cp-2"]);
    reader.upsert_turn_change_record("s", turn("cp-after").as_object().unwrap()).await.unwrap();
    assert_eq!(ids_of(&read_back(&reader, "s").await), ["cp-1", "cp-2", "cp-after"]);
}

/// An evicted no-edit checkpoint is remembered across append, compaction, and restart, while
/// evicted edit/view-only records are not, and re-upserting the checkpoint with edits clears it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn evicted_no_edit_checkpoint_survives_compaction_and_clears_on_reupsert() {
    let data = tempfile::tempdir().unwrap();
    let store = store_in(data.path());
    // An eighth of the 32 MiB budget and of each turn: a superseded turn still passes the 1 MiB compaction floor.
    store.set_change_budget(4 * 1024 * 1024);

    store.upsert_turn_change_record("s", big("cp-edit-1", 2176 * 1024, "a").as_object().unwrap()).await.unwrap();
    let chat = json!({"checkpointId": "cp-chat", "kind": "git", "root": "/work/repo", "files": [], "outside": []});
    store.upsert_turn_change_record("s", chat.as_object().unwrap()).await.unwrap();
    let shell = json!({
        "checkpointId": "cp-shell",
        "kind": "git",
        "root": "/work/repo",
        "files": [],
        "worktree": [{"path": "gen.txt", "status": "A", "revertable": false, "outsideTools": true, "patch": null}],
        "outside": []
    });
    store.upsert_turn_change_record("s", shell.as_object().unwrap()).await.unwrap();

    // Cross the 4 MiB budget so cp-chat, cp-shell, and cp-edit-1 are evicted.
    store.upsert_turn_change_record("s", big("cp-edit-2", 2 * 1024 * 1024, "b").as_object().unwrap()).await.unwrap();
    assert!(store.load_turn_change_record("s", "cp-chat").await.is_none());
    assert!(store.is_evicted_no_edit_checkpoint("s", "cp-chat").await);
    assert!(!store.is_evicted_no_edit_checkpoint("s", "cp-shell").await);
    assert!(!store.is_evicted_no_edit_checkpoint("s", "cp-edit-1").await);
    assert!(!store.is_evicted_no_edit_checkpoint("s", "cp-unknown").await);

    // Force compaction (`dead > live / 2`) so `whole_file` rewrites the jsonl.
    store.upsert_turn_change_record("s", big("cp-edit-2", 2 * 1024 * 1024, "c").as_object().unwrap()).await.unwrap();
    let fresh = store_in(data.path());
    fresh.set_change_budget(4 * 1024 * 1024);
    assert!(fresh.is_evicted_no_edit_checkpoint("s", "cp-chat").await, "evictedNoEdits must survive compaction and reload");
    assert!(!fresh.is_evicted_no_edit_checkpoint("s", "cp-shell").await);
    assert!(!fresh.is_evicted_no_edit_checkpoint("s", "cp-edit-1").await);

    // Re-upserting `cp-chat` with an actual edit clears its no-edit marker; if evicted again it stays false.
    fresh.upsert_turn_change_record("s", big("cp-chat", 2176 * 1024, "d").as_object().unwrap()).await.unwrap();
    assert!(!fresh.is_evicted_no_edit_checkpoint("s", "cp-chat").await);
    fresh.upsert_turn_change_record("s", big("cp-edit-3", 2176 * 1024, "e").as_object().unwrap()).await.unwrap();
    assert!(fresh.load_turn_change_record("s", "cp-chat").await.is_none());
    assert!(!store_in(data.path()).is_evicted_no_edit_checkpoint("s", "cp-chat").await);
}

/// Two active sessions each larger than the index cache's 4 MiB bound stay indexed simultaneously without evicting each
/// other, keep resident index memory tiny regardless of on-disk patch bytes, and return exact payloads when alternating
/// reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_large_sessions_do_not_thrash_and_keep_resident_index_memory_small() {
    let data = tempfile::tempdir().unwrap();
    let writer = store_in(data.path());

    // Two sessions each > 4.5 MiB on disk (> 9 MiB combined), with both large and small turns.
    for (sess, tag) in [("sess-a", "A"), ("sess-b", "B")] {
        writer.upsert_turn_change_record(sess, big("cp-large-1", 2560 * 1024, tag).as_object().unwrap()).await.unwrap();
        writer.upsert_turn_change_record(sess, big("cp-large-2", 2 * 1024 * 1024, tag).as_object().unwrap()).await.unwrap();
        writer.upsert_turn_change_record(sess, turn("cp-small").as_object().unwrap()).await.unwrap();
    }

    let reader = store_in(data.path());
    for _ in 0..3 {
        assert_eq!(reader.count_turn_change_records("sess-a").await, 3);
        let a_small = reader.load_turn_change_record("sess-a", "cp-small").await.expect("sess-a cp-small");
        assert_eq!(a_small["checkpointId"], "cp-small");
        let a_large = reader.load_turn_change_record("sess-a", "cp-large-1").await.expect("sess-a cp-large-1");
        assert!(a_large["files"][0]["patch"].as_str().unwrap().starts_with('A'));
        assert!(reader.load_turn_change_record("sess-a", "missing").await.is_none());

        assert_eq!(reader.count_turn_change_records("sess-b").await, 3);
        let b_small = reader.load_turn_change_record("sess-b", "cp-small").await.expect("sess-b cp-small");
        assert_eq!(b_small["checkpointId"], "cp-small");
        let b_large = reader.load_turn_change_record("sess-b", "cp-large-2").await.expect("sess-b cp-large-2");
        assert!(b_large["files"][0]["patch"].as_str().unwrap().starts_with('B'));
    }

    let (sessions, resident_bytes) = reader.cached_index_stats();
    assert_eq!(sessions, 2, "both large sessions must stay cached without evicting each other");
    assert!(resident_bytes < 64 * 1024, "index memory must not grow with 9+ MiB on-disk patches, got {resident_bytes} bytes");
}

/// External appends, rewrites/compactions, same-size same-mtime overwrites, deletions, and
/// legacy-to-jsonl transitions must never return stale or misaligned records from a warmed store.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_mutations_never_return_stale_or_wrong_reads() {
    let data = tempfile::tempdir().unwrap();
    let store = store_in(data.path());
    let writer = store_in(data.path());

    writer.upsert_turn_change_record("s", big("cp-1", 4096, "v1-").as_object().unwrap()).await.unwrap();
    writer.upsert_turn_change_record("s", big("cp-2", 4096, "v1-").as_object().unwrap()).await.unwrap();
    assert_eq!(store.count_turn_change_records("s").await, 2);
    assert!(store.load_turn_change_record("s", "cp-1").await.unwrap()["files"][0]["patch"].as_str().unwrap().starts_with("v1-"));

    // 1. External append (triggers a full rescan): adds cp-3 and supersedes cp-1.
    writer.upsert_turn_change_record("s", big("cp-3", 2048, "v1-").as_object().unwrap()).await.unwrap();
    writer.upsert_turn_change_record("s", big("cp-1", 4096, "v2-").as_object().unwrap()).await.unwrap();
    assert_eq!(store.count_turn_change_records("s").await, 3);
    assert!(store.load_turn_change_record("s", "cp-1").await.unwrap()["files"][0]["patch"].as_str().unwrap().starts_with("v2-"));
    assert!(store.load_turn_change_record("s", "cp-3").await.unwrap()["files"][0]["patch"].as_str().unwrap().starts_with("v1-"));

    // 2. External full rewrite/compaction shrinking the file and dropping cp-1 and cp-3.
    let file = jsonl_of(data.path());
    let rewritten = json!({
        "version": 1,
        "sessionId": "s",
        "records": [{
            "checkpointId": "cp-2",
            "kind": "git",
            "root": "/work/repo",
            "createdAt": 100,
            "files": [{"path": "a.txt", "patch": "rewritten-body"}]
        }]
    });
    std::fs::write(&file, mixdog_js::json_stringify(&rewritten)).unwrap();
    assert_eq!(store.count_turn_change_records("s").await, 1);
    assert!(store.load_turn_change_record("s", "cp-1").await.is_none());
    assert_eq!(store.load_turn_change_record("s", "cp-2").await.unwrap()["files"][0]["patch"], "rewritten-body");

    // 3. Same-size overwrite with identical preserved mtime: checkpointId verification catches
    // the mismatch instead of returning cp-9's record when cp-2 is requested.
    let orig_bytes = std::fs::read(&file).unwrap();
    let orig_mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
    let swapped = String::from_utf8(orig_bytes).unwrap().replacen("\"cp-2\"", "\"cp-9\"", 1);
    {
        let mut f = std::fs::OpenOptions::new().write(true).truncate(true).open(&file).unwrap();
        use std::io::Write;
        f.write_all(swapped.as_bytes()).unwrap();
        let _ = f.set_modified(orig_mtime);
    }
    assert!(store.load_turn_change_record("s", "cp-2").await.is_none(), "must never return cp-9 when cp-2 was asked");
    assert_eq!(store.load_turn_change_record("s", "cp-9").await.unwrap()["checkpointId"], "cp-9");

    // 4. External deletion clears cached index.
    std::fs::remove_file(&file).unwrap();
    assert_eq!(store.count_turn_change_records("s").await, 0);
    assert!(store.load_turn_change_record("s", "cp-9").await.is_none());

    // 5. Legacy `.json` -> `.jsonl` transition is picked up immediately.
    let hash = file.file_stem().unwrap().to_string_lossy().into_owned();
    let legacy = changes_dir(data.path()).join(format!("{hash}.json"));
    let legacy_doc = json!({
        "version": 1,
        "sessionId": "s",
        "records": [{"checkpointId": "legacy-1", "kind": "git", "root": "/work/repo", "files": []}]
    });
    std::fs::write(&legacy, mixdog_js::json_stringify(&legacy_doc)).unwrap();
    assert_eq!(store.count_turn_change_records("s").await, 1);
    assert_eq!(store.load_turn_change_record("s", "legacy-1").await.unwrap()["checkpointId"], "legacy-1");

    let jsonl_doc = json!({
        "version": 1,
        "sessionId": "s",
        "records": [{"checkpointId": "jsonl-1", "kind": "git", "root": "/work/repo", "files": []}]
    });
    std::fs::write(&file, mixdog_js::json_stringify(&jsonl_doc)).unwrap();
    assert!(store.load_turn_change_record("s", "legacy-1").await.is_none());
    assert_eq!(store.load_turn_change_record("s", "jsonl-1").await.unwrap()["checkpointId"], "jsonl-1");
}

/// Streaming byte-offset scanning matches full JSON parsing on escaped/UTF-8/surrogate strings,
/// reordered keys, duplicate checkpoint updates with equal `createdAt` tie-breaking, and damaged
/// delta lines; subsequent writes and compactions stay readable by standard JSON parsers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scanner_matches_full_parse_on_utf8_reordered_keys_and_damaged_lines() {
    let data = tempfile::tempdir().unwrap();
    let dir = changes_dir(data.path());
    std::fs::create_dir_all(&dir).unwrap();

    // Create session file via a throwaway probe to obtain its exact hash filename.
    let probe = tempfile::tempdir().unwrap();
    store_in(probe.path()).upsert_turn_change_record("edge-sess", turn("seed").as_object().unwrap()).await.unwrap();
    let hash = jsonl_of(probe.path()).file_stem().unwrap().to_string_lossy().into_owned();
    let path = dir.join(format!("{hash}.jsonl"));

    // Base line with reordered keys ("evictedNoEdits" and "records" before "version"/"sessionId"),
    // multibyte UTF-8, escaped quotes/backslashes, and a JSON surrogate pair (\uD83D\uDE80 = 🚀).
    let base = concat!(
        r#"{"evictedNoEdits":["ev-old"],"records":["#,
        r#"{"checkpointId":"cp-1","createdAt":500,"kind":"git","root":"/work","files":[{"path":"한글/a.txt","patch":"quote\"slash\\rocket\uD83D\uDE80한글"}]},"#,
        r#"{"checkpointId":"cp-2","createdAt":500,"kind":"git","root":"/work","files":[{"path":"b.txt","patch":"second"}]}"#,
        r#"],"sessionId":"edge-sess","version":1}"#
    );
    // Delta 1: valid with "evict" before "put"; updates cp-1 in place (IndexMap slot stays before cp-2!).
    let delta_update_cp1 = r#"{"evict":[],"put":{"checkpointId":"cp-1","createdAt":500,"kind":"git","root":"/work","files":[{"path":"한글/a.txt","patch":"updated-cp1-\u0041\uD83D\uDE80"}]}}"#;
    // Delta 2: damaged lone high surrogate (must be skipped, matching serde_json).
    let delta_bad_surrogate = r#"{"put":{"checkpointId":"cp-bad-1","files":[{"patch":"\uD800"}]},"evict":[]}"#;
    // Delta 3: missing "evict" key (must be skipped).
    let delta_missing_evict = r#"{"put":{"checkpointId":"cp-bad-2","files":[]}}"#;
    // Delta 4: trailing garbage after closing brace (must be skipped).
    let delta_trailing_garbage = r#"{"put":{"checkpointId":"cp-bad-3","files":[]},"evict":[]}garbage"#;
    // Delta 5: valid new checkpoint with earlier createdAt so sorting moves it before cp-1 and cp-2.
    let delta_early = r#"{"put":{"checkpointId":"cp-0","createdAt":100,"kind":"git","root":"/work","files":[{"path":"z.txt","patch":"early"}]},"evict":[]}"#;

    let content = [base, delta_update_cp1, delta_bad_surrogate, delta_missing_evict, delta_trailing_garbage, delta_early].join("\n");
    std::fs::write(&path, &content).unwrap();

    let store = store_in(data.path());
    assert_eq!(store.count_turn_change_records("edge-sess").await, 3);
    assert!(store.is_evicted_no_edit_checkpoint("edge-sess", "ev-old").await);
    assert!(store.load_turn_change_record("edge-sess", "cp-bad-1").await.is_none());
    assert!(store.load_turn_change_record("edge-sess", "cp-bad-2").await.is_none());
    assert!(store.load_turn_change_record("edge-sess", "cp-bad-3").await.is_none());

    let cp1 = store.load_turn_change_record("edge-sess", "cp-1").await.expect("cp-1");
    assert_eq!(cp1["files"][0]["patch"], "updated-cp1-A🚀");

    // Sorting by createdAt must put cp-0 (100) first, and preserve file order cp-1 then cp-2 for the 500 tie.
    let all = read_back(&store, "edge-sess").await;
    assert_eq!(ids_of(&all), ["cp-0", "cp-1", "cp-2"]);

    // Verify bidirectional format compatibility: compact via large superseded upserts and verify
    // every line on disk parses cleanly as v1 JSON identical to the previous build's format.
    for tag in ["r1-", "r2-", "r3-"] {
        store.upsert_turn_change_record("edge-sess", big("cp-compact", 600 * 1024, tag).as_object().unwrap()).await.unwrap();
    }
    let raw_on_disk = std::fs::read_to_string(&path).unwrap();
    assert_eq!(raw_on_disk.lines().count(), 1, "compacted file must be one valid v1 base line");
    let parsed_base: Value = serde_json::from_str(&raw_on_disk).expect("previous build must parse compacted line 0");
    assert_eq!(parsed_base["version"], 1);
    assert_eq!(parsed_base["sessionId"], "edge-sess");
    assert_eq!(parsed_base["evictedNoEdits"], json!(["ev-old"]));
    let disk_ids: Vec<&str> = parsed_base["records"].as_array().unwrap().iter().map(|r| r["checkpointId"].as_str().unwrap()).collect();
    assert_eq!(disk_ids, ["cp-1", "cp-2", "cp-0", "cp-compact"]);
    assert_eq!(store_in(data.path()).load_turn_change_record("edge-sess", "cp-1").await.unwrap()["files"][0]["patch"], "updated-cp1-A🚀");
}

/// Helper: compare a store's indexed reads (`count_turn_change_records`,
/// `latest_turn_change_checkpoint_id`, `session_recovery_blob_bytes`,
/// `stream_turn_change_records_where`, `load_turn_change_records`, per-checkpoint
/// `load_turn_change_record`, and `is_evicted_no_edit_checkpoint`) byte-for-byte against
/// `Store::full_parse_reference`.
async fn assert_matches_full_parse(data: &std::path::Path, file: &std::path::Path, session_id: &str) {
    let raw = std::fs::read(file).unwrap();
    let expected = Store::full_parse_reference(&raw, session_id).ok().flatten();
    let store = store_in(data);
    match expected {
        None => {
            assert_eq!(store.count_turn_change_records(session_id).await, 0);
            assert!(store.latest_turn_change_checkpoint_id(session_id).await.is_none());
            assert_eq!(store.session_recovery_blob_bytes(session_id).await, 0);
            assert!(store.load_turn_change_records(session_id).await.is_empty());
        }
        Some((exp_records, exp_evicted, _, _)) => {
            assert_eq!(store.count_turn_change_records(session_id).await, exp_records.len());
            let exp_latest = exp_records.last().and_then(|r| r.get("checkpointId").and_then(Value::as_str)).map(str::to_owned);
            assert_eq!(store.latest_turn_change_checkpoint_id(session_id).await, exp_latest);

            let mut exp_blobs = std::collections::HashMap::<String, u64>::new();
            for rec in &exp_records {
                if let Some(tr) = crate::turn_review::recovery::record_turn_recovery(rec) {
                    for p in &tr.paths {
                        if let mixdog_core_api::turn_review::RecoveryPathState::Present { sha256, size, blob_stored: true, .. } = &p.start
                            && !sha256.is_empty()
                        {
                            exp_blobs.entry(sha256.clone()).or_insert(*size);
                        }
                        if let Some(ref rb) = p.reapply_blob
                            && !rb.sha256.is_empty()
                        {
                            exp_blobs.entry(rb.sha256.clone()).or_insert(rb.size);
                        }
                    }
                }
            }
            let exp_blob_bytes = exp_blobs.values().copied().fold(0u64, u64::saturating_add);
            assert_eq!(store.session_recovery_blob_bytes(session_id).await, exp_blob_bytes);

            let streamed_ids: Vec<String> = store
                .stream_turn_change_records_where(
                    session_id,
                    Vec::new,
                    |_| true,
                    |acc, r| {
                        if let Some(id) = r.get("checkpointId").and_then(Value::as_str) {
                            acc.push(id.to_owned());
                        }
                    },
                )
                .await;
            let exp_ids: Vec<String> = exp_records.iter().map(|r| r["checkpointId"].as_str().unwrap().to_owned()).collect();
            assert_eq!(streamed_ids, exp_ids);

            let got_all = store.load_turn_change_records(session_id).await;
            assert_eq!(got_all.len(), exp_records.len());
            for (got, exp) in got_all.iter().zip(exp_records.iter()) {
                assert_eq!(mixdog_js::json_stringify(&Value::Object((**got).clone())), mixdog_js::json_stringify(&Value::Object(exp.clone())));
                let cp_id = exp["checkpointId"].as_str().unwrap();
                let one = store.load_turn_change_record(session_id, cp_id).await.expect("per-record lookup must find live checkpoint");
                assert_eq!(mixdog_js::json_stringify(&Value::Object(one)), mixdog_js::json_stringify(&Value::Object(exp.clone())));
            }
            for gone in &exp_evicted {
                assert!(store.is_evicted_no_edit_checkpoint(session_id, gone).await, "missing evictedNoEdits {gone}");
            }
        }
    }
}

async fn session_jsonl_path(data: &std::path::Path, session_id: &str) -> PathBuf {
    let probe = tempfile::tempdir().unwrap();
    store_in(probe.path()).upsert_turn_change_record(session_id, turn("seed").as_object().unwrap()).await.unwrap();
    let hash = jsonl_of(probe.path()).file_stem().unwrap().to_string_lossy().into_owned();
    let dir = changes_dir(data);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(format!("{hash}.jsonl"))
}

/// Counterexample 1: torn lines — torn after `"put"`, after a number, after a comma, after `\`,
/// after a partial `\u` escape, or after a UTF-8 lead byte — must never swallow the following
/// valid line, on both small (<= 64 KiB) and large (> 64 KiB) lines.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn counterexample_torn_line_never_swallows_next_valid_line() {
    let data = tempfile::tempdir().unwrap();
    let path = session_jsonl_path(data.path(), "s-torn").await;
    let big_pad = "P".repeat(80 * 1024);

    let mut raw: Vec<u8> = Vec::new();
    let push_line = |buf: &mut Vec<u8>, bytes: &[u8]| {
        if !buf.is_empty() {
            buf.push(b'\n');
        }
        buf.extend_from_slice(bytes);
    };

    push_line(&mut raw, br#"{"version":1,"sessionId":"s-torn","records":[{"checkpointId":"cp-0","createdAt":1,"kind":"git","root":"/w","files":[]}]}"#);

    // Small torn lines at every boundary + immediately following valid line.
    let small_tears: &[(&[u8], &str, u64)] = &[
        (br#"{"put""#, "cp-after-key", 2),
        (br#"{"put":{"checkpointId":"t-num","createdAt":123"#, "cp-after-num", 3),
        (br#"{"put":{"checkpointId":"t-comma","createdAt":1,"#, "cp-after-comma", 4),
        (br#"{"put":{"checkpointId":"t-bs","files":[{"patch":"abc\"#, "cp-after-backslash", 5),
        (br#"{"put":{"checkpointId":"t-u","files":[{"patch":"abc\u00"#, "cp-after-partial-u", 6),
        (b"{\"put\":{\"checkpointId\":\"t-utf8\",\"files\":[{\"patch\":\"abc\xE2", "cp-after-utf8-lead", 7),
    ];
    for (torn, good_id, ts) in small_tears {
        push_line(&mut raw, torn);
        let good = format!(
            r#"{{"put":{{"checkpointId":"{good_id}","createdAt":{ts},"kind":"git","root":"/w","files":[{{"path":"a.txt","patch":"ok-{ts}"}}]}},"evict":[]}}"#
        );
        push_line(&mut raw, good.as_bytes());
    }

    // Large (> 64 KiB) torn lines at every boundary + immediately following large valid line.
    let large_tears: Vec<(Vec<u8>, &str, u64)> = vec![
        (format!(r#"{{"put":{{"checkpointId":"lt-key","pad":"{big_pad}""#).into_bytes(), "cp-large-after-key", 12),
        (format!(r#"{{"put":{{"checkpointId":"lt-num","pad":"{big_pad}","createdAt":456"#).into_bytes(), "cp-large-after-num", 13),
        (format!(r#"{{"put":{{"checkpointId":"lt-comma","pad":"{big_pad}","createdAt":1,"#).into_bytes(), "cp-large-after-comma", 14),
        (format!(r#"{{"put":{{"checkpointId":"lt-bs","files":[{{"patch":"{big_pad}\"#).into_bytes(), "cp-large-after-backslash", 15),
        (format!(r#"{{"put":{{"checkpointId":"lt-u","files":[{{"patch":"{big_pad}\u00"#).into_bytes(), "cp-large-after-partial-u", 16),
        (
            {
                let mut v = format!(r#"{{"put":{{"checkpointId":"lt-utf8","files":[{{"patch":"{big_pad}"#).into_bytes();
                v.push(0xE2);
                v
            },
            "cp-large-after-utf8-lead",
            17,
        ),
    ];
    for (torn, good_id, ts) in &large_tears {
        push_line(&mut raw, torn);
        let good = format!(
            r#"{{"put":{{"checkpointId":"{good_id}","createdAt":{ts},"kind":"git","root":"/w","files":[{{"path":"b.txt","patch":"{big_pad}"}}]}},"evict":[]}}"#
        );
        push_line(&mut raw, good.as_bytes());
    }

    std::fs::write(&path, &raw).unwrap();
    assert_matches_full_parse(data.path(), &path, "s-torn").await;
    let store = store_in(data.path());
    assert_eq!(
        ids_of(&read_back(&store, "s-torn").await),
        [
            "cp-0",
            "cp-after-key",
            "cp-after-num",
            "cp-after-comma",
            "cp-after-backslash",
            "cp-after-partial-u",
            "cp-after-utf8-lead",
            "cp-large-after-key",
            "cp-large-after-num",
            "cp-large-after-comma",
            "cp-large-after-backslash",
            "cp-large-after-partial-u",
            "cp-large-after-utf8-lead",
        ]
    );
}

/// Counterexample 2: `{"put":{"checkpointId":"bad","x":1e400},"evict":["A"]}` (and `1e400` in
/// `evict`) must reject the delta line and keep `A`, while `1e400` in an unused sibling field
/// still accepts the delta line, matching HEAD on both small and > 64 KiB streaming lines.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn counterexample_delta_out_of_range_number_rejects_line_and_keeps_evict_target() {
    let data = tempfile::tempdir().unwrap();
    let path = session_jsonl_path(data.path(), "s-delta-1e400").await;
    let big_pad = "X".repeat(80 * 1024);
    let base = r#"{"version":1,"sessionId":"s-delta-1e400","records":[{"checkpointId":"A","createdAt":1,"kind":"git","root":"/w","files":[]},{"checkpointId":"B","createdAt":2,"kind":"git","root":"/w","files":[]},{"checkpointId":"C","createdAt":3,"kind":"git","root":"/w","files":[]}]}"#;
    // Small delta with 1e400 in put -> rejected, A stays.
    let bad_put_small = r#"{"put":{"checkpointId":"bad-small","x":1e400},"evict":["A"]}"#;
    // Large (> 64 KiB) delta with 1e400 in put -> rejected, A stays.
    let bad_put_large = format!(r#"{{"put":{{"checkpointId":"bad-large","files":[{{"path":"f","patch":"{big_pad}"}}],"x":1e400}},"evict":["A"]}}"#);
    // Large delta with 1e400 in evict -> rejected, B stays.
    let bad_evict_large = format!(r#"{{"put":{{"checkpointId":"bad-ev","files":[{{"path":"f","patch":"{big_pad}"}}]}},"evict":["B",1e400]}}"#);
    // Large delta with 1e400 in unused sibling key -> accepted (HEAD parses delta as RawValue map), C evicted.
    let ok_extra_large =
        format!(r#"{{"put":{{"checkpointId":"ok-extra","createdAt":4,"files":[{{"path":"f","patch":"{big_pad}"}}]}},"evict":["C"],"extra":1e400}}"#);

    std::fs::write(&path, [base, bad_put_small, &bad_put_large, &bad_evict_large, &ok_extra_large].join("\n")).unwrap();
    assert_matches_full_parse(data.path(), &path, "s-delta-1e400").await;
    let store = store_in(data.path());
    assert_eq!(ids_of(&read_back(&store, "s-delta-1e400").await), ["A", "B", "ok-extra"]);
}

/// Counterexample 3: a base record with `"recovery":1e400` skips ONLY that record (never rejecting
/// the whole base line), and a subsequent upsert preserves all surviving base records.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn counterexample_base_record_with_out_of_range_recovery_skips_only_that_record() {
    for (sess, pad_len) in [("s-base-small", 16usize), ("s-base-large", 80 * 1024usize)] {
        let data = tempfile::tempdir().unwrap();
        let path = session_jsonl_path(data.path(), sess).await;
        let pad = "G".repeat(pad_len);
        let base = format!(
            r#"{{"version":1,"sessionId":"{sess}","records":[{{"checkpointId":"good-1","createdAt":1,"kind":"git","root":"/w","files":[{{"path":"a.txt","patch":"{pad}"}}]}},{{"checkpointId":"bad-rec","createdAt":2,"recovery":1e400}},{{"checkpointId":"bad-rec-padded","createdAt":2,"files":[{{"path":"b.txt","patch":"{pad}"}}],"recovery":1e400}},{{"checkpointId":"good-2","createdAt":3,"kind":"git","root":"/w","files":[]}}]}}"#
        );
        std::fs::write(&path, &base).unwrap();
        assert_matches_full_parse(data.path(), &path, sess).await;

        let store = store_in(data.path());
        assert_eq!(ids_of(&read_back(&store, sess).await), ["good-1", "good-2"]);

        // Subsequent upsert must NOT wipe `good-1` / `good-2` (compaction/append preserves them).
        store.upsert_turn_change_record(sess, turn("after-upsert").as_object().unwrap()).await.unwrap();
        assert_matches_full_parse(data.path(), &path, sess).await;
        assert_eq!(ids_of(&read_back(&store_in(data.path()), sess).await), ["good-1", "good-2", "after-upsert"]);
    }
}

/// Counterexample 4: byte accounting uses raw JSON bytes, never a declared blob size inside
/// `recovery` — two records declaring `u64::MAX` recovery blob size must neither overflow/panic
/// nor trigger spurious eviction on the next upsert.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn counterexample_declared_u64_max_blob_size_never_overflows_or_inflates_accounting() {
    for (sess, pad_len) in [("s-u64-small", 16usize), ("s-u64-large", 80 * 1024usize)] {
        let data = tempfile::tempdir().unwrap();
        let path = session_jsonl_path(data.path(), sess).await;
        let pad = "U".repeat(pad_len);
        let mk_rec = |cp: &str, ts: u64| {
            format!(
                r#"{{"checkpointId":"{cp}","createdAt":{ts},"kind":"git","root":"/w","files":[{{"path":"f.txt","patch":"{pad}"}}],"recovery":{{"root":"/w","kind":"git","paths":[{{"relPath":"f.txt","state":"applied","start":{{"kind":"present","sha256":"{cp}-sha","size":18446744073709551615,"mode":420,"blob_stored":true}},"end":{{"kind":"absent"}}}}]}}}}"#
            )
        };
        let base = format!(r#"{{"version":1,"sessionId":"{sess}","records":[{},{}]}}"#, mk_rec("cp-u1", 1), mk_rec("cp-u2", 2));
        std::fs::write(&path, &base).unwrap();
        assert_matches_full_parse(data.path(), &path, sess).await;

        let store = store_in(data.path());
        store.upsert_turn_change_record(sess, turn("cp-u3").as_object().unwrap()).await.unwrap();
        assert_matches_full_parse(data.path(), &path, sess).await;
        assert_eq!(ids_of(&read_back(&store_in(data.path()), sess).await), ["cp-u1", "cp-u2", "cp-u3"]);
    }
}

/// Counterexample 5: an unattributed longer file whose first and last 256 bytes are identical to
/// the previous generation must still trigger a full rescan rather than speculative tail indexing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn counterexample_longer_file_with_matching_edges_rescans_in_full() {
    let data = tempfile::tempdir().unwrap();
    let path = session_jsonl_path(data.path(), "s-edges").await;
    let edge_pad = "E".repeat(400);
    let make_doc = |mid_patch: &str| {
        format!(
            r#"{{"version":1,"sessionId":"s-edges","records":[{{"checkpointId":"cp-head","createdAt":1,"files":[{{"path":"h.txt","patch":"{edge_pad}"}}]}},{{"checkpointId":"cp-mid","createdAt":2,"files":[{{"path":"m.txt","patch":"{mid_patch}"}}]}},{{"checkpointId":"cp-tail","createdAt":3,"files":[{{"path":"t.txt","patch":"{edge_pad}"}}]}}]}}"#
        )
    };
    std::fs::write(&path, make_doc("original-middle")).unwrap();

    let store = store_in(data.path());
    assert_eq!(store.load_turn_change_record("s-edges", "cp-mid").await.unwrap()["files"][0]["patch"], "original-middle");

    // Rewrite with strictly larger size AND identical first 256 bytes AND identical last 256 bytes.
    std::fs::write(&path, make_doc("mutated-middle-that-makes-the-file-strictly-longer")).unwrap();
    assert_matches_full_parse(data.path(), &path, "s-edges").await;
    assert_eq!(store.load_turn_change_record("s-edges", "cp-mid").await.unwrap()["files"][0]["patch"], "mutated-middle-that-makes-the-file-strictly-longer");
}

/// Counterexample 6: a cold scan that races with a file append must NOT publish the pre-scan
/// index under the pre-scan identity; it must re-validate after scanning and retry coherently.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn counterexample_cold_scan_revalidates_identity_before_publishing() {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    let data = tempfile::tempdir().unwrap();
    let writer = store_in(data.path());
    writer.upsert_turn_change_record("s-cold-race", turn("cp-1").as_object().unwrap()).await.unwrap();
    let file = jsonl_of(data.path());

    let reader = store_in(data.path());
    let fired = Arc::new(AtomicBool::new(false));
    let fired_hook = fired.clone();
    let file_hook = file.clone();
    reader.set_scan_race_hooks(crate::turn_review::store::ScanRaceHooks {
        after_cold_scan: Some(Arc::new(move || {
            if !fired_hook.swap(true, Ordering::SeqCst) {
                use std::io::Write;
                let mut f = std::fs::OpenOptions::new().append(true).open(&file_hook).unwrap();
                writeln!(f).unwrap();
                write!(f, r#"{{"put":{{"checkpointId":"cp-raced","createdAt":999,"kind":"git","root":"/w","files":[]}},"evict":[]}}"#).unwrap();
                f.flush().unwrap();
            }
        })),
        ..Default::default()
    });

    assert_eq!(reader.count_turn_change_records("s-cold-race").await, 2, "must not publish stale pre-scan generation");
    assert!(fired.load(Ordering::SeqCst));
    assert!(reader.load_turn_change_record("s-cold-race", "cp-raced").await.is_some());
    assert_matches_full_parse(data.path(), &file, "s-cold-race").await;
}

/// Counterexample 7: under sustained/unbounded concurrent unlocked appends (which would exhaust any
/// fixed retry cap), lookups and index-backed readers must terminate structurally (unlocked ->
/// locked -> single-pass full-parse fallback) and never return `None`, empty, or `0` for a
/// checkpoint that existed throughout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn counterexample_lookup_retries_past_multiple_concurrent_appends() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    let data = tempfile::tempdir().unwrap();
    let writer = store_in(data.path());
    writer.upsert_turn_change_record("s-lookup-race", turn("cp-target").as_object().unwrap()).await.unwrap();
    let file = jsonl_of(data.path());

    // Part A: unbounded racing appends on EVERY `before_record_read` attempt.
    let reader = store_in(data.path());
    assert_eq!(reader.count_turn_change_records("s-lookup-race").await, 1);

    let read_races = Arc::new(AtomicUsize::new(0));
    let read_races_hook = read_races.clone();
    let file_hook = file.clone();
    reader.set_scan_race_hooks(crate::turn_review::store::ScanRaceHooks {
        before_record_read: Some(Arc::new(move || {
            let n = read_races_hook.fetch_add(1, Ordering::SeqCst);
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).open(&file_hook).unwrap();
            write!(
                f,
                "\n{{\"put\":{{\"checkpointId\":\"cp-extra-{n}\",\"createdAt\":{},\"kind\":\"git\",\"root\":\"/w\",\"files\":[]}},\"evict\":[]}}",
                10 + n
            )
            .unwrap();
            f.flush().unwrap();
        })),
        ..Default::default()
    });

    let rec = reader
        .load_turn_change_record("s-lookup-race", "cp-target")
        .await
        .expect("existing checkpoint must never return None even under unbounded racing appends");
    assert_eq!(rec["checkpointId"], "cp-target");
    // Structural bound: 1 cache-hit + 1 unlocked cold scan + 1 locked scan = 3 indexed attempts, then single-pass full parse.
    assert_eq!(read_races.load(Ordering::SeqCst), 3, "expected exactly 3 indexed attempts before structural full-parse fallback");
    // Clear hook and confirm all appended records are readable and cacheable once quiescent.
    reader.set_scan_race_hooks(crate::turn_review::store::ScanRaceHooks::default());
    assert_eq!(reader.count_turn_change_records("s-lookup-race").await, 4);

    // Part B: unbounded racing appends on EVERY `after_cold_scan` attempt — every read API must
    // terminate structurally via single-pass full parse rather than returning 0 / None / empty.
    let reader2 = store_in(data.path());
    let scan_races = Arc::new(AtomicUsize::new(0));
    let scan_races_hook = scan_races.clone();
    let file_hook2 = file.clone();
    reader2.set_scan_race_hooks(crate::turn_review::store::ScanRaceHooks {
        after_cold_scan: Some(Arc::new(move || {
            let n = scan_races_hook.fetch_add(1, Ordering::SeqCst);
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).open(&file_hook2).unwrap();
            write!(
                f,
                "\n{{\"put\":{{\"checkpointId\":\"cp-scan-race-{n}\",\"createdAt\":{},\"kind\":\"git\",\"root\":\"/w\",\"files\":[]}},\"evict\":[]}}",
                100 + n
            )
            .unwrap();
            f.flush().unwrap();
        })),
        ..Default::default()
    });

    assert!(reader2.count_turn_change_records("s-lookup-race").await >= 4);
    assert_eq!(scan_races.load(Ordering::SeqCst), 3, "count must terminate after 3 indexed attempts + full-parse fallback");
    assert!(reader2.latest_turn_change_checkpoint_id("s-lookup-race").await.is_some());
    assert_eq!(reader2.load_turn_change_record("s-lookup-race", "cp-target").await.unwrap()["checkpointId"], "cp-target");
    let all = reader2.load_turn_change_records("s-lookup-race").await;
    assert!(all.iter().any(|r| r["checkpointId"] == "cp-target"));
    let streamed: Vec<String> =
        reader2.stream_turn_change_records_where("s-lookup-race", Vec::new, |_| true, |acc, r| acc.push(r["checkpointId"].as_str().unwrap().to_owned())).await;
    assert!(streamed.iter().any(|id| id == "cp-target"));
}

/// Indexed callers (`latest_turn_change_checkpoint_id`, `session_recovery_blob_bytes`, and
/// `stream_turn_change_records_where`) match full parsing across out-of-order timestamps,
/// tie-breaking, shared recovery blobs, `reapplyBlob`, and filtered `outside`/`tracked` streaming.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn indexed_latest_recovery_bytes_and_streaming_match_full_parse() {
    let data = tempfile::tempdir().unwrap();
    let path = session_jsonl_path(data.path(), "s-indexed-callers").await;
    let pad = "Z".repeat(80 * 1024);
    let base = format!(
        r#"{{"version":1,"sessionId":"s-indexed-callers","records":[{{"checkpointId":"cp-late","createdAt":500,"kind":"git","root":"/w","files":[{{"path":"a.txt","patch":"{pad}"}}],"recovery":{{"root":"/w","kind":"git","paths":[{{"relPath":"a.txt","state":"applied","status":"M","start":{{"kind":"present","sha256":"sha-shared","size":1000,"mode":420,"blob_stored":true}},"end":{{"kind":"present","sha256":"sha-end","size":1200,"mode":420,"blob_stored":false}}}}]}}}},{{"checkpointId":"cp-tie","createdAt":500,"kind":"tracked","root":"/w","files":[{{"path":"t.txt","patch":"small"}}],"outside":[{{"path":"/out/x.txt","patch":"out"}}],"recovery":{{"root":"/w","kind":"git","paths":[{{"relPath":"a.txt","state":"reverted","status":"M","start":{{"kind":"present","sha256":"sha-shared","size":1000,"mode":420,"blob_stored":true}},"end":{{"kind":"absent"}},"reapplyBlob":{{"sha256":"sha-reapply","size":2500,"mode":420}}}}]}}}},{{"checkpointId":"cp-early","createdAt":100,"kind":"git","root":"/w","files":[]}}]}}"#
    );
    std::fs::write(&path, base).unwrap();
    assert_matches_full_parse(data.path(), &path, "s-indexed-callers").await;

    let store = store_in(data.path());
    assert_eq!(store.latest_turn_change_checkpoint_id("s-indexed-callers").await.as_deref(), Some("cp-tie"));
    // sha-shared (1000) deduplicated across two turns + sha-reapply (2500) = 3500.
    assert_eq!(store.session_recovery_blob_bytes("s-indexed-callers").await, 3500);
    // Repeated call hits the per-generation cached total.
    assert_eq!(store.session_recovery_blob_bytes("s-indexed-callers").await, 3500);

    let outside_only: Vec<String> = store
        .stream_turn_change_records_where(
            "s-indexed-callers",
            Vec::new,
            |m| m.has_outside,
            |acc, r| {
                acc.push(r["checkpointId"].as_str().unwrap().to_owned());
            },
        )
        .await;
    assert_eq!(outside_only, ["cp-tie"]);

    let tracked_with_files: Vec<String> = store
        .stream_turn_change_records_where(
            "s-indexed-callers",
            Vec::new,
            |m| m.has_files && m.kind == crate::turn_review::store::RecordKind::Tracked,
            |acc, r| {
                acc.push(r["checkpointId"].as_str().unwrap().to_owned());
            },
        )
        .await;
    assert_eq!(tracked_with_files, ["cp-tie"]);
}

/// Real-file benchmark comparing baseline full parsing against the indexed & streaming store paths
/// on copied `.jsonl` files in `MIXDOG_BENCH_CHANGES_DIR` (copy only, read-only).
#[ignore = "manual benchmark over copied real jsonl files via MIXDOG_BENCH_CHANGES_DIR"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bench_large_real_change_files() {
    use sha2::Digest;
    use sha2::Sha256;
    use std::io::Read;
    use std::time::Instant;

    let dir = PathBuf::from(std::env::var("MIXDOG_BENCH_CHANGES_DIR").expect("set MIXDOG_BENCH_CHANGES_DIR to copied data root"));
    let changes = changes_dir(&dir);
    let mut files: Vec<(String, PathBuf, u64)> = Vec::new();
    for entry in std::fs::read_dir(&changes).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let size = entry.metadata().unwrap().len();
        let mut head = [0u8; 512];
        let n = std::fs::File::open(&path).unwrap().read(&mut head).unwrap();
        let head_str = String::from_utf8_lossy(&head[..n]);
        let key = "\"sessionId\":\"";
        let start = head_str.find(key).expect("sessionId in header") + key.len();
        let end = head_str[start..].find('"').expect("closing quote") + start;
        files.push((head_str[start..end].to_owned(), path, size));
    }
    files.sort_by(|a, b| b.2.cmp(&a.2));
    assert!(files.len() >= 2, "expected at least two copied jsonl files");

    let digest_records = |recs: &[crate::turn_review::store::Record]| -> String {
        let mut h = Sha256::new();
        for r in recs {
            let s = mixdog_js::json_stringify(&Value::Object(r.clone()));
            h.update(s.as_bytes());
            h.update(b"\n");
        }
        format!("{:x}", h.finalize())
    };

    for (label, (sess, path, size)) in ["A", "B"].into_iter().zip(files.iter()) {
        let t0 = Instant::now();
        let raw = std::fs::read(path).unwrap();
        let (exp_recs, _, _, _) = Store::full_parse_reference(&raw, sess).unwrap().unwrap();
        let base_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let base_sha = digest_records(&exp_recs);

        let store = store_in(&dir);
        let t1 = Instant::now();
        let cnt = store.count_turn_change_records(sess).await;
        let cold_ms = t1.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(cnt, exp_recs.len());

        let t2 = Instant::now();
        let warm_cnt = store.count_turn_change_records(sess).await;
        let warm_cnt_ms = t2.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(warm_cnt, cnt);

        // Pick largest record for single-record lookup benchmark.
        let largest_cp =
            exp_recs.iter().max_by_key(|r| mixdog_js::json_stringify(&Value::Object((*r).clone())).len()).unwrap()["checkpointId"].as_str().unwrap().to_owned();
        let t3 = Instant::now();
        let one = store.load_turn_change_record(sess, &largest_cp).await.unwrap();
        let single_large_ms = t3.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(one["checkpointId"], largest_cp);

        let t4 = Instant::now();
        assert!(store.load_turn_change_record(sess, "nonexistent-cp-bench").await.is_none());
        let miss_ms = t4.elapsed().as_secs_f64() * 1000.0;

        let t5 = Instant::now();
        let _ = store.is_evicted_no_edit_checkpoint(sess, "nonexistent-cp-bench").await;
        let evicted_ms = t5.elapsed().as_secs_f64() * 1000.0;

        let t6 = Instant::now();
        let latest = store.latest_turn_change_checkpoint_id(sess).await;
        let latest_ms = t6.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(latest.as_deref(), exp_recs.last().and_then(|r| r["checkpointId"].as_str()));

        let t7 = Instant::now();
        let rec_bytes_1 = store.session_recovery_blob_bytes(sess).await;
        let rec_bytes_first_ms = t7.elapsed().as_secs_f64() * 1000.0;
        let t7b = Instant::now();
        let rec_bytes_2 = store.session_recovery_blob_bytes(sess).await;
        let rec_bytes_warm_ms = t7b.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(rec_bytes_1, rec_bytes_2);

        // Git-backed session_review_diff / session_review_file_patch streaming filter (`has_outside`).
        let t8 = Instant::now();
        let outside_count: usize = store.stream_turn_change_records_where(sess, || 0usize, |m| m.has_outside, |c, _| *c += 1).await;
        let review_git_stream_ms = t8.elapsed().as_secs_f64() * 1000.0;

        let t9 = Instant::now();
        let got_all = store.load_turn_change_records(sess).await;
        let full_load_ms = t9.elapsed().as_secs_f64() * 1000.0;
        let got_plain: Vec<_> = got_all.iter().map(|r| (**r).clone()).collect();
        let got_sha = digest_records(&got_plain);
        assert_eq!(got_sha, base_sha, "SHA-256 parity mismatch on {label}");

        let (cached_sess, res_bytes) = store.cached_index_stats();
        let (peak_line_buf, max_rec_bytes) = Store::scan_transient_stats(path, sess).unwrap();
        println!(
            "BENCH {label} ({size} B, {cnt} live, outside={outside_count}, rec_blobs={rec_bytes_1} B, idx={res_bytes} B, peak_line_buf={peak_line_buf} B, max_rec={max_rec_bytes} B, cached_sess={cached_sess}, sha={}):\n  baseline_full_parse={base_ms:.2}ms cold_count={cold_ms:.2}ms warm_count={warm_cnt_ms:.3}ms single_large={single_large_ms:.2}ms miss={miss_ms:.3}ms evicted={evicted_ms:.3}ms latest_cp={latest_ms:.3}ms recovery_bytes_1st={rec_bytes_first_ms:.3}ms recovery_bytes_warm={rec_bytes_warm_ms:.3}ms review_git_stream={review_git_stream_ms:.3}ms full_load={full_load_ms:.2}ms",
            &got_sha[..16]
        );
    }

    // Alternating A/B reads in one Store instance to confirm zero thrashing.
    let shared = store_in(&dir);
    let (sess_a, _, _) = &files[0];
    let (sess_b, _, _) = &files[1];
    let _ = shared.count_turn_change_records(sess_a).await;
    let _ = shared.count_turn_change_records(sess_b).await;
    for round in 0..3 {
        let ta = Instant::now();
        let ca = shared.count_turn_change_records(sess_a).await;
        let ma = ta.elapsed().as_secs_f64() * 1000.0;
        let tb = Instant::now();
        let cb = shared.count_turn_change_records(sess_b).await;
        let mb = tb.elapsed().as_secs_f64() * 1000.0;
        println!("ALT round {round}: A({ca})={ma:.3}ms B({cb})={mb:.3}ms");
    }
    let (cached_sess, res_bytes) = shared.cached_index_stats();
    println!("ALT_CACHE sessions={cached_sess} resident_bytes={res_bytes}");
    assert_eq!(cached_sess, 2);
}

/// Finding 6a: when line 0 (the base line) alone is damaged — both small (<= 64 KiB) and
/// streaming (> 64 KiB) — valid later delta lines remain readable AND are preserved (compacted
/// into a clean v1 base) by the next upsert rather than overwritten.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn damaged_base_line_preserves_valid_later_delta_lines_across_read_and_upsert() {
    for (sess, pad_len) in [("s-dmg-base-small", 32usize), ("s-dmg-base-large", 80 * 1024usize)] {
        let data = tempfile::tempdir().unwrap();
        let path = session_jsonl_path(data.path(), sess).await;
        let hash = path.file_stem().unwrap().to_string_lossy().into_owned();
        let pad = "D".repeat(pad_len);
        let damaged_base = format!(r#"{{"version":1,"sessionId":"{sess}","records":[{{"checkpointId":"cp-lost","pad":"{pad}""#);
        let delta1 = r#"{"put":{"checkpointId":"cp-later-1","createdAt":10,"kind":"git","root":"/w","files":[{"path":"a.txt","patch":"p1"}]},"evict":[]}"#;
        let delta2 = format!(
            r#"{{"put":{{"checkpointId":"cp-later-2","createdAt":20,"kind":"git","root":"/w","files":[{{"path":"b.txt","patch":"{pad}"}}]}},"evict":[]}}"#
        );
        let original = [damaged_base, delta1.to_owned(), delta2].join("\n");
        std::fs::write(&path, &original).unwrap();

        let store = store_in(data.path());
        assert_eq!(ids_of(&read_back(&store, sess).await), ["cp-later-1", "cp-later-2"]);
        assert_eq!(store.count_turn_change_records(sess).await, 2);

        // Next upsert must repair the base line while preserving both recovered delta records
        // and keeping a `.unreadable-*.bak` backup of the original damaged file.
        store.upsert_turn_change_record(sess, turn("cp-after-repair").as_object().unwrap()).await.unwrap();
        let fresh = store_in(data.path());
        assert_eq!(ids_of(&read_back(&fresh, sess).await), ["cp-later-1", "cp-later-2", "cp-after-repair"]);
        assert_eq!(fresh.load_turn_change_record(sess, "cp-later-1").await.unwrap()["files"][0]["patch"], "p1");
        assert_eq!(fresh.load_turn_change_record(sess, "cp-later-2").await.unwrap()["files"][0]["patch"], pad);

        let backups: Vec<PathBuf> = std::fs::read_dir(changes_dir(data.path()))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                let name = p.file_name().unwrap().to_string_lossy();
                name.starts_with(&format!("{hash}.jsonl.unreadable-")) && name.ends_with(".bak")
            })
            .collect();
        assert_eq!(backups.len(), 1, "expected exactly one damaged-base backup for {sess}");
        assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), original, "damaged-base backup must hold original bytes verbatim");

        // Repaired file on disk must now have a valid v1 base header readable by any build.
        let repaired = std::fs::read_to_string(&path).unwrap();
        assert_eq!(repaired.lines().count(), 1);
        let base_val: Value = serde_json::from_str(&repaired).unwrap();
        assert_eq!(base_val["version"], 1);
        assert_eq!(base_val["sessionId"], sess);
    }
}

/// Finding 6b: an uninterpretable file — such as a newer format version (`"version": 2` after a
/// downgrade, either small or > 64 KiB) or a completely corrupt file with no recoverable delta
/// lines — is never silently overwritten on the next upsert; it is moved aside byte-for-byte
/// under a distinct `.bak` filename before writing the fresh v1 file, leaving any legacy `.json`
/// file untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_version_and_unreadable_files_are_moved_aside_not_overwritten_on_upsert() {
    for (sess, content, expected_tag) in [
        ("s-v2-small", r#"{"version":2,"sessionId":"s-v2-small","records":[{"checkpointId":"future-1","createdAt":1,"files":[]}]}"#.to_owned(), ".v2-"),
        ("s-v2-large", format!(r#"{{"version":2,"sessionId":"s-v2-large","pad":"{}","records":[]}}"#, "F".repeat(80 * 1024)), ".v2-"),
        ("s-corrupt-only", "not-json-at-all-no-valid-lines".to_owned(), ".unreadable-"),
    ] {
        let data = tempfile::tempdir().unwrap();
        let path = session_jsonl_path(data.path(), sess).await;
        let hash = path.file_stem().unwrap().to_string_lossy().into_owned();
        let legacy = changes_dir(data.path()).join(format!("{hash}.json"));
        std::fs::write(&path, &content).unwrap();
        std::fs::write(&legacy, b"legacy-sentinel").unwrap();

        // Reads return empty without touching the file on disk.
        let store = store_in(data.path());
        assert_eq!(store.count_turn_change_records(sess).await, 0);
        assert!(read_back(&store, sess).await.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);

        // Next upsert moves the unreadable/v2 file aside to a distinct `.bak` file before writing.
        store.upsert_turn_change_record(sess, turn("cp-new").as_object().unwrap()).await.unwrap();
        assert_eq!(ids_of(&read_back(&store_in(data.path()), sess).await), ["cp-new"]);
        assert_eq!(std::fs::read(&legacy).unwrap(), b"legacy-sentinel", "legacy file must not be deleted when quarantining jsonl");

        let backups: Vec<PathBuf> = std::fs::read_dir(changes_dir(data.path()))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                let name = p.file_name().unwrap().to_string_lossy();
                name.starts_with(&format!("{hash}.jsonl{expected_tag}")) && name.ends_with(".bak")
            })
            .collect();
        assert_eq!(backups.len(), 1, "expected exactly one quarantined backup for {sess}");
        assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), content, "quarantined backup must preserve original bytes verbatim");
    }
}

/// Cross-check (a): a base line naming another session without a `version` field is classified as
/// `SessionMismatch` before the version check, so reads show nothing and an upsert quarantines it
/// rather than salvaging or compacting the foreign session's trailing delta line into this session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreign_session_base_without_version_never_imports_trailing_delta() {
    let data = tempfile::tempdir().unwrap();
    let sess = "s-target-owner";
    let path = session_jsonl_path(data.path(), sess).await;
    let hash = path.file_stem().unwrap().to_string_lossy().into_owned();
    let content = [
        r#"{"sessionId":"other","records":[]}"#,
        r#"{"put":{"checkpointId":"cp-foreign-delta","createdAt":10,"kind":"git","root":"/w","files":[{"path":"a.txt","patch":"p1"}]},"evict":[]}"#,
    ]
    .join("\n");
    std::fs::write(&path, &content).unwrap();

    assert_matches_full_parse(data.path(), &path, sess).await;
    let store = store_in(data.path());
    assert_eq!(store.count_turn_change_records(sess).await, 0);
    assert!(read_back(&store, sess).await.is_empty());
    assert!(store.load_turn_change_record(sess, "cp-foreign-delta").await.is_none());

    // Next upsert must quarantine the foreign file and never compact the foreign delta line into `sess`.
    store.upsert_turn_change_record(sess, turn("cp-own").as_object().unwrap()).await.unwrap();
    let fresh = store_in(data.path());
    assert_eq!(ids_of(&read_back(&fresh, sess).await), ["cp-own"]);
    assert!(fresh.load_turn_change_record(sess, "cp-foreign-delta").await.is_none());
    assert_matches_full_parse(data.path(), &path, sess).await;

    let backups: Vec<PathBuf> = std::fs::read_dir(changes_dir(data.path()))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy();
            name.starts_with(&format!("{hash}.jsonl.mismatch-")) && name.ends_with(".bak")
        })
        .collect();
    assert_eq!(backups.len(), 1, "expected foreign file to be quarantined under .mismatch-*.bak");
    assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), content);
}

/// Cross-check (b): if a writer migrates a legacy `.json` file (publishing `.jsonl` then removing
/// `.json`) right after a reader observed `.jsonl` absent and before it opens `.json`, the reader
/// retries `.jsonl` and finds the checkpoint rather than reporting the session missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migration_interleaving_between_jsonl_and_legacy_open_finds_checkpoint() {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    let data = tempfile::tempdir().unwrap();
    let probe = tempfile::tempdir().unwrap();
    let sess = "s-migrate-race";
    let seed = store_in(probe.path());
    seed.upsert_turn_change_record(sess, turn("cp-legacy").as_object().unwrap()).await.unwrap();
    let legacy_doc = seed.changes_document(sess).await.unwrap();
    let hash = jsonl_of(probe.path()).file_stem().unwrap().to_string_lossy().into_owned();

    std::fs::create_dir_all(changes_dir(data.path())).unwrap();
    let legacy = changes_dir(data.path()).join(format!("{hash}.json"));
    let jsonl = changes_dir(data.path()).join(format!("{hash}.jsonl"));
    std::fs::write(&legacy, &legacy_doc).unwrap();
    assert!(!jsonl.exists());

    let reader = store_in(data.path());
    let data_path = data.path().to_path_buf();
    let rt = tokio::runtime::Handle::current();
    let migrated = Arc::new(AtomicBool::new(false));
    let migrated_hook = migrated.clone();
    reader.set_scan_race_hooks(crate::turn_review::store::ScanRaceHooks {
        after_jsonl_missing: Some(Arc::new(move || {
            if !migrated_hook.swap(true, Ordering::SeqCst) {
                let rt = rt.clone();
                let data_path = data_path.clone();
                std::thread::spawn(move || {
                    let writer = store_in(&data_path);
                    rt.block_on(writer.upsert_turn_change_record(sess, turn("cp-migrated").as_object().unwrap())).unwrap();
                })
                .join()
                .unwrap();
            }
        })),
        ..Default::default()
    });

    let found = reader.load_turn_change_record(sess, "cp-legacy").await.expect("checkpoint must be found after concurrent legacy migration");
    assert_eq!(found["checkpointId"], "cp-legacy");
    assert!(migrated.load(Ordering::SeqCst), "migration hook must have fired between .jsonl and .json opens");
    assert!(jsonl.exists() && !legacy.exists(), "migration must have published .jsonl and removed .json");
    assert_eq!(ids_of(&read_back(&reader, sess).await), ["cp-legacy", "cp-migrated"]);
    assert_matches_full_parse(data.path(), &jsonl, sess).await;
}

/// Cross-check (c): when an existing changes file cannot be read (exclusive share mode on Windows,
/// mode 000 on non-root Unix), readers return empty without crashing, an upsert fails with an
/// error, and the on-disk file stays byte-identical afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unreadable_existing_file_fails_upsert_and_stays_byte_identical() {
    let data = tempfile::tempdir().unwrap();
    let sess = "s-unreadable";
    let seed = store_in(data.path());
    seed.upsert_turn_change_record(sess, turn("cp-existing").as_object().unwrap()).await.unwrap();
    let path = jsonl_of(data.path());
    let original_bytes = std::fs::read(&path).unwrap();

    #[cfg(windows)]
    let _exclusive_guard = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&path).unwrap()
    };

    #[cfg(unix)]
    let restored_perms = {
        use std::os::unix::fs::PermissionsExt;
        let orig_mode = std::fs::metadata(&path).unwrap().permissions().mode();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&path).is_ok() {
            // Running as root bypasses 000 permissions: restore and exit early without false pass.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(orig_mode)).unwrap();
            return;
        }
        orig_mode
    };

    let store = store_in(data.path());
    assert_eq!(store.count_turn_change_records(sess).await, 0);
    assert!(store.load_turn_change_record(sess, "cp-existing").await.is_none());

    let err = store
        .upsert_turn_change_record(sess, turn("cp-must-not-overwrite").as_object().unwrap())
        .await
        .expect_err("upsert must fail when existing changes file cannot be read");
    assert!(!err.to_string().is_empty());

    #[cfg(windows)]
    drop(_exclusive_guard);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(restored_perms)).unwrap();
    }

    assert_eq!(std::fs::read(&path).unwrap(), original_bytes, "unreadable changes file must remain byte-identical after failed upsert");
    assert_eq!(ids_of(&read_back(&store_in(data.path()), sess).await), ["cp-existing"]);
}

/// Cross-check (d): a recovery record with a duplicate `root` key counts the exact same stored
/// recovery blob bytes through the indexed sub-span read as through full parsing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_record_with_duplicate_root_matches_full_parse_blob_bytes() {
    let data = tempfile::tempdir().unwrap();
    let sess = "s-dup-root";
    let path = session_jsonl_path(data.path(), sess).await;
    let pad = "P".repeat(80 * 1024);
    let base = format!(
        r#"{{"version":1,"sessionId":"{sess}","records":[{{"checkpointId":"cp-dup-root","createdAt":10,"kind":"git","root":"/w","files":[{{"path":"a.txt","patch":"{pad}"}}],"recovery":{{"root":"/stale","root":"/w","kind":"git","paths":[{{"relPath":"a.txt","state":"applied","status":"M","start":{{"kind":"present","sha256":"sha-dup-start","size":4096,"mode":420,"blob_stored":true}},"end":{{"kind":"present","sha256":"sha-dup-end","size":512,"mode":420,"blob_stored":false}},"reapplyBlob":{{"sha256":"sha-dup-reapply","size":2048,"mode":420}}}}]}}}}]}}"#
    );
    std::fs::write(&path, base).unwrap();

    assert_matches_full_parse(data.path(), &path, sess).await;
    let store = store_in(data.path());
    assert_eq!(store.session_recovery_blob_bytes(sess).await, 4096 + 2048);
    assert_eq!(store.session_recovery_blob_bytes(sess).await, 4096 + 2048);
}

/// Cross-check (f): `clear_session_change_history` deletes the session's changes files even when
/// the file is unreadable or raced during the pre-delete count scan, matching HEAD's behaviour.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clear_session_change_history_removes_unreadable_and_raced_files() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    // 1. Raced file: an external writer appends on every cold scan; clearing still deletes it.
    let raced_data = tempfile::tempdir().unwrap();
    let raced_sess = "s-clear-raced";
    let seed = store_in(raced_data.path());
    seed.upsert_turn_change_record(raced_sess, turn("cp-raced").as_object().unwrap()).await.unwrap();
    let raced_path = jsonl_of(raced_data.path());

    let clearer = store_in(raced_data.path());
    let races = Arc::new(AtomicUsize::new(0));
    let races_hook = races.clone();
    let path_hook = raced_path.clone();
    clearer.set_scan_race_hooks(crate::turn_review::store::ScanRaceHooks {
        after_cold_scan: Some(Arc::new(move || {
            let n = races_hook.fetch_add(1, Ordering::SeqCst);
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&path_hook) {
                let _ = write!(
                    f,
                    "\n{{\"put\":{{\"checkpointId\":\"cp-race-{n}\",\"createdAt\":{},\"kind\":\"git\",\"root\":\"/w\",\"files\":[]}},\"evict\":[]}}",
                    50 + n
                );
                let _ = f.flush();
            }
        })),
        ..Default::default()
    });
    let cleared = clearer.clear_session_change_history(raced_sess).await.expect("clear must succeed even when scan races");
    assert_eq!(cleared, 0);
    assert!(races.load(Ordering::SeqCst) >= 1, "race hook must have fired during clear");
    assert!(!raced_path.exists(), "raced changes file must be deleted by clear");
    assert_eq!(store_in(raced_data.path()).count_turn_change_records(raced_sess).await, 0);

    // 2. Unreadable file: open fails (share-deny-read with FILE_SHARE_DELETE on Windows; mode 000
    // on non-root Unix), yet clear still succeeds and deletes the file.
    let unreadable_data = tempfile::tempdir().unwrap();
    let unreadable_sess = "s-clear-unreadable";
    let seed2 = store_in(unreadable_data.path());
    seed2.upsert_turn_change_record(unreadable_sess, turn("cp-unreadable").as_object().unwrap()).await.unwrap();
    let unreadable_path = jsonl_of(unreadable_data.path());

    #[cfg(windows)]
    let guard = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_DELETE (0x4) only: denies read/write so File::open fails, while unlink succeeds.
        std::fs::OpenOptions::new().read(true).write(true).share_mode(0x4).open(&unreadable_path).unwrap()
    };

    #[cfg(unix)]
    let skip_unreadable = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&unreadable_path, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::File::open(&unreadable_path).is_ok()
    };
    #[cfg(not(unix))]
    let skip_unreadable = false;

    if !skip_unreadable {
        let clearer2 = store_in(unreadable_data.path());
        let cleared2 = clearer2.clear_session_change_history(unreadable_sess).await.expect("clear must succeed on unreadable file");
        assert_eq!(cleared2, 0);
        #[cfg(windows)]
        drop(guard);
        assert!(!unreadable_path.exists(), "unreadable changes file must be deleted by clear");
        assert_eq!(store_in(unreadable_data.path()).count_turn_change_records(unreadable_sess).await, 0);
    }
}

fn hex_oid(tag: &str, n: usize) -> String {
    let prefix = format!("{tag}{n:032x}");
    let mut out = String::with_capacity(40);
    for ch in prefix.chars().take(40) {
        out.push(ch);
    }
    while out.len() < 40 {
        out.push('0');
    }
    out
}

fn recovery_turn_value(checkpoint: &str, root: &str, baseline_tree: &str, end_tree: &str, patch_bytes: usize) -> Value {
    json!({
        "checkpointId": checkpoint,
        "kind": "git",
        "root": root,
        "files": [{"path": "big.txt", "patch": "p".repeat(patch_bytes)}],
        "recovery": {
            "root": root,
            "kind": "git",
            "baselineTree": baseline_tree,
            "endTree": end_tree
        }
    })
}

fn changes_doc_line(session_id: &str, records: Vec<Value>) -> String {
    mixdog_js::json_stringify(&json!({
        "version": 1,
        "sessionId": session_id,
        "records": records
    }))
}

fn snapshot_turn_value(checkpoint: &str, root: &str, baseline_tree: &str) -> Value {
    json!({
        "generation": 1,
        "checkpointId": checkpoint,
        "root": root,
        "baselineTree": baseline_tree,
        "toolFiles": ["a.txt"],
        "baselineFiles": []
    })
}

fn flatten_ref_oids(refs: &[(String, Vec<String>)]) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    let mut out: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = std::collections::BTreeMap::new();
    for (root, oids) in refs {
        out.entry(root.clone()).or_default().extend(oids.iter().cloned());
    }
    out
}

fn shadow_dirs_in(data: &Path) -> Vec<PathBuf> {
    let root = data.join("turn-worktree-snapshots-v1");
    if !root.exists() {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().path()).collect();
    out.sort();
    out
}

/// Consecutive purges past the 32-session `ChangeIndex` cache cap reuse strictly parsed shadow refs
/// for unchanged surviving `.jsonl`, legacy `.json`, and snapshot files with zero repeated JSON
/// parsing, promote cleanly from SHA-256 verification to stat-only hits once past the racy window,
/// and fall back to SHA-256 verification if the wall clock steps backwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collect_surviving_shadow_refs_reuses_unchanged_histories_across_consecutive_purges() {
    use super::store::session_hash;

    const SURVIVORS: usize = 48;
    const PURGED: usize = 8;

    let data = tempfile::tempdir().unwrap();
    let dir = changes_dir(data.path());
    std::fs::create_dir_all(&dir).unwrap();
    let store = store_in(data.path());

    for i in 0..SURVIVORS {
        let sid = format!("survive-{i}");
        let root = format!("/work/survive-{i}");
        let base_oid = hex_oid("aa000001", i);
        let end_oid = hex_oid("aa000002", i);
        let snap_oid = hex_oid("aa000003", i);
        let hash = session_hash(&sid);
        if i % 6 == 0 {
            let doc = changes_doc_line(&sid, vec![recovery_turn_value("cp-legacy", &root, &base_oid, &end_oid, 64 * 1024)]);
            std::fs::write(dir.join(format!("{hash}.json")), doc).unwrap();
        } else if i % 2 == 0 {
            let evicted_oid = hex_oid("ee000001", i);
            let base = changes_doc_line(&sid, vec![recovery_turn_value("cp-old", &root, &evicted_oid, &evicted_oid, 64 * 1024)]);
            let delta = mixdog_js::json_stringify(&json!({
                "put": recovery_turn_value("cp-new", &root, &base_oid, &end_oid, 8 * 1024),
                "evict": ["cp-old"]
            }));
            std::fs::write(dir.join(format!("{hash}.jsonl")), format!("{base}\n{delta}\n")).unwrap();
        } else {
            let doc = changes_doc_line(&sid, vec![recovery_turn_value("cp-1", &root, &base_oid, &end_oid, 64 * 1024)]);
            std::fs::write(dir.join(format!("{hash}.jsonl")), doc).unwrap();
        }
        assert!(store.save_turn_snapshot_record(&sid, snapshot_turn_value("cp-1", &root, &snap_oid).as_object().unwrap()).await);
    }

    for i in 0..PURGED {
        let sid = format!("purge-{i}");
        let root = format!("/work/purge-{i}");
        let change_oid = hex_oid("bb000001", i);
        let snap_oid = hex_oid("bb000002", i);
        store.upsert_turn_change_record(&sid, recovery_turn_value("cp-p", &root, &change_oid, &change_oid, 16 * 1024).as_object().unwrap()).await.unwrap();
        assert!(store.save_turn_snapshot_record(&sid, snapshot_turn_value("cp-p", &root, &snap_oid).as_object().unwrap()).await);
    }

    // Hold the test clock inside the racy window during initial capture regardless of runner speed.
    store.set_shadow_ref_clock_offset_ms(-60_000);
    let total = SURVIVORS + PURGED;
    let initial = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert_eq!(initial.len(), total);
    let init_change = store.change_shadow_ref_stats();
    let init_snap = store.snapshot_shadow_ref_stats();
    assert_eq!(init_change.parses, total);
    assert_eq!(init_snap.parses, total);
    assert_eq!(init_change.cached_files, total);
    assert_eq!(init_snap.cached_files, total);
    assert!(init_change.resident_bytes < 512 * 1024, "shadow-ref cache must hold only compact OIDs, got {} bytes", init_change.resident_bytes);

    for i in 0..PURGED {
        store.purge_session_records(&format!("purge-{i}")).await.unwrap();
        let remaining = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
        assert!(!remaining.contains_key(&format!("/work/purge-{i}")), "purged session {i} refs must disappear immediately");
        for j in (i + 1)..PURGED {
            let set = remaining.get(&format!("/work/purge-{j}")).unwrap();
            assert!(set.contains(&hex_oid("bb000001", j)));
            assert!(set.contains(&hex_oid("bb000002", j)));
        }
        for s in 0..SURVIVORS {
            let set = remaining.get(&format!("/work/survive-{s}")).unwrap();
            assert!(set.contains(&hex_oid("aa000001", s)));
            assert!(set.contains(&hex_oid("aa000002", s)));
            assert!(set.contains(&hex_oid("aa000003", s)));
            assert!(!set.contains(&hex_oid("ee000001", s)), "evicted checkpoint OID must stay absent");
        }
        let expected_cached = SURVIVORS + (PURGED - 1 - i);
        let c_stats = store.change_shadow_ref_stats();
        let s_stats = store.snapshot_shadow_ref_stats();
        assert_eq!(c_stats.parses, total, "purge {i} must not reparse unchanged change histories");
        assert_eq!(s_stats.parses, total, "purge {i} must not reparse unchanged snapshot files");
        assert_eq!(c_stats.cached_files, expected_cached);
        assert_eq!(s_stats.cached_files, expected_cached);
    }

    // Advance past the racy window: first pass verifies digests once and promotes entries to stat-safe;
    // the next pass serves purely from FileIdentity with zero extra digest reads or JSON parses.
    store.set_shadow_ref_clock_offset_ms(60_000);
    let before_promote = store.change_shadow_ref_stats();
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    let after_promote = store.change_shadow_ref_stats();
    assert_eq!(after_promote.parses, total);
    assert_eq!(after_promote.digest_hits, before_promote.digest_hits + SURVIVORS);
    assert_eq!(after_promote.stat_hits, before_promote.stat_hits);

    assert!(store.collect_surviving_shadow_refs().await.is_some());
    let after_stat = store.change_shadow_ref_stats();
    assert_eq!(after_stat.parses, total);
    assert_eq!(after_stat.digest_hits, after_promote.digest_hits);
    assert_eq!(after_stat.stat_hits, after_promote.stat_hits + SURVIVORS);

    // Backward wall-clock step below `observed_at` must disable stat-only hits and re-verify digests.
    store.set_shadow_ref_clock_offset_ms(10_000);
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    let after_back = store.change_shadow_ref_stats();
    assert_eq!(after_back.parses, total);
    assert_eq!(after_back.stat_hits, after_stat.stat_hits);
    assert_eq!(after_back.digest_hits, after_stat.digest_hits + SURVIVORS);
}

/// Same-size same-mtime external overwrites (including ones followed by advancing past the racy
/// window), atomic replacements, in-process upserts/snapshot writes, clears, and external deletes
/// immediately invalidate cached shadow refs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collect_surviving_shadow_refs_catches_in_process_external_and_same_size_same_mtime_writes() {
    use std::io::Write;

    use super::store::session_hash;

    let data = tempfile::tempdir().unwrap();
    let dir = changes_dir(data.path());
    std::fs::create_dir_all(&dir).unwrap();
    let store = store_in(data.path());

    let sid = "s-mutate";
    let root = "/work/mutate";
    let hash = session_hash(sid);
    let keep_path = dir.join(format!("{hash}.jsonl"));

    let oid1 = hex_oid("11111111", 1);
    let oid2 = hex_oid("22222222", 2);
    let oid3 = hex_oid("33333333", 3);
    let oid4 = hex_oid("44444444", 4);
    let oid5 = hex_oid("55555555", 5);
    let snap1 = hex_oid("99999991", 1);
    let snap2 = hex_oid("99999992", 2);

    let write_oid = |oid: &str| changes_doc_line(sid, vec![recovery_turn_value("cp-1", root, oid, oid, 2048)]);
    std::fs::write(&keep_path, write_oid(&oid1)).unwrap();
    assert!(store.save_turn_snapshot_record(sid, snapshot_turn_value("cp-1", root, &snap1).as_object().unwrap()).await);

    // 1. Same-size same-mtime overwrite inside the racy window is caught immediately.
    let first = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(first[root].contains(&oid1));
    assert_eq!(store.change_shadow_ref_stats().parses, 1);

    let orig_mtime = std::fs::metadata(&keep_path).unwrap().modified().unwrap();
    let doc2 = write_oid(&oid2);
    assert_eq!(doc2.len(), std::fs::metadata(&keep_path).unwrap().len() as usize);
    {
        let mut f = std::fs::OpenOptions::new().write(true).truncate(true).open(&keep_path).unwrap();
        f.write_all(doc2.as_bytes()).unwrap();
        let _ = f.set_modified(orig_mtime);
    }
    let second = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(!second[root].contains(&oid1));
    assert!(second[root].contains(&oid2));
    assert_eq!(store.change_shadow_ref_stats().parses, 2);

    // 2. Entry captured while racy must still verify digest even after the clock moves past RACY_WINDOW.
    let racy_root = "/work/racy-promote";
    let racy_path = dir.join(format!("{}.jsonl", session_hash("s-racy-promote")));
    let racy_doc2 = changes_doc_line("s-racy-promote", vec![recovery_turn_value("cp-r", racy_root, &oid2, &oid2, 2048)]);
    let racy_doc3 = changes_doc_line("s-racy-promote", vec![recovery_turn_value("cp-r", racy_root, &oid3, &oid3, 2048)]);
    assert_eq!(racy_doc3.len(), racy_doc2.len());
    std::fs::write(&racy_path, &racy_doc2).unwrap();
    store.set_shadow_ref_clock_offset_ms(-60_000);
    let racy_before = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(racy_before[racy_root].contains(&oid2));
    let racy_mtime = std::fs::metadata(&racy_path).unwrap().modified().unwrap();
    {
        let mut f = std::fs::OpenOptions::new().write(true).truncate(true).open(&racy_path).unwrap();
        f.write_all(racy_doc3.as_bytes()).unwrap();
        let _ = f.set_modified(racy_mtime);
    }
    store.set_shadow_ref_clock_offset_ms(60_000);
    let third = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(!third[racy_root].contains(&oid2));
    assert!(third[racy_root].contains(&oid3));
    std::fs::remove_file(&racy_path).unwrap();

    // 3. Promote to stat-safe, then atomically replace with the exact same length and preserved mtime.
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    let before_stat = store.change_shadow_ref_stats();
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    assert_eq!(store.change_shadow_ref_stats().stat_hits, before_stat.stat_hits + 1);
    assert_eq!(store.change_shadow_ref_stats().parses, before_stat.parses);
    let swap_path = data.path().join("swap.jsonl");
    let doc4 = write_oid(&oid4);
    assert_eq!(doc4.len(), doc2.len());
    {
        let mut f = std::fs::File::create(&swap_path).unwrap();
        f.write_all(doc4.as_bytes()).unwrap();
        let _ = f.set_modified(orig_mtime);
    }
    std::fs::rename(&swap_path, &keep_path).unwrap();
    let fourth = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(!fourth[root].contains(&oid2));
    assert!(fourth[root].contains(&oid4));
    assert_eq!(store.change_shadow_ref_stats().parses, before_stat.parses + 1);

    // 4. In-process append and snapshot update are visible immediately without relying on clock skew.
    store.set_shadow_ref_clock_offset_ms(0);
    store.upsert_turn_change_record(sid, recovery_turn_value("cp-2", root, &oid5, &oid5, 512).as_object().unwrap()).await.unwrap();
    assert!(store.save_turn_snapshot_record(sid, snapshot_turn_value("cp-2", root, &snap2).as_object().unwrap()).await);
    let fifth = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(fifth[root].contains(&oid4));
    assert!(fifth[root].contains(&oid5));
    assert!(fifth[root].contains(&snap1));
    assert!(fifth[root].contains(&snap2));

    // 5. External deletion drops the file from refs and cache; in-process clear does the same for snapshots.
    std::fs::remove_file(&keep_path).unwrap();
    let sixth = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(!sixth[root].contains(&oid4));
    assert!(!sixth[root].contains(&oid5));
    assert_eq!(store.change_shadow_ref_stats().cached_files, 0);

    store.clear_session_change_history(sid).await.unwrap();
    let seventh = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(seventh.is_empty());
    assert_eq!(store.snapshot_shadow_ref_stats().cached_files, 0);
}

/// Fail-closed behavior on `.tmp`/`.tmp-` files, downgrade/legacy coexistence, unknown format
/// versions, malformed live recovery, evicted malformed recovery parity, torn delta lines, corrupt
/// snapshot replacements, unreadable cached files, and mid-scan mutations.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collect_surviving_shadow_refs_fails_closed_on_errors_races_downgrade_and_legacy() {
    use std::io::Write;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    use super::store::session_hash;

    let data = tempfile::tempdir().unwrap();
    let store_root = data.path().join("turn-snapshots");
    let dir = changes_dir(data.path());
    std::fs::create_dir_all(&dir).unwrap();
    let store = store_in(data.path());

    let sid = "s-good";
    let hash = session_hash(sid);
    let jsonl_path = dir.join(format!("{hash}.jsonl"));
    let legacy_path = dir.join(format!("{hash}.json"));
    let snap_path = store_root.join(format!("{hash}.json"));
    let oid_good = hex_oid("a1111111", 1);
    let oid_legacy = hex_oid("a2222222", 2);
    let oid_snap = hex_oid("a3333333", 3);

    let good_doc = changes_doc_line(sid, vec![recovery_turn_value("cp-1", "/work/good", &oid_good, &oid_good, 4096)]);
    std::fs::write(&jsonl_path, &good_doc).unwrap();
    assert!(store.save_turn_snapshot_record(sid, snapshot_turn_value("cp-1", "/work/good", &oid_snap).as_object().unwrap()).await);
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    assert_eq!(store.change_shadow_ref_stats().parses, 1);

    // 1. In-flight `.tmp` and `.tmp-` markers fail closed in both directories without reparsing `s-good`.
    for marker in [dir.join("write.jsonl.tmp"), dir.join("write.jsonl.tmp-1"), store_root.join("snap.json.tmp-2")] {
        std::fs::write(&marker, b"partial").unwrap();
        assert!(store.collect_surviving_shadow_refs().await.is_none(), "marker {} must fail closed", marker.display());
        std::fs::remove_file(&marker).unwrap();
    }
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    assert_eq!(store.change_shadow_ref_stats().parses, 1);

    // 2. Legacy `.json` beside `.jsonl` (downgrade layout) is scanned independently without masking `.jsonl`.
    std::fs::write(&legacy_path, changes_doc_line(sid, vec![recovery_turn_value("cp-old", "/work/legacy", &oid_legacy, &oid_legacy, 2048)])).unwrap();
    let both = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(both["/work/good"].contains(&oid_good));
    assert!(both["/work/legacy"].contains(&oid_legacy));
    assert_eq!(store.change_shadow_ref_stats().parses, 2);
    std::fs::remove_file(&legacy_path).unwrap();

    // 3. Unsupported future version (downgrade) and malformed live recovery fail closed and are never cached.
    let v2_path = dir.join(format!("{}.jsonl", session_hash("s-v2")));
    std::fs::write(&v2_path, r#"{"version":2,"sessionId":"s-v2","records":[]}"#).unwrap();
    assert!(store.collect_surviving_shadow_refs().await.is_none());
    assert_eq!(store.change_shadow_ref_stats().cached_files, 1);
    std::fs::remove_file(&v2_path).unwrap();

    let bad_rec_path = dir.join(format!("{}.jsonl", session_hash("s-bad")));
    std::fs::write(&bad_rec_path, r#"{"version":1,"sessionId":"s-bad","records":[{"checkpointId":"cp-bad","recovery":"not-an-object"}]}"#).unwrap();
    assert!(store.collect_surviving_shadow_refs().await.is_none());
    std::fs::remove_file(&bad_rec_path).unwrap();

    // 4. Malformed recovery evicted by a valid delta line stays accepted (parity with strict full parse).
    let ev_oid = hex_oid("a4444444", 4);
    let ev_path = dir.join(format!("{}.jsonl", session_hash("s-evicted-bad")));
    let ev_delta = mixdog_js::json_stringify(&json!({
        "put": recovery_turn_value("cp-ok", "/work/ev", &ev_oid, &ev_oid, 128),
        "evict": ["cp-bad"]
    }));
    std::fs::write(
        &ev_path,
        format!("{{\"version\":1,\"sessionId\":\"s-evicted-bad\",\"records\":[{{\"checkpointId\":\"cp-bad\",\"recovery\":\"bad\"}}]}}\n{ev_delta}\n"),
    )
    .unwrap();
    let with_ev = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(with_ev["/work/ev"].contains(&ev_oid));
    std::fs::remove_file(&ev_path).unwrap();

    // 5. Torn delta line appended to a cached file fails closed and evicts its stale entry.
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&jsonl_path).unwrap();
        f.write_all(b"\n{\"put\":{\"checkpointId\":\"cp-torn\"").unwrap();
    }
    assert!(store.collect_surviving_shadow_refs().await.is_none());
    assert_eq!(store.change_shadow_ref_stats().cached_files, 0);
    std::fs::write(&jsonl_path, &good_doc).unwrap();
    assert!(store.collect_surviving_shadow_refs().await.is_some());

    // 6. Corrupt same-length snapshot replacement fails closed.
    let orig_snap = std::fs::read(&snap_path).unwrap();
    std::fs::write(&snap_path, vec![b'!'; orig_snap.len()]).unwrap();
    assert!(store.collect_surviving_shadow_refs().await.is_none());
    std::fs::write(&snap_path, &orig_snap).unwrap();
    assert!(store.collect_surviving_shadow_refs().await.is_some());

    // 7. Unreadable previously cached file fails closed instead of returning cached refs.
    {
        #[cfg(windows)]
        let guard = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).write(true).share_mode(0x4).open(&jsonl_path).unwrap()
        };
        #[cfg(unix)]
        let (orig_mode, skip) = {
            use std::os::unix::fs::PermissionsExt;
            let orig = std::fs::metadata(&jsonl_path).unwrap().permissions().mode();
            std::fs::set_permissions(&jsonl_path, std::fs::Permissions::from_mode(0o000)).unwrap();
            (orig, std::fs::File::open(&jsonl_path).is_ok())
        };
        #[cfg(not(unix))]
        let skip = false;
        if !skip {
            assert!(store.collect_surviving_shadow_refs().await.is_none(), "unreadable cached file must fail closed");
        }
        #[cfg(windows)]
        drop(guard);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&jsonl_path, std::fs::Permissions::from_mode(orig_mode)).unwrap();
        }
    }

    // 8. Symlinks are ignored (matching directory listing `is_file`), and replaced directories are pruned.
    #[cfg(unix)]
    {
        let target = data.path().join("outside.jsonl");
        std::fs::write(&target, r#"{bad"#).unwrap();
        let link = dir.join("link.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(store.collect_surviving_shadow_refs().await.is_some());
        std::fs::remove_file(&link).unwrap();
    }

    // 9. Mid-scan mutation hooks fail closed and never publish stale refs for either changes or snapshots.
    let race_oid = hex_oid("a5555555", 5);
    let race_path = dir.join(format!("{}.jsonl", session_hash("s-race")));
    std::fs::write(&race_path, changes_doc_line("s-race", vec![recovery_turn_value("cp-1", "/work/race", &oid_good, &oid_good, 256)])).unwrap();
    let fired_change = Arc::new(AtomicBool::new(false));
    let fired_change_hook = Arc::clone(&fired_change);
    let race_path_hook = race_path.clone();
    let race_delta = mixdog_js::json_stringify(&json!({
        "put": recovery_turn_value("cp-2", "/work/race", &race_oid, &race_oid, 128),
        "evict": []
    }));
    store.set_change_shadow_ref_after_scan_hook(Some(Arc::new(move |p| {
        if p == race_path_hook.as_path() && !fired_change_hook.swap(true, Ordering::SeqCst) {
            let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
            let _ = write!(f, "\n{race_delta}");
        }
    })));
    assert!(store.collect_surviving_shadow_refs().await.is_none());
    assert!(fired_change.load(Ordering::SeqCst));
    store.set_change_shadow_ref_after_scan_hook(None);
    let after_change_race = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(after_change_race["/work/race"].contains(&race_oid));

    let race_snap_oid = hex_oid("a6666666", 6);
    let race_snap_path = store_root.join(format!("{}.json", session_hash("s-race-snap")));
    assert!(store.save_turn_snapshot_record("s-race-snap", snapshot_turn_value("cp-1", "/work/race-snap", &oid_snap).as_object().unwrap()).await);
    let race_snap_body = mixdog_js::json_stringify(&json!({
        "version": 1,
        "sessionId": "s-race-snap",
        "turns": [
            snapshot_turn_value("cp-1", "/work/race-snap", &oid_snap),
            snapshot_turn_value("cp-2", "/work/race-snap", &race_snap_oid)
        ],
        "sessionScopes": []
    }));
    let fired_snap = Arc::new(AtomicBool::new(false));
    let fired_snap_hook = Arc::clone(&fired_snap);
    let race_snap_hook = race_snap_path.clone();
    store.set_snapshot_shadow_ref_after_scan_hook(Some(Arc::new(move |p| {
        if p == race_snap_hook.as_path() && !fired_snap_hook.swap(true, Ordering::SeqCst) {
            std::fs::write(p, &race_snap_body).unwrap();
        }
    })));
    assert!(store.collect_surviving_shadow_refs().await.is_none());
    assert!(fired_snap.load(Ordering::SeqCst));
    store.set_snapshot_shadow_ref_after_scan_hook(None);
    let after_snap_race = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert!(after_snap_race["/work/race-snap"].contains(&race_snap_oid));

    let last = dir.join("zz-last.jsonl");
    let new_path = dir.join("zz-new.jsonl");
    for changed in [race_snap_path, new_path] {
        let trigger = last.clone();
        let replacement = std::fs::read(&race_path).unwrap();
        std::fs::write(&last, &replacement).unwrap();
        let target = changed.clone();
        store.set_change_shadow_ref_after_scan_hook(Some(Arc::new(move |path| {
            if path == trigger {
                std::fs::write(&target, b"{}").unwrap();
            }
        })));
        assert!(store.collect_surviving_shadow_refs().await.is_none(), "a late write to {} escaped the survivor scan", changed.display());
        store.set_change_shadow_ref_after_scan_hook(None);
        std::fs::remove_file(changed).unwrap();
        std::fs::remove_file(&last).unwrap();
    }
}

/// Shadow-ref cache strictly obeys file-count and byte limits and avoids LRU thrashing when a
/// directory exceeds the configured file cap.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shadow_ref_cache_is_bounded_and_scan_resistant() {
    let data = tempfile::tempdir().unwrap();
    let dir = changes_dir(data.path());
    std::fs::create_dir_all(&dir).unwrap();
    let store = store_in(data.path());

    for i in 0..6 {
        let oid = hex_oid("c0000001", i);
        let doc = changes_doc_line(&format!("s-{i}"), vec![recovery_turn_value("cp-1", &format!("/work/cap-{i}"), &oid, &oid, 512)]);
        std::fs::write(dir.join(format!("{i}.jsonl")), doc).unwrap();
    }
    store.set_change_shadow_ref_cache_limits(4, 64 * 1024);

    assert!(store.collect_surviving_shadow_refs().await.is_some());
    assert_eq!(store.change_shadow_ref_stats().parses, 6);
    assert_eq!(store.change_shadow_ref_stats().cached_files, 4);

    // Only the 2 uncached files are reparsed on consecutive scans (no LRU thrash of 0..=3).
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    assert_eq!(store.change_shadow_ref_stats().parses, 8);
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    assert_eq!(store.change_shadow_ref_stats().parses, 10);

    // Removing a cached file frees its slot for `4.jsonl`, leaving only `5.jsonl` uncached.
    std::fs::remove_file(dir.join("0.jsonl")).unwrap();
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    assert_eq!(store.change_shadow_ref_stats().parses, 12);
    assert_eq!(store.change_shadow_ref_stats().cached_files, 4);
    assert!(store.collect_surviving_shadow_refs().await.is_some());
    assert_eq!(store.change_shadow_ref_stats().parses, 13);

    // A single entry larger than the byte budget is never cached yet still returned accurately.
    for i in 1..6 {
        std::fs::remove_file(dir.join(format!("{i}.jsonl"))).unwrap();
    }
    let many_records: Vec<Value> = (0..100)
        .map(|i| {
            let oid = hex_oid("d0000001", i);
            recovery_turn_value(&format!("cp-{i}"), "/work/huge", &oid, &oid, 0)
        })
        .collect();
    std::fs::write(dir.join("huge.jsonl"), changes_doc_line("s-huge", many_records)).unwrap();
    store.set_change_shadow_ref_cache_limits(64, 512);
    let huge = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert_eq!(huge["/work/huge"].len(), 100);
    assert_eq!(store.change_shadow_ref_stats().cached_files, 0);
    assert_eq!(store.change_shadow_ref_stats().resident_bytes, 0);

    // Tight byte cap holds a bounded prefix without ever exceeding `max_bytes`.
    std::fs::remove_file(dir.join("huge.jsonl")).unwrap();
    for i in 0..10 {
        let recs: Vec<Value> = (0..20)
            .map(|j| {
                let oid = hex_oid(&format!("d1{i:06x}"), j);
                recovery_turn_value(&format!("cp-{j}"), &format!("/work/b-{i}"), &oid, &oid, 0)
            })
            .collect();
        std::fs::write(dir.join(format!("b-{i}.jsonl")), changes_doc_line(&format!("s-b-{i}"), recs)).unwrap();
    }
    store.set_change_shadow_ref_cache_limits(64, 6144);
    let bounded = flatten_ref_oids(&store.collect_surviving_shadow_refs().await.unwrap());
    assert_eq!(bounded.len(), 10);
    let b_stats = store.change_shadow_ref_stats();
    assert!(b_stats.cached_files > 0 && b_stats.cached_files < 10, "expected partial bounded cache, got {}", b_stats.cached_files);
    assert!(b_stats.resident_bytes <= 6144, "resident bytes {} exceeded cap 6144", b_stats.resident_bytes);
}

/// End-to-end consecutive last-owner `purge_session_checkpoints` calls across distinct shadow
/// directories parse surviving change histories only once, reclaim unreferenced shadow dirs, and
/// immediately detect a newly planted untracked survivor without reparsing older cached histories.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consecutive_last_owner_purges_reuse_surviving_shadow_refs_end_to_end() {
    use mixdog_core_api::turn_review::CallChange;
    use mixdog_core_api::turn_review::ReviewContent;
    use mixdog_core_api::turn_review::TurnOpen;
    use mixdog_core_api::turn_review::TurnReviewApi;

    use super::shadow::SHADOW_OWNERSHIP_FILE;
    use super::store::session_hash;
    use super::testing::review_at;
    use super::tests::copy_tree;
    use super::tests::plain;
    use super::tests::seeded_git_repo_template;

    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let data = base.join("data");
    let review = review_at(&data);
    let template = seeded_git_repo_template("purge-shadow-ref-cache", true, &[("a.txt", b"one\n")]).join("repo");

    let mut ws_texts = Vec::new();
    for i in 0..4 {
        let ws = base.join(format!("ws-{i}"));
        copy_tree(&template, &ws);
        let ws_text = plain(&ws);
        let sid = format!("s-{i}");
        let tok = review.begin_turn(&ws_text, &sid, TurnOpen { checkpoint_id: format!("cp-{i}") }).await.unwrap();
        let after = format!("edit-{i}\n");
        std::fs::write(ws.join("a.txt"), after.as_bytes()).unwrap();
        let change = CallChange {
            path: plain(&ws.join("a.txt")),
            new_path: None,
            before: ReviewContent::bytes(b"one\n".to_vec()),
            after: ReviewContent::bytes(after.into_bytes()),
        };
        review.record_tool_changes(&sid, &ws_text, vec![change]).await;
        assert!(review.complete_turn(&sid, Some(&tok)).await);
        let rx =
            review.inner.tracker_of(&sid).and_then(|t| t.start_recovery()).and_then(|sr| sr.background_done.lock().unwrap_or_else(|e| e.into_inner()).clone());
        if let Some(mut rx) = rx {
            let _ = rx.wait_for(|done| *done).await;
        }
        ws_texts.push(ws_text);
    }
    review.inner.baselines.settle().await;
    drop(review);

    let store_root = data.join("turn-snapshots");
    let c_dir = changes_dir(&data);
    assert_eq!(shadow_dirs_in(&data).len(), 4);
    for i in 0..4 {
        assert!(c_dir.join(format!("{}.jsonl", session_hash(&format!("s-{i}")))).is_file());
    }
    let s3_snap: Value = serde_json::from_slice(&std::fs::read(store_root.join(format!("{}.json", session_hash("s-3")))).unwrap()).unwrap();
    let live_tree = s3_snap["turns"][0]["baselineTree"].as_str().unwrap().to_owned();

    const SURVIVORS: usize = 40;
    for i in 0..SURVIVORS {
        let sid = format!("surv-{i}");
        let oid = hex_oid("f0000001", i);
        let doc = changes_doc_line(&sid, vec![recovery_turn_value("cp-s", &format!("/work/unrelated-{i}"), &oid, &oid, 32 * 1024)]);
        std::fs::write(c_dir.join(format!("{}.jsonl", session_hash(&sid))), doc).unwrap();
    }

    let restarted = review_at(&data);
    restarted.purge_session_checkpoints("s-0").await.unwrap();
    assert_eq!(shadow_dirs_in(&data).len(), 3);
    assert_eq!(restarted.inner.store.change_shadow_ref_stats().parses, SURVIVORS + 3);
    assert_eq!(restarted.inner.store.change_shadow_ref_stats().cached_files, SURVIVORS + 3);

    restarted.purge_session_checkpoints("s-1").await.unwrap();
    assert_eq!(shadow_dirs_in(&data).len(), 2);
    assert_eq!(restarted.inner.store.change_shadow_ref_stats().parses, SURVIVORS + 3);
    assert_eq!(restarted.inner.store.change_shadow_ref_stats().cached_files, SURVIVORS + 2);

    restarted.purge_session_checkpoints("s-2").await.unwrap();
    assert_eq!(shadow_dirs_in(&data).len(), 1);
    assert_eq!(restarted.inner.store.change_shadow_ref_stats().parses, SURVIVORS + 3);
    assert_eq!(restarted.inner.store.change_shadow_ref_stats().cached_files, SURVIVORS + 1);

    // Plant an untracked surviving change record referencing `s-3`'s live tree before purging `s-3`.
    let late_doc = changes_doc_line("s-late", vec![recovery_turn_value("cp-late", &ws_texts[3], &live_tree, &live_tree, 128)]);
    std::fs::write(c_dir.join(format!("{}.jsonl", session_hash("s-late"))), late_doc).unwrap();

    restarted.purge_session_checkpoints("s-3").await.unwrap();
    let kept = shadow_dirs_in(&data);
    assert_eq!(kept.len(), 1, "shadow dir referenced by newly planted untracked survivor must be preserved");
    let manifest: Value = serde_json::from_slice(&std::fs::read(kept[0].join(SHADOW_OWNERSHIP_FILE)).unwrap()).unwrap();
    assert_eq!(manifest["legacyTainted"], Value::Bool(true));
    assert_eq!(restarted.inner.store.change_shadow_ref_stats().parses, SURVIVORS + 4);
    assert_eq!(restarted.inner.store.change_shadow_ref_stats().cached_files, SURVIVORS + 1);
}
