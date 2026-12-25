//! Elevation approval, the stoppable list, a stalled turn's reap and covered commands.

use super::*;

fn elevation_commands() -> Vec<(String, String)> {
    let message = |rule: &str| {
        format!(
            "Error: command requires user approval for elevation — Command requests elevated privileges [rule elevation: \"{rule}\"]; no approval was granted for this call"
        )
    };
    [
        ("Start-Process powershell -Verb RunAs", "Start-Process powershell -Verb RunAs"),
        ("start-process notepad -verb runas", "start-process notepad -verb runas"),
        ("Start-Process notepad -Verb:RunAs", "Start-Process notepad -Verb:RunAs"),
        ("Start-Process notepad -Verb:'RunAs'", "Start-Process notepad -Verb:RunAs"),
        ("Start-Process notepad -Verb:\"RunAs\"", "Start-Process notepad -Verb:RunAs"),
        ("Start-Process notepad -Verb 'RunAs'", "Start-Process notepad -Verb RunAs"),
    ]
    .into_iter()
    .map(|(command, matched)| (command.to_owned(), message(matched)))
    .collect()
}

/// An elevation request is refused with its rule when the runtime does not approve the call, and runs when it does
/// (the default: the OS prompt).
#[tokio::test]
async fn an_unapproved_elevation_is_refused_with_its_rule_and_never_spawned() {
    let commands = elevation_commands();
    assert_eq!(commands.len(), 6);
    let rig = rig_with(Arc::new(RefuseElevation));
    for (i, (command, message)) in commands.iter().enumerate() {
        let err = rig.shell.call(&ctx(&rig, &format!("e{i}")), serde_json::json!({"command": command, "background": true})).await.unwrap_err();
        assert_eq!(err.message_for_model, message.replacen("Error: ", "Error: [shell-tool-failed] ", 1), "{command:?}");
    }
    assert!(rig.processes.senders.lock().unwrap().is_empty());

    let rig = rig_with(Arc::new(OsPromptElevation));
    for (i, (command, _)) in commands.iter().enumerate() {
        let out = body(rig.shell.call(&ctx(&rig, &format!("e{i}")), serde_json::json!({"command": command, "background": true})).await);
        assert!(!out.contains("requires user approval"), "{command:?}: {out}");
        assert!(out.contains("\nstarted in the background") || out.starts_with("[exit code: 0]"), "{command:?}: {out}");
    }
}

#[tokio::test]
async fn a_real_echo_answers_its_exit_code_and_its_output() {
    let rig = real_rig();
    let text = body(rig.shell.call(&ctx(&rig, "r1"), serde_json::json!({"command": "echo golden-out"})).await);
    assert_eq!(text, "[exit code: 0]\n\ngolden-out\n");
}

/// A shell that has completed leaves the stoppable list, and stopping it answers how it ended and
/// cancels nothing.
#[tokio::test]
async fn a_completed_shell_leaves_the_stoppable_list_and_its_stop_says_how_it_ended() {
    let rig = rig();
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    let owner = ThreadId::from("sess_b");
    background_of(&rig, "b", owner.as_str(), "sleep 100").await;
    rig.shell
        .call(
            &{
                let mut c = ctx(&rig, "d");
                c.thread_id = owner.clone();
                c
            },
            serde_json::json!({"command": "echo done-out", "background": true}),
        )
        .await
        .unwrap();
    let ids = |control: &ShellControl| control.list_stoppable(&owner).into_iter().map(|job| job.task_id).collect::<Vec<_>>();
    // Listed in the order they started.
    assert_eq!(ids(&control), ["task-b", "task-d"]);
    let handle = rig.runtime.get(&owner, "task-d").unwrap().handle.clone();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    rig.runtime.get(&owner, "task-d").unwrap().settled().await;
    assert_eq!(ids(&control), ["task-b"]);
    let answer = control.stop_job(&owner, "task-d").await;
    assert_eq!(answer, serde_json::json!({"error": "task already completed: task-d", "finished": true, "stopped": false}));
}

/// The watchdog's stop of a turn ends the shells the turn started (at or after its ask, its own session's only)
/// without waiting, and the handoff splits them into confirmed gone and still stopping. A kill that cannot be sent is an
/// unconfirmed kill.
#[tokio::test]
async fn a_stalled_turns_reap_stops_and_splits_the_shells_of_the_turn() {
    use std::sync::atomic::Ordering::SeqCst;
    let names =
        |value: &JsonValue| -> std::collections::BTreeSet<String> { value.as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_owned()).collect() };
    // Four jobs of the turn's session started 20 s, 3 s, 1 s and 0 s before the clock's reading, and one of another session.
    let jobs = serde_json::json!([
        {"id": "old", "startedOffset": -20000}, {"id": "mine-a", "startedOffset": -3000}, {"id": "mine-b", "startedOffset": -1000},
        {"id": "mine-c", "startedOffset": 0}, {"id": "theirs", "startedOffset": -1000, "session": "sess_other"}
    ]);
    let cases = serde_json::json!([
        {"name": "a confirmed kill is stopped", "kill": "confirmed", "askOffset": -5000, "stopped": ["mine-a", "mine-b", "mine-c"], "stopping": [], "cancelled": ["mine-a", "mine-b", "mine-c"]},
        {"name": "an unconfirmed kill is still stopping", "kill": "unconfirmed", "askOffset": -5000, "stopped": [], "stopping": ["mine-a", "mine-b", "mine-c"], "cancelled": ["mine-a", "mine-b", "mine-c"]},
        {"name": "a job without a kill outcome is stopped once gone", "kill": "none", "askOffset": -5000, "stopped": ["mine-a", "mine-b", "mine-c"], "stopping": [], "cancelled": ["mine-a", "mine-b", "mine-c"]},
        {"name": "a turn that started after every job stops none", "kill": "confirmed", "askOffset": 1000, "stopped": [], "stopping": [], "cancelled": []},
        {"name": "a turn that started before every job stops all of its session", "kill": "confirmed", "askOffset": -100000, "stopped": ["old", "mine-a", "mine-b", "mine-c"], "stopping": [], "cancelled": ["old", "mine-a", "mine-b", "mine-c"]},
    ]);
    for case in cases.as_array().unwrap() {
        let case = &{
            let mut case = case.clone();
            case["session"] = "sess_turn".into();
            case["jobs"] = jobs.clone();
            case
        };
        let name = case["name"].as_str().unwrap();
        let rig = rig();
        let clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut config = rig.runtime.config.clone_for_test();
        config.now_ms = {
            let clock = clock.clone();
            Arc::new(move || clock.load(SeqCst))
        };
        let runtime = ExecRuntime::new(config);
        let shell = ShellTool::new(runtime.clone());
        let control = ShellControl::new(runtime.clone(), rig.manager.clone());
        let owner = ThreadId::from(case["session"].as_str().unwrap());
        let now = 1_000_000_i64;
        for job in case["jobs"].as_array().unwrap() {
            clock.store((now + job["startedOffset"].as_i64().unwrap()) as u64, SeqCst);
            let mut call = ctx(&rig, job["id"].as_str().unwrap());
            call.thread_id = ThreadId::from(job["session"].as_str().unwrap_or(owner.as_str()));
            shell.call(&call, serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
        }
        rig.processes.refuse_kill.store(case["kill"] == "unconfirmed", SeqCst);
        control.reap_since(&owner, (now + case["askOffset"].as_i64().unwrap()) as u64);
        let reaped = names(&case["cancelled"]);
        if case["kill"] != "unconfirmed" {
            for id in &reaped {
                let job = runtime.get(&owner, &format!("task-{id}")).unwrap();
                job.settled().await;
            }
        }
        for job in case["jobs"].as_array().unwrap() {
            let id = job["id"].as_str().unwrap();
            let session = ThreadId::from(job["session"].as_str().unwrap_or(owner.as_str()));
            let running = runtime.get(&session, &format!("task-{id}")).unwrap().is_running();
            let held = control.tasks().get(&format!("task-{id}")).unwrap().termination_unconfirmed;
            assert_eq!(!(running && !held), reaped.contains(id), "{name}: {id} stopped or held");
        }
        let (stopped, stopping) = control.take_reaped(&owner);
        let strip = |ids: Vec<String>| ids.into_iter().map(|id| id.trim_start_matches("task-").to_owned()).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(strip(stopped), names(&case["stopped"]), "{name}: stopped");
        assert_eq!(strip(stopping), names(&case["stopping"]), "{name}: stopping");
        assert!(control.take_reaped(&owner).0.is_empty(), "{name}: the list is handed out once");
    }
}

#[tokio::test]
async fn reaped_metadata_releases_on_owner_end_and_expiry() {
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering::SeqCst;

    let empty: (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let wait = std::time::Duration::from_secs(5);

    let base = rig();
    let now = Arc::new(AtomicU64::new(golden_ms()));
    let mut config = base.runtime.config.clone_for_test();
    let task_clock = now.clone();
    config.tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(Strips(tokio::sync::watch::channel(0u64).0)), move || task_clock.load(SeqCst)));
    let rt_clock = now.clone();
    config.now_ms = Arc::new(move || rt_clock.load(SeqCst));
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    let control = ShellControl::new(runtime.clone(), base.manager.clone());

    let closed_owner = ThreadId::from("sess_reaped_closed");
    let active_worker = ThreadId::from("sess_reaped_worker");
    let idle_owner = ThreadId::from("sess_reaped_idle");
    let held_owner = ThreadId::from("sess_reaped_held");
    let race_close = ThreadId::from("sess_reaped_race_close");
    let race_exp = ThreadId::from("sess_reaped_race_exp");
    let ask_ms = golden_ms();

    for (call_id, owner) in
        [("rc", &closed_owner), ("rw", &active_worker), ("ri", &idle_owner), ("rh", &held_owner), ("rclose", &race_close), ("rexp", &race_exp)]
    {
        let mut call = ctx(&base, call_id);
        call.thread_id = owner.clone();
        shell.call(&call, serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    }

    control.reap_since(&closed_owner, ask_ms);
    control.reap_since(&active_worker, ask_ms);
    control.reap_since(&idle_owner, ask_ms);
    for (owner, id) in [(&closed_owner, "task-rc"), (&active_worker, "task-rw"), (&idle_owner, "task-ri")] {
        let job = runtime.get(owner, id).unwrap();
        mixdog_rt::time::timeout(wait, job.settled()).await.expect("reaped job settles");
    }

    base.processes.refuse_kill.store(true, SeqCst);
    control.reap_since(&held_owner, ask_ms);
    control.reap_since(&held_owner, ask_ms);
    base.processes.refuse_kill.store(false, SeqCst);
    assert!(control.hold("task-rh").is_some(), "unconfirmed reap holds the job");

    // 1. Owner close clears stale reaped metadata while preserving another owner's handoff.
    control.cancel_owned(&closed_owner);
    assert!(control.tasks().get("task-rc").unwrap().owner_closed);
    assert_eq!(control.take_reaped(&closed_owner), empty, "closing an owner must release stale reaped metadata");
    assert_eq!(control.take_reaped(&active_worker), (vec!["task-rw".to_owned()], Vec::<String>::new()));
    assert_eq!(control.take_reaped(&active_worker), empty);

    // 2. Concurrent close during an in-flight reap cannot strand a newly noted ID.
    let inflight_close = runtime.begin_reap(&race_close);
    let race_close_job = runtime.get(&race_close, "task-rclose").unwrap();
    control.cancel_owned(&race_close);
    mixdog_rt::time::timeout(wait, race_close_job.settled()).await.expect("closed race job settles");
    inflight_close.finish(vec!["task-rclose".to_owned()]);
    assert_eq!(control.take_reaped(&race_close), empty, "in-flight reap finishing after owner close must not strand ID");

    // 3. Retention expiry prunes unclosed-owner stale IDs and refuses late notes for expired jobs,
    //    while keeping unconfirmed holds reportable.
    let inflight_exp = runtime.begin_reap(&race_exp);
    let race_exp_job = runtime.get(&race_exp, "task-rexp").unwrap();
    assert_eq!(control.stop_job(&race_exp, "task-rexp").await, serde_json::json!({ "stopped": true }));
    mixdog_rt::time::timeout(wait, race_exp_job.settled()).await.expect("stopped race job settles");

    let finished = control.tasks().get("task-ri").unwrap().finished_at_ms.unwrap().max(control.tasks().get("task-rexp").unwrap().finished_at_ms.unwrap());
    now.store(finished + mixdog_spawn::tasks::FINISHED_RETENTION_MS + 1, SeqCst);
    assert!(runtime.get(&idle_owner, "task-ri").is_none());
    assert!(runtime.get(&race_exp, "task-rexp").is_none());
    assert_eq!(control.take_reaped(&idle_owner), empty, "expiring an unclosed owner's reaped job must prune stale metadata");
    inflight_exp.finish(vec!["task-rexp".to_owned()]);
    assert_eq!(control.take_reaped(&race_exp), empty, "in-flight reap finishing after expiry must not strand ID");

    assert!(control.hold("task-rh").is_some(), "unconfirmed hold outlives retention");
    assert_eq!(control.take_reaped(&held_owner), (Vec::<String>::new(), vec!["task-rh".to_owned(), "task-rh".to_owned()]));

    // 4. Closing an owner with an unconfirmed hold releases stale reaped metadata and blocks late re-noting,
    //    while keeping the orphaned hold intact until terminated.
    base.processes.refuse_kill.store(true, SeqCst);
    control.reap_since(&held_owner, ask_ms);
    control.cancel_owned(&held_owner);
    assert_eq!(control.take_reaped(&held_owner), empty, "closing an owner with an unconfirmed hold releases stale reaped metadata");
    assert!(control.hold("task-rh").is_some(), "unconfirmed hold survives owner close");
    assert!(control.tasks().get("task-rh").unwrap().owner_closed);
    control.reap_since(&held_owner, ask_ms);
    assert_eq!(control.take_reaped(&held_owner), empty, "late reap after owner close must not re-note closed-owner job");

    base.processes.refuse_kill.store(false, SeqCst);
    let held_job = runtime.get(&held_owner, "task-rh").unwrap();
    control.cancel_owned(&held_owner);
    mixdog_rt::time::timeout(wait, held_job.settled()).await.expect("held job settles on retry close");
}

#[tokio::test]
async fn covered_shell_commands_run_and_return_output_with_advisory_note() {
    let rig = rig();
    std::fs::write(rig.dir.path().join("notes.txt"), "alpha\nfoo bar\nomega\n").unwrap();
    std::fs::create_dir_all(rig.dir.path().join("sub")).unwrap();
    std::fs::write(rig.dir.path().join("sub/item.txt"), "hi\n").unwrap();

    let offered = Some(Arc::new(vec!["read".to_owned(), "grep".to_owned(), "list".to_owned()]));
    let make_ctx = |rig: &Rig, id: &str| {
        let mut c = ctx(rig, id);
        c.files = Arc::new(mixdog_workspace::localfs::LocalFileService::new());
        c.options.offered_tools = offered.clone();
        c
    };

    // POSIX covered commands run and return output + advisory note (never refused).
    for (id, command, out) in [
        ("c-cat", "cat notes.txt", "alpha\n"),
        ("c-head", "head -n 1 notes.txt", "alpha\n"),
        ("c-tail", "tail -n 1 notes.txt", "omega\n"),
        ("c-ls", "ls sub", "item.txt\n"),
    ] {
        let c = make_ctx(&rig, id);
        let shell = ShellTool::new(rig.runtime.clone());
        let procs = rig.processes.clone();
        let handle = ProcessHandle(format!("task-{id}"));
        let run = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": command})).await });
        procs.spawned.notified().await;
        {
            let mut senders = procs.senders.lock().unwrap();
            let (tx, seq) = senders.get_mut(&handle).unwrap();
            send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: out.as_bytes().to_vec() });
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
        let text = body(run.await.unwrap());
        assert!(text.contains(out), "{command}: missing output in {text}");
        assert!(text.contains(SHELL_FILE_READ_NOTE), "{command}: missing advisory note in {text}");
        assert!(!text.contains("Blocked: the built-in tools cover"), "{command}: unexpected refusal in {text}");
    }

    // grep also runs with the advisory note when offered.
    let grep_text = body(rig.shell.call(&make_ctx(&rig, "c-grep"), serde_json::json!({"command": "grep foo notes.txt"})).await);
    assert!(grep_text.contains(SHELL_FILE_READ_NOTE), "grep: missing advisory note in {grep_text}");
    assert!(!grep_text.contains("Blocked: the built-in tools cover"), "grep: unexpected refusal in {grep_text}");

    // PowerShell covered commands run with the advisory note.
    let ps_rig = rig_shell(mixdog_rt::testing::tokens(), Arc::new(OsPromptElevation), None, true);
    std::fs::write(ps_rig.dir.path().join("notes.txt"), "alpha\nfoo bar\n").unwrap();
    for (id, command, out) in [("ps-gc", "Get-Content notes.txt", "alpha\n"), ("ps-sls", "Select-String foo notes.txt", "notes.txt:2:foo bar\n")] {
        let c = make_ctx(&ps_rig, id);
        let shell = ShellTool::new(ps_rig.runtime.clone());
        let procs = ps_rig.processes.clone();
        let handle = ProcessHandle(format!("task-{id}"));
        let run = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": command})).await });
        procs.spawned.notified().await;
        {
            let mut senders = procs.senders.lock().unwrap();
            let (tx, seq) = senders.get_mut(&handle).unwrap();
            send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: out.as_bytes().to_vec() });
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
        let text = body(run.await.unwrap());
        assert!(text.contains(out), "{command}: missing output in {text}");
        assert!(text.contains(SHELL_FILE_READ_NOTE), "{command}: missing advisory note in {text}");
    }

    // A leading `cd` moves into cwd with its note and runs there.
    let cd_text = body(rig.shell.call(&make_ctx(&rig, "c-cd"), serde_json::json!({"command": "cd sub && echo hi"})).await);
    assert!(cd_text.contains("hi\n"), "{cd_text}");
    assert!(cd_text.contains("Moved `cd sub` into cwd."), "{cd_text}");
    assert_eq!(rig.processes.cwds.lock().unwrap().last().unwrap().as_path(), rig.dir.path().join("sub").as_path());
}
