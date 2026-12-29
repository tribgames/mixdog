//! Jobs another runtime ran: recovered, reconciled and unknown records.

use super::*;

/// The ownership record and logs of a job another runtime ran, as it left them in `rig`'s log folder.
pub(super) fn kept_job(rig: &Rig, id: &str, record: serde_json::Value, stdout: &str) {
    let jobs = rig.dir.path().join("l");
    std::fs::create_dir_all(&jobs).unwrap();
    std::fs::write(jobs.join(format!("{id}.owner.json")), record.to_string()).unwrap();
    std::fs::write(jobs.join(format!("{id}.stdout.log")), stdout).unwrap();
    std::fs::write(jobs.join(format!("{id}.stderr.log")), "").unwrap();
}

fn rig_with_kept_jobs() -> Rig {
    let rig = rig();
    let gone = std::process::id().wrapping_add(1);
    let (started, finished) = (golden_ms(), golden_ms() + 2000);
    kept_job(
        &rig,
        "task-done",
        serde_json::json!({"pid": gone, "state": "finished", "background": true, "ownerSessionId": "t", "command": "echo DONE", "cwd": "/w",
            "startedAtMs": started, "status": "completed", "exitCode": 0, "timedOut": false, "signal": null, "error": null, "finishedAtMs": finished}),
        "DONE\n",
    );
    kept_job(
        &rig,
        "task-live",
        serde_json::json!({"pid": gone, "state": "running", "background": true, "ownerSessionId": "t", "command": "sleep 9", "cwd": "/w", "startedAtMs": started}),
        "",
    );
    kept_job(&rig, "task-fg", serde_json::json!({"pid": gone, "state": "finished"}), "FG\n");
    rig
}

#[tokio::test]
async fn an_ended_job_another_runtime_ran_reads_as_recovered_and_cannot_be_cancelled() {
    let rig = rig_with_kept_jobs();
    let c = ctx(&rig, "c1");
    let read = body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-done"})).await);
    assert!(
        read.starts_with("background task\ntask_id: task-done\nsurface: shell\nstatus: completed\nexit_code: 0\nstarted: 2026-01-02T03:04:05.678Z\nfinished: 2026-01-02T03:04:07.678Z\nrecovered: true\nlogs: "),
        "{read}"
    );
    assert!(read.contains("task-done.{stdout,stderr}.log\n\n[stdout]\nDONE"), "{read}");
    assert_eq!(body(rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-done"})).await), "Error: task already completed: task-done");
}

/// The short id is made from the job's own, so it still names the job after a restart, and on another PC.
#[tokio::test]
async fn a_recovered_job_answers_to_its_short_id() {
    let rig = rig_with_kept_jobs();
    let note = "<task-notification>\n<task-id>task-done</task-id>\n<status>completed</status>\n<summary>Shell task \"x\"</summary>\n</task-notification>";
    let short = mixdog_protocol::short_note::short_note(note).unwrap();
    let id = short.strip_prefix("<task id=\"").and_then(|rest| rest.split_once('"')).unwrap().0;
    assert!(id.starts_with('b') && id.len() == 7, "{id}");
    let read = body(rig.task.call(&ctx(&rig, "c1"), serde_json::json!({"action": "read", "task_id": id})).await);
    assert!(read.starts_with("background task\ntask_id: task-done\n") && read.contains("DONE"), "{read}");
}

#[tokio::test]
async fn a_job_another_runtime_left_running_can_be_neither_read_nor_controlled() {
    let rig = rig_with_kept_jobs();
    let c = ctx(&rig, "c1");
    assert_eq!(
        body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-live"})).await),
        "Error: task state is unavailable after restart: task-live"
    );
    assert_eq!(
        body(rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-live"})).await),
        "Error: task process control is unavailable after restart: task-live"
    );
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    assert_eq!(
        control.stop_job(&ThreadId::from("t"), "task-live").await,
        serde_json::json!({ "stopped": false, "error": "task process control is unavailable after restart: task-live" })
    );
}

/// What an earlier runtime may have left running keeps its session's TEMP: every record that does not say the tree is gone.
#[tokio::test]
async fn the_commands_an_earlier_runtime_may_have_left_are_told_with_their_owner_and_folder() {
    let rig = rig();
    let record = |pid: u32, gone: serde_json::Value| serde_json::json!({"pid": pid, "ownerSessionId": "t", "state": "finished", "processTreeGone": gone});
    kept_job(&rig, "task-gone", record(11, true.into()), "");
    kept_job(&rig, "task-left", record(12, false.into()), "");
    kept_job(&rig, "task-cut", serde_json::json!({"pid": 13, "ownerSessionId": "u", "cwd": "/work"}), "");
    let mut left = rig.runtime.earlier_commands(&|_| true, &CancellationToken::new()).await.expect("the records read");
    left.sort_by_key(|(_, pid, _)| *pid);
    assert_eq!(left, [(ThreadId::from("t"), 12, String::new()), (ThreadId::from("u"), 13, "/work".to_owned())]);
    let left = rig.runtime.earlier_commands(&|pid| pid == 13, &CancellationToken::new()).await.expect("the records read");
    assert_eq!(left.len(), 1, "of those that still run");
}

#[tokio::test]
async fn a_foreground_record_and_another_threads_job_are_unknown() {
    let rig = rig_with_kept_jobs();
    let c = ctx(&rig, "c1");
    assert_eq!(body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-fg"})).await), "Error: task not found: task-fg");
    let mut other = ctx(&rig, "c2");
    other.thread_id = ThreadId::from("other");
    assert_eq!(body(rig.task.call(&other, serde_json::json!({"action": "read", "task_id": "task-done"})).await), "Error: task not found: task-done");
}

#[tokio::test]
async fn the_list_shows_the_threads_recovered_jobs() {
    let rig = rig_with_kept_jobs();
    let record = |command: &str, description: serde_json::Value| serde_json::json!({"pid": 1, "state": "running", "background": true, "ownerSessionId": "t", "command": command, "description": description, "cwd": "/w", "startedAtMs": golden_ms()});
    let script = "python3 - <<'EOF'\nprint(1)\nEOF";
    kept_job(&rig, "task-said", record(script, "Read the usage table".into()), "");
    kept_job(&rig, "task-script", record(script, JsonValue::Null), "");
    let c = ctx(&rig, "c1");
    let listed = body(rig.task.call(&c, serde_json::json!({"action": "list"})).await);
    let mut lines: Vec<&str> = listed.lines().collect();
    lines[2..].sort_unstable();
    assert_eq!(
        lines,
        [
            "background tasks: 0",
            "[recovered shell tasks]",
            "- task-done shell completed recovered=true label=echo DONE",
            "- task-live shell state-unavailable recovered=true label=sleep 9",
            "- task-said shell state-unavailable recovered=true label=Read the usage table",
            "- task-script shell state-unavailable recovered=true label=python3 -",
        ]
    );
}

#[tokio::test]
async fn a_background_job_a_gone_runtime_left_running_ends_as_failed_and_its_owner_is_told() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let (gone, live) = (std::process::id().wrapping_add(1), std::process::id().wrapping_add(2));
    let running = |pid: u32, command: &str| serde_json::json!({"pid": pid, "state": "running", "background": true, "ownerSessionId": "t", "command": command, "cwd": "/w", "startedAtMs": golden_ms()});
    kept_job(&rig, "task-lost~3", running(gone, "ping -n 300 host"), "Reply from host\n");
    kept_job(&rig, "task-elsewhere", running(live, "sleep 9"), "");
    kept_job(&rig, "task-fg", serde_json::json!({"pid": gone, "state": "running"}), "");
    let alive: Arc<dyn Fn(u32) -> bool + Send + Sync> = Arc::new(move |pid: u32| pid == live);

    rig.runtime.reconcile_lost_jobs(alive.clone()).await;
    let notices = told.0.lock().unwrap().clone();
    assert_eq!(notices.len(), 1, "{notices:?}");
    let (owner, what, text) = &notices[0];
    assert_eq!((owner.as_str(), what.as_str()), ("t", "shell/task-lost~3/failed"));
    assert!(
        text.starts_with("<task-notification>\n<task-id>task-lost~3</task-id>\n<status>failed</status>\n<summary>Shell task \"ping -n 300 host\"</summary>"),
        "{text}"
    );
    assert!(text.contains("[stdout]\nReply from host"), "{text}");
    assert!(
        text.ends_with("<error>daemon restarted while this shell task was running; its outcome was lost. Re-run the command if the result is still needed.</error>\n</task-notification>"),
        "{text}"
    );
    let read = body(rig.task.call(&ctx(&rig, "c1"), serde_json::json!({"action": "read", "task_id": "task-lost~3"})).await);
    assert!(
        read.contains("\nstatus: failed\n")
            && read.contains("\nerror: daemon restarted while this shell task was running;")
            && read.contains("\nrecovered: true\n"),
        "{read}"
    );
    assert_eq!(
        body(rig.task.call(&ctx(&rig, "c2"), serde_json::json!({"action": "read", "task_id": "task-elsewhere"})).await),
        "Error: task state is unavailable after restart: task-elsewhere"
    );

    rig.runtime.reconcile_lost_jobs(alive).await;
    assert_eq!(told.0.lock().unwrap().len(), 1, "an ended job is told once");
}

fn shell_work(task: &str, operation: &str) -> mixdog_core_api::work_provenance::LaunchProvenance {
    mixdog_core_api::work_provenance::LaunchProvenance {
        task_id: task.into(),
        kind: mixdog_core_api::work_provenance::WorkKind::ShellJob,
        origin_thread: "t".into(),
        turn_id: Some("turn-1".into()),
        tool_call_id: None,
        parent_task_id: None,
        operation: Some(operation.into()),
        label: None,
        worker_session_id: None,
        worker_turn_id: None,
        queued_id: None,
        owns_worker_session: false,
        promoted: false,
        has_survivors: false,
        awaited: false,
        host_pid: 0,
        runtime_id: String::new(),
        state: mixdog_core_api::work_provenance::WorkState::Admitted,
        admitted_at_ms: 1_000,
        settled_at_ms: None,
        completion_qid: None,
    }
}

/// An earlier run's command had ended by the time a run after that one was first at work; one a later run still saw alive had not, so
/// what its owner did in that run was not after its end.
#[tokio::test]
async fn a_command_a_later_run_saw_alive_had_not_ended_before_it() {
    use super::super::wake::EndNotices;
    use mixdog_core_api::work_provenance::WorkProvenance;

    let rig = rig_full(Arc::new(OsPromptElevation), Some(Arc::new(super::log_folder::Later::default())));
    let path = rig.dir.path().join("work-provenance.json");
    let run = async |task: &str, at: u64| {
        let provenance = mixdog_store::work_provenance::WorkProvenanceStore::open(path.clone(), rig.tokens.durability_io).await.unwrap();
        drop(provenance.admit(mixdog_core_api::work_provenance::LaunchProvenance { admitted_at_ms: at, ..shell_work(task, "shell") }).await.unwrap());
        let runtime = ExecRuntime::new(rig.runtime.config.clone_for_test());
        runtime.set_provenance(provenance.clone());
        (provenance, runtime)
    };
    let (first, _) = run("task-one", 1_000).await;
    let (gone, live) = (std::process::id().wrapping_add(1), std::process::id().wrapping_add(2));
    let left = |pid: u32| {
        serde_json::json!({"pid": pid, "clientHostPid": gone, "runtimeId": first.runtime_id(), "state": "running", "background": true,
            "ownerSessionId": "t", "command": "x", "startedAtMs": 1_000})
    };
    kept_job(&rig, "task-cut", left(gone), "");
    kept_job(&rig, "task-runs", left(live), "");
    run("task-two", 2_000).await;
    let (_, third) = run("task-three", golden_ms() + 1).await;
    third.reconcile_lost_jobs(Arc::new(move |pid| pid == live)).await;
    assert_eq!(third.ended_before("task-cut"), Some(2_000));
    let (_, fourth) = run("task-four", golden_ms() + 2).await;
    fourth.reconcile_lost_jobs(Arc::new(|_| false)).await;
    assert_eq!(["task-cut", "task-runs"].map(|task| (fourth.of_earlier_run(task), fourth.ended_before(task))), [(true, Some(2_000)), (true, None)]);

    // Settled untold, it does not read as one that ended just now.
    fourth.end_passed("task-cut", 2_000);
    let ended = async {
        while fourth.of_earlier_run("task-cut") {
            tokio::task::yield_now().await;
        }
    };
    mixdog_rt::time::timeout(std::time::Duration::from_secs(20), ended).await.expect("settled");
    let record = || std::fs::read_to_string(rig.dir.path().join("l").join("task-cut.owner.json")).unwrap_or_default();
    while !record().contains(r#""state":"finished""#) {
        tokio::task::yield_now().await;
    }
    assert!(record().contains(r#""finishedAtMs":2000"#), "{}", record());
}

/// Every shell job an earlier runtime left holds its launcher's turn loop until the restart's reconcile has decided it: a lost
/// one is told and let go, and one that waited for capacity and never started (no record of a process) is let go too. One still
/// alive holds on until a later probe finds its process gone: its owner is told as of a lost one, once, and then it is let go.
#[tokio::test]
async fn the_restart_reconcile_holds_a_shell_job_an_earlier_runtime_left_while_its_process_lives() {
    use mixdog_core_api::work_provenance::WorkProvenance;

    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let durability = mixdog_rt::testing::tokens().durability_io;
    let path = rig.dir.path().join("work-provenance.json");
    let earlier = mixdog_store::work_provenance::WorkProvenanceStore::open(path.clone(), durability).await.unwrap();
    for (task, operation) in [("task-lost", "shell"), ("task-elsewhere", "shell"), ("task-waiting", "shell-queued")] {
        drop(earlier.admit(shell_work(task, operation)).await.unwrap());
    }
    drop(earlier);
    let provenance = mixdog_store::work_provenance::WorkProvenanceStore::open(path, durability).await.unwrap();
    rig.runtime.set_provenance(provenance.clone());
    let holding = || provenance.holding("t").into_iter().map(|held| held.work.task_id).collect::<Vec<_>>();
    assert_eq!(holding(), ["task-lost", "task-elsewhere", "task-waiting"]);

    let (gone, live) = (std::process::id().wrapping_add(1), std::process::id().wrapping_add(2));
    let running = |pid: u32| serde_json::json!({"pid": pid, "state": "running", "background": true, "ownerSessionId": "t", "command": "sleep 9", "cwd": "/w", "startedAtMs": golden_ms()});
    kept_job(&rig, "task-lost", running(gone), "");
    kept_job(&rig, "task-elsewhere", running(live), "");
    let elsewhere = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let probe = elsewhere.clone();
    let released = Arc::new(tokio::sync::Notify::new());
    let tell = released.clone();
    provenance.on_release(Arc::new(move |_: &[String], _: &mixdog_core_api::work_provenance::LaunchProvenance, _: Option<u64>| tell.notify_one()));
    rig.runtime.reconcile_lost_jobs(Arc::new(move |pid: u32| pid == live && probe.load(std::sync::atomic::Ordering::SeqCst))).await;
    assert_eq!(told.0.lock().unwrap().len(), 1, "the lost one is told");
    assert_eq!(holding(), ["task-elsewhere"], "the one still alive holds on");
    let owner = ThreadId::from("t");
    provenance.set_awaited(&["task-elsewhere".to_owned()], true).await;
    let counted = || (rig.runtime.has_active(&owner, false), rig.runtime.active(&owner), rig.runtime.awaited_owners().contains(&owner));
    assert_eq!(counted(), (true, vec![("task-elsewhere".to_owned(), "sleep 9".to_owned(), 0)], true), "it counts as running, as its loop has it");
    let beyond = "started before the app restarted: its output cannot be read and it cannot be cancelled";
    let lines = rig.runtime.background_lines(std::slice::from_ref(&owner)).await.remove(0);
    assert!(lines.len() == 1 && lines[0].starts_with("task-elsewhere ") && lines[0].contains(beyond), "{lines:?}");
    assert_eq!(rig.runtime.config.tasks.thread_state("t").count, 1, "the strip counts it");
    let list = async |call: &str| body(rig.task.call(&ctx(&rig, call), serde_json::json!({"action": "list"})).await);
    let listed = list("l1").await;
    assert!(listed.contains(&format!("- task-elsewhere shell/shell running label=sleep 9 — awaited — {beyond}")), "{listed}");
    assert!(!listed.contains("state-unavailable"), "{listed}");
    assert_eq!(
        rig.runtime.held_by(&owner).await,
        Some(vec!["task-lost".to_owned(), "task-elsewhere".to_owned()]),
        "the lost one still answers a read, the other's completion is still to come"
    );

    elsewhere.store(false, std::sync::atomic::Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_millis(5_000)).await;
    while !holding().is_empty() {
        released.notified().await;
    }
    assert_eq!(counted(), (false, Vec::new(), false));
    assert_eq!(rig.runtime.background_lines(std::slice::from_ref(&owner)).await, [Vec::<String>::new()]);
    assert_eq!(rig.runtime.config.tasks.thread_state("t").count, 0);
    let listed = list("l2").await;
    assert!(listed.contains("- task-elsewhere shell failed recovered=true"), "{listed}");
    assert_eq!(provenance.released_at("task-elsewhere"), Some(golden_ms()), "let go of when a probe found its process gone");
    let told_of = || told.0.lock().unwrap().iter().map(|(owner, what, _)| format!("{owner} {what}")).collect::<Vec<_>>();
    let both = ["t shell/task-lost/failed", "t shell/task-elsewhere/failed"];
    assert_eq!(told_of(), both, "told before it was let go of");
    let text = told.0.lock().unwrap()[1].2.clone();
    assert!(text.contains("<summary>Shell task \"sleep 9\"</summary>") && text.contains("its outcome was lost"), "{text}");
    let read = body(rig.task.call(&ctx(&rig, "c1"), serde_json::json!({"action": "read", "task_id": "task-elsewhere"})).await);
    assert!(read.contains("\nstatus: failed\n"), "{read}");
    let mut held = rig.runtime.held_by(&owner).await.expect("every record settled");
    held.sort();
    assert_eq!(held, ["task-elsewhere", "task-lost"], "a read still answers for the ended ones");
    rig.runtime.reconcile_lost_jobs(Arc::new(|_: u32| false)).await;
    assert_eq!(told_of(), both, "its record says it ended: a later pass tells nothing");
}

/// A session lets go of a completion's receipt once no producer holds the execution, and the shell runtime lists what it
/// holds only when no record an earlier runtime left can still be told: a record that could not be read may be of a
/// running job, and the next start tells its owner. Listed regardless, the owner dropped the receipt of a completion
/// that start delivers again.
#[tokio::test]
async fn the_jobs_held_are_not_listed_while_a_record_an_earlier_runtime_left_could_not_be_read() {
    let rig = rig_full(Arc::new(OsPromptElevation), Some(Arc::new(Told::default())));
    let owner = ThreadId::from("t");
    let asked = {
        let (runtime, owner) = (rig.runtime.clone(), owner.clone());
        tokio::spawn(async move { runtime.held_by(&owner).await })
    };
    tokio::task::yield_now().await;
    assert!(!asked.is_finished(), "asked before the start's pass ended, the answer waits for it");
    // A record that is there and cannot be read as a file; and one a kill cut short, which is read and is no record.
    let unreadable = rig.dir.path().join("l").join("task-unreadable.owner.json");
    std::fs::create_dir_all(&unreadable).unwrap();
    std::fs::write(rig.dir.path().join("l").join("task-cut.owner.json"), r#"{"pid": 7, "state": "runn"#).unwrap();
    let alive: Arc<dyn Fn(u32) -> bool + Send + Sync> = Arc::new(|_: u32| false);
    rig.runtime.reconcile_lost_jobs(alive.clone()).await;
    assert_eq!(asked.await.unwrap(), None, "a record was not read: this runtime does not list what it holds");
    assert_eq!(rig.runtime.held_by(&owner).await, None, "and answers so at once from then on");

    std::fs::remove_dir(&unreadable).unwrap();
    rig.runtime.reconcile_lost_jobs(alive).await;
    assert_eq!(rig.runtime.held_by(&owner).await, Some(Vec::new()), "every record read and settled; the cut one is none");
}
