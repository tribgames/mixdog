//! A session's shells: stops, closes and the counts other sessions hold.

use super::*;

/// `task-tool-stop-all-shells.test.mjs` and `task-tool-stop-shell-job.test.mjs`: a session lists
/// and stops its own background shells only; the answers are the structured ones the surfaces read.
#[tokio::test]
async fn a_session_stops_only_its_own_background_shells_with_the_structured_answers() {
    let rig = rig();
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    let (owner, other) = (ThreadId::from("sess_stopall_owner"), ThreadId::from("sess_stopall_other"));
    assert!(control.list_stoppable(&owner).is_empty());
    assert_eq!(control.stop_jobs(&owner).await, serde_json::json!({ "stopped": 0, "stopping": 0 }));

    background_of(&rig, "a", owner.as_str(), "npm run dev").await;
    background_of(&rig, "b", owner.as_str(), "tail -f log").await;
    let mut described = ctx(&rig, "f");
    described.thread_id = other.clone();
    let args = serde_json::json!({"command": "sleep 999", "description": " Wait for\nthe server ", "background": true});
    rig.shell.call(&described, args).await.unwrap();
    let listed = control.list_stoppable(&owner);
    assert_eq!(listed.iter().map(|job| job.task_id.as_str()).collect::<Vec<_>>(), ["task-a", "task-b"]);
    assert_eq!(listed[0], StoppableJob { task_id: "task-a".into(), command: "npm run dev".into(), label: "npm run dev".into() });
    assert_eq!(control.list_stoppable(&other), [StoppableJob { task_id: "task-f".into(), command: "sleep 999".into(), label: "Wait for the server".into() }]);
    // Another session reads the command behind the description.
    let lines = rig.runtime.background_lines(std::slice::from_ref(&other)).await;
    assert!(lines[0][0].ends_with(": Wait for the server: sleep 999"), "{lines:?}");

    assert_eq!(control.stop_job(&owner, "  ").await, serde_json::json!({ "stopped": false, "error": "task_id is required" }));
    // Another session's job reads as unknown and keeps running.
    assert_eq!(control.stop_job(&other, "task-a").await, serde_json::json!({ "stopped": false, "error": "task not found: task-a" }));
    assert!(rig.runtime.get(&owner, "task-a").unwrap().is_running());
    assert_eq!(control.stop_job(&owner, " task-a ").await, serde_json::json!({ "stopped": true }));
    // An ended task is not a failed stop: it says how it ended.
    assert_eq!(control.stop_job(&owner, "task-a").await, serde_json::json!({ "stopped": false, "finished": true, "error": "task already cancelled: task-a" }));

    assert_eq!(control.stop_jobs(&owner).await, serde_json::json!({ "stopped": 1, "stopping": 0 }));
    assert!(rig.runtime.get(&other, "task-f").unwrap().is_running(), "another session keeps its job");
    assert!(control.list_stoppable(&owner).is_empty());
}

/// `cancelOwnedShellTrees` + `noteShellOwnerSessionClosed` (`session-close.mjs:184`): a closing
/// session's shells are killed, another session's are not, and what remains is flagged as
/// closed-owner work.
#[tokio::test]
async fn a_closing_session_kills_its_shells_and_flags_the_owner_closed() {
    let rig = rig();
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    let (owner, other) = (ThreadId::from("sess_closing"), ThreadId::from("sess_bystander"));
    background_of(&rig, "x", owner.as_str(), "sleep 100").await;
    background_of(&rig, "y", other.as_str(), "sleep 100").await;
    control.cancel_owned(&owner);
    let gone = rig.runtime.get(&owner, "task-x").unwrap();
    gone.settled().await;
    assert_eq!(gone.status(), JobStatus::Cancelled);
    assert!(rig.runtime.get(&other, "task-y").unwrap().is_running());
    assert!(control.tasks().get("task-x").unwrap().owner_closed);
    assert!(!control.tasks().get("task-y").unwrap().owner_closed);
}

/// The app's end closes every session: that kills what still runs, and lets go of what a command that ended left.
#[tokio::test]
async fn a_session_closed_by_the_apps_end_keeps_what_its_finished_commands_left() {
    use std::sync::atomic::Ordering::SeqCst;
    for app_ends in [false, true] {
        let rig = rig();
        let watch = FakeSurvivors::new(true);
        let mut config = rig.runtime.config.clone_for_test();
        config.survivors = Some(watch.clone());
        let runtime = ExecRuntime::new(config);
        let (shell, control) = (ShellTool::new(runtime.clone()), ShellControl::new(runtime.clone(), rig.manager.clone()));
        let owner = ThreadId::from("t");
        shell.call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
        let left = runtime.get(&owner, "task-s1").expect("what the command left is a task");
        if app_ends {
            runtime.leave_leftovers();
        }
        control.cancel_owned(&owner);
        if app_ends {
            tokio::task::yield_now().await;
            assert!(left.is_running() && watch.kills.load(SeqCst) == 0);
        } else {
            left.settled().await;
            assert_eq!(watch.kills.load(SeqCst), 1);
        }

        watch.nothing_left.store(true, SeqCst);
        shell.call(&ctx(&rig, "s2"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
        let running = runtime.get(&owner, "task-s2").unwrap();
        control.cancel_owned(&owner);
        running.settled().await;
        assert_eq!(running.status(), JobStatus::Cancelled);
    }
}

/// Session `t` leads `sess_agent`, and nobody leads another.
struct Leads;

#[async_trait::async_trait]
impl AgentLeads for Leads {
    async fn leads(&self, lead: &ThreadId, agent: &ThreadId) -> bool {
        (lead.as_str(), agent.as_str()) == ("t", "sess_agent")
    }
    async fn name(&self, _: &ThreadId) -> String {
        "rev".to_owned()
    }
}

/// A lead sees, reads and ends a command its agent left running, by the id the agent's report names; it reads as unknown to any
/// other session, the agent's own agents and siblings among them. The lead's read takes nothing from the agent: what the agent
/// has not read is still new to it, and its completion still comes.
#[tokio::test]
async fn a_lead_reads_and_cancels_the_shell_of_its_own_agent_and_no_other_session_does() {
    let mut rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let mut config = rig.runtime.config.clone_for_test();
    config.now_ms = Arc::new({
        let now = now.clone();
        move || now.load(std::sync::atomic::Ordering::SeqCst)
    });
    rig.runtime = ExecRuntime::new(config);
    rig.shell = ShellTool::new(rig.runtime.clone());
    let task = TaskTool::new(rig.runtime.clone()).with_leads(Arc::new(Leads));
    background_of(&rig, "a1", "sess_agent", "sleep 100").await;
    background_of(&rig, "s1", "sess_stranger", "sleep 100").await;
    let call = |action: &str, id: &str| serde_json::json!({ "action": action, "task_id": id });
    assert_eq!(body(task.call(&ctx(&rig, "c0"), call("cancel", "task-s1")).await), "Error: task not found: task-s1");
    assert_eq!(body(task.call(&ctx(&rig, "c1"), call("read", "task-s1")).await), "Error: task not found: task-s1");
    let mut stranger = ctx(&rig, "c2");
    stranger.thread_id = ThreadId::from("sess_stranger");
    for action in ["read", "cancel"] {
        assert_eq!(body(task.call(&stranger, call(action, "task-a1")).await), "Error: task not found: task-a1");
    }

    now.fetch_add(62 * 60_000, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        body(task.call(&ctx(&rig, "l1"), serde_json::json!({ "action": "list" })).await),
        "background tasks: 1\n- task-a1 shell/shell running label=agent rev, 1h, no output for 1h: sleep 100\n[other sessions in this runtime] 0 foreground shell lease(s), 1 background shell job(s) — read-only; only their owner sessions, and an agent's lead, can cancel them."
    );
    let lines = rig.runtime.background_lines(&["sess_agent", "sess_none"].map(ThreadId::from)).await;
    assert_eq!(lines, [vec!["task-a1 running 1h, no output for 1h: sleep 100".to_owned()], vec![]]);

    let job = rig.runtime.get(&ThreadId::from("sess_agent"), "task-a1").unwrap();
    let mut taken = job.output_updates();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"polling\n".to_vec() });
    }
    taken.changed().await.expect("the collector takes the output");
    let mut agent = ctx(&rig, "c4");
    agent.thread_id = ThreadId::from("sess_agent");
    for by in [&ctx(&rig, "c5"), &agent] {
        let read = body(task.call(by, call("read", "task-a1")).await);
        assert!(read.contains("\nstatus: running\n") && read.ends_with("[stdout]\npolling\n"), "{read}");
    }
    assert!(rig.runtime.get(&ThreadId::from("sess_agent"), "task-a1").unwrap().is_running());

    let cancelled = body(task.call(&ctx(&rig, "c3"), call("cancel", "task-a1")).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-a1\ncancelled: shell/shell");
    assert!(!job.is_running());
    let ended = task.call(&ctx(&rig, "c6"), call("read", "task-a1")).await.unwrap();
    assert_eq!(ended.meta.as_ref().unwrap()["code"], "task-view", "the agent's completion is its own");
    assert!(!job.acknowledged());
    assert!(rig.runtime.get(&ThreadId::from("sess_stranger"), "task-s1").unwrap().is_running());
}

/// The processes ended commands left are told of with one look for a whole list, in the lead's own rows and its agent's.
#[tokio::test]
async fn a_list_looks_once_at_what_ended_commands_left() {
    let mut rig = rig();
    let watch = FakeSurvivors::new(true);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    rig.runtime = ExecRuntime::new(config);
    rig.shell = ShellTool::new(rig.runtime.clone());
    let task = TaskTool::new(rig.runtime.clone()).with_leads(Arc::new(Leads));
    for (call, owner) in [("o1", "t"), ("a1", "sess_agent"), ("a2", "sess_agent")] {
        background_of(&rig, call, owner, "sleep 100").await;
        let job = rig.runtime.get_by_id(&format!("task-{call}")).unwrap();
        {
            let mut senders = rig.processes.senders.lock().unwrap();
            let (tx, seq) = senders.get_mut(&job.handle).unwrap();
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
        job.settled().await;
    }
    let looks = || watch.looks.load(std::sync::atomic::Ordering::SeqCst);
    let before = looks();
    let listed = body(task.call(&ctx(&rig, "l1"), serde_json::json!({ "action": "list" })).await);
    assert_eq!(
        listed,
        "background tasks: 3\n- task-o1 shell/shell completed label=sleep 100 — left running: java.exe (pid 4711); task cancel ends them\n- task-a1 shell/shell completed label=agent rev, left running: java.exe (pid 4711): sleep 100\n- task-a2 shell/shell completed label=agent rev, left running: java.exe (pid 4711): sleep 100"
    );
    let lines = rig.runtime.background_lines(&["sess_agent"].map(ThreadId::from)).await;
    assert_eq!(lines[0][0], "task-a1 ended (completed) but left java.exe (pid 4711) running: sleep 100");
    assert_eq!((lines[0].len(), looks() - before), (2, 2), "one look for the list and one for the lines");
}

/// A stop that cannot confirm the processes gone answers `unconfirmed` and records it: the row is
/// held (`terminationUnconfirmed`), `/release` finds it, and a closed owner's hold is found by the
/// sessions that see its folder. The hold ends with the job (confirmed gone) or with the release.
#[tokio::test]
async fn an_unconfirmed_stop_holds_the_row_until_the_job_ends_or_is_released() {
    let rig = rig();
    let watch = FakeSurvivors::new(false);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    let control = ShellControl::new(runtime.clone(), rig.manager.clone());
    let owner = ThreadId::from("t");
    shell.call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    assert!(control.hold("task-s1").is_none(), "nothing is held before a stop");

    let unconfirmed = serde_json::json!({ "stopped": false, "unconfirmed": true, "error": "cancellation not confirmed: task-s1" });
    assert_eq!(control.stop_job(&owner, "task-s1").await, unconfirmed);
    assert!(control.hold("task-s1").is_some(), "the unconfirmed stop is recorded");
    assert_eq!(control.list_stoppable(&owner).len(), 1, "a held job stays listed");
    control.tasks().owner_closed(owner.as_str());
    let orphaned = |control: &ShellControl| -> Vec<String> { control.tasks().host_state().orphaned.into_iter().map(|row| row.task_id).collect() };
    assert_eq!(orphaned(&control), ["task-s1"], "a closed owner's hold is found");

    // The survivors exit by themselves: confirmed gone, so the hold ends with the job.
    let ended = runtime.get(&owner, "task-s1").unwrap();
    watch.gone.notify_one();
    ended.settled().await;
    assert!(control.hold("task-s1").is_none());
    assert!(!control.tasks().get("task-s1").unwrap().termination_unconfirmed);
    assert!(orphaned(&control).is_empty());

    // An explicit release drops the row of a held one.
    shell.call(&ctx(&rig, "s2"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    assert_eq!(control.stop_job(&owner, "task-s2").await["unconfirmed"], true);
    assert!(control.hold("task-s2").is_some());
    control.release("task-s2");
    assert!(control.hold("task-s2").is_none() && control.tasks().get("task-s2").is_none());
}

/// A kill the process manager refuses is the same unconfirmed stop; a later stop that lands ends
/// the job and with it the hold. A closing session whose kill cannot be sent leaves the same hold.
#[tokio::test]
async fn a_kill_that_cannot_be_sent_holds_the_row_and_a_later_kill_clears_it() {
    let rig = rig();
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    let owner = ThreadId::from("sess_unkillable");
    background_of(&rig, "x", owner.as_str(), "sleep 100").await;
    background_of(&rig, "y", owner.as_str(), "sleep 100").await;
    rig.processes.refuse_kill.store(true, std::sync::atomic::Ordering::SeqCst);

    let refused = serde_json::json!({ "stopped": false, "unconfirmed": true, "error": "cancellation not confirmed: task-x" });
    assert_eq!(control.stop_job(&owner, "task-x").await, refused);
    assert!(control.hold("task-x").is_some());
    assert!(rig.runtime.get(&owner, "task-x").unwrap().is_running(), "the job was not ended");

    control.cancel_owned(&owner);
    assert!(control.hold("task-y").is_some(), "the close holds what it could not kill");
    let orphaned: Vec<String> = control.tasks().host_state().orphaned.into_iter().map(|row| row.task_id).collect();
    assert_eq!(orphaned, ["task-x", "task-y"]);

    rig.processes.refuse_kill.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(control.stop_job(&owner, "task-x").await, serde_json::json!({ "stopped": true }));
    let row = control.tasks().get("task-x").unwrap();
    assert!(!row.termination_unconfirmed && row.status == mixdog_spawn::tasks::TaskStatus::Cancelled, "{row:?}");
    assert!(control.hold("task-x").is_none());
    assert!(control.hold("task-y").is_some(), "the other job is still held");
}
