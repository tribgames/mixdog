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
    background_of(&rig, "f", other.as_str(), "sleep 999").await;
    let listed = control.list_stoppable(&owner);
    assert_eq!(listed.iter().map(|job| job.task_id.as_str()).collect::<Vec<_>>(), ["task-a", "task-b"]);
    assert_eq!(listed[0], StoppableJob { task_id: "task-a".into(), command: "npm run dev".into() });
    assert_eq!(control.list_stoppable(&other).len(), 1);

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

/// `otherSessionShellHolders` (`task-tool.mjs`): a task list names, by count only, the shell work other sessions of the
/// runtime hold, and nothing when there is none.
#[tokio::test]
async fn a_task_list_counts_the_shell_work_other_sessions_hold() {
    let rig = rig();
    let list = body(rig.task.call(&ctx(&rig, "l0"), serde_json::json!({"action": "list"})).await);
    assert!(!list.contains("[other sessions in this runtime]"));
    background_of(&rig, "o1", "sess_elsewhere", "sleep 100").await;
    background_of(&rig, "o2", "sess_elsewhere", "sleep 100").await;
    let listed = body(rig.task.call(&ctx(&rig, "l1"), serde_json::json!({"action": "list"})).await);
    assert!(listed.contains(
        "[other sessions in this runtime] 0 foreground shell lease(s), 2 background shell job(s) — read-only; only their owner sessions, and an agent's lead, can cancel them."
    ));
    assert!(!listed.contains("sleep 100"));
    assert_eq!(rig.runtime.other_owner_shell_work(&ThreadId::from("sess_elsewhere")), (0, 0));
}

/// A lead ends a command its agent left running, by the id the agent's report names; it reads as unknown to any other session,
/// the agent's own agents and siblings among them, and only a cancel reaches it.
#[tokio::test]
async fn a_lead_cancels_the_shell_of_its_own_agent_and_no_other_session_does() {
    struct Leads;
    #[async_trait::async_trait]
    impl AgentLeads for Leads {
        async fn leads(&self, lead: &ThreadId, agent: &ThreadId) -> bool {
            (lead.as_str(), agent.as_str()) == ("t", "sess_agent")
        }
    }
    let rig = rig();
    let task = TaskTool::new(rig.runtime.clone()).with_leads(Arc::new(Leads));
    background_of(&rig, "a1", "sess_agent", "sleep 100").await;
    background_of(&rig, "s1", "sess_stranger", "sleep 100").await;
    let call = |action: &str, id: &str| serde_json::json!({ "action": action, "task_id": id });
    assert_eq!(body(task.call(&ctx(&rig, "c0"), call("cancel", "task-s1")).await), "Error: task not found: task-s1");
    assert_eq!(body(task.call(&ctx(&rig, "c1"), call("read", "task-a1")).await), "Error: task not found: task-a1");
    let mut agent = ctx(&rig, "c2");
    agent.thread_id = ThreadId::from("sess_stranger");
    assert_eq!(body(task.call(&agent, call("cancel", "task-a1")).await), "Error: task not found: task-a1");
    assert!(rig.runtime.get(&ThreadId::from("sess_agent"), "task-a1").unwrap().is_running());

    let cancelled = body(task.call(&ctx(&rig, "c3"), call("cancel", "task-a1")).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-a1\ncancelled: shell/shell");
    assert!(!rig.runtime.get(&ThreadId::from("sess_agent"), "task-a1").unwrap().is_running());
    assert!(rig.runtime.get(&ThreadId::from("sess_stranger"), "task-s1").unwrap().is_running());
}

/// The end of a command names its lead beside the agent's notice only when the lead cancelled it, so the agent's session can keep
/// it without a turn; the agent's own cancel names nobody.
#[tokio::test]
async fn a_command_its_lead_cancelled_says_so_beside_the_agents_notice() {
    struct Leads;
    #[async_trait::async_trait]
    impl AgentLeads for Leads {
        async fn leads(&self, lead: &ThreadId, _: &ThreadId) -> bool {
            lead.as_str() == "t"
        }
    }
    let rig = rig();
    let task = TaskTool::new(rig.runtime.clone()).with_leads(Arc::new(Leads));
    for (call, canceller, ended_by) in [("n1", "t", serde_json::json!("lead")), ("n2", "sess_agent", serde_json::Value::Null)] {
        let told: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Arc::default();
        let mut agent = ctx(&rig, call);
        agent.thread_id = ThreadId::from("sess_agent");
        let sink = told.clone();
        agent.options.notify = Some(ToolNotify(Arc::new(move |_: &str, meta: &serde_json::Value| {
            sink.lock().unwrap().push(meta.clone());
            true
        })));
        rig.shell.call(&agent, serde_json::json!({ "command": "sleep 100", "background": true })).await.unwrap();
        let mut by = ctx(&rig, "c");
        by.thread_id = ThreadId::from(canceller);
        let id = format!("task-{call}");
        task.call(&by, serde_json::json!({ "action": "cancel", "task_id": id })).await.unwrap();
        let told = told.lock().unwrap();
        assert_eq!((told.len(), &told[0]["status"], &told[0]["card"]["endedBy"]), (1, &"cancelled".into(), &ended_by), "{told:?}");
    }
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
