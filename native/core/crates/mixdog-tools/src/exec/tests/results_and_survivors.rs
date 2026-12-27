//! Exit results, command rewrites and the survivors of a finished command.

use super::*;

#[tokio::test]
async fn non_zero_exit_keeps_output_and_code() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "fail"})).await);
    assert_eq!(text, "[exit code: 3]\n\nboom\n");
}

#[tokio::test]
async fn time_limit_is_a_deadline_error_with_node_status_text() {
    let rig = rig();
    let err = rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "timeout", "timeout_ms": 5})).await.unwrap_err();
    assert!(matches!(err.code, ToolErrorCode::DeadlineExceeded { partial: true }));
    assert_eq!(
        err.message_for_model,
        "Error: [shell-run-failed] [timeout: 5ms signal: SIGKILL cause: timeout] — command killed; partial effects may remain\n\n(no output)"
    );
}

#[tokio::test]
async fn wmic_is_rewritten_for_powershell_with_a_hard_30s_cap_and_refused_without_get() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.powershell = true;
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime));
    let err = shell.call(&ctx(&rig, "w1"), serde_json::json!({"command": "wmic process"})).await.unwrap_err();
    assert_eq!(
        err.message_for_model,
        "Error: [shell-tool-failed] wmic process commands are disabled because WMIC can stall for minutes; use PowerShell Get-CimInstance/Get-Process instead."
    );
    shell.call(&ctx(&rig, "w2"), serde_json::json!({"command": "wmic process get name", "background": true})).await.unwrap();
    let listed = body(task.call(&ctx(&rig, "w3"), serde_json::json!({"action": "list"})).await);
    assert!(listed.contains("shell/shell running label=powershell.exe -NoProfile -EncodedCommand "), "{listed}");
}

/// A command that finished but left processes running hands them over as a tracked task.
#[tokio::test]
async fn surviving_descendants_become_a_tracked_task_that_cancels_and_completes() {
    let rig = rig();
    let watch = FakeSurvivors::new(true);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime));
    let result = shell.call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo hi"})).await;
    let meta = result.as_ref().ok().and_then(|out| out.meta.clone()).unwrap_or_default();
    assert_eq!((&meta["code"], &meta["executionId"], &meta["card"]["label"]), (&"shell-survivors".into(), &"task-s1".into(), &"echo hi".into()), "{meta}");
    let text = body(result);
    assert_eq!(
        text,
        "[exit code: 0]\n⚠️ the command finished but left descendants running: they are tracked as the task below, and `task cancel` terminates them.\nbackground task\ntask_id: task-s1\nstatus: running\n\nhi\n"
    );
    let c = ctx(&rig, "s2");
    let listed = body(task.call(&c, serde_json::json!({"action": "list"})).await);
    assert_eq!(listed, "background tasks: 1\n- task-s1 shell/shell completed label=echo hi — left running: java.exe (pid 4711); task cancel ends them");
    let cancelled = body(task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-s1\ncancelled: shell/shell");
    let read = body(task.call(&c, serde_json::json!({"action": "read", "task_id": "task-s1"})).await);
    assert!(read.contains("status: cancelled") && read.ends_with("error: cancelled by task control"), "{read}");
}

/// A background command that ended and left processes running says so in its completion, and until they end every read shows
/// its result with them. The end of the command and each read look at the processes once.
#[tokio::test]
async fn a_background_command_that_left_processes_says_so_with_its_result() {
    #[derive(Default)]
    struct Told(std::sync::Mutex<Vec<String>>);
    #[async_trait]
    impl TaskNotifier for Told {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, text: String) -> bool {
            self.0.lock().unwrap().push(text);
            true
        }
    }
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let watch = FakeSurvivors::new(true);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime.clone()));
    shell.call(&ctx(&rig, "e1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = runtime.get_by_id("task-e1").unwrap();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"passed\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(3), killed: None } });
    }
    job.settled().await;
    let looks = || watch.looks.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(looks(), 1);
    let note = told.0.lock().unwrap()[0].clone();
    assert!(
        note.contains("<status>completed</status>\n<exit-code>3</exit-code>\n")
            && note.contains("\n[still running] The command has ended but left running: java.exe (pid 4711). They stay under this task id: task cancel ends them, and their end is reported.\n<result>\n[stdout]\npassed\n"),
        "{note}"
    );
    let short = mixdog_protocol::short_note::short_note(&note).expect("a completion");
    assert!(short.contains(" status=\"completed\" exit=\"3\">\n[still running] The command has ended but left running: java.exe (pid 4711)."), "{short}");

    let read = serde_json::json!({"action": "read", "task_id": "task-e1"});
    for call in ["e2", "e3"] {
        let answer = task.call(&ctx(&rig, call), read.clone()).await.unwrap();
        assert_eq!(answer.meta.as_ref().unwrap()["code"], "task-view", "its processes' end is still to be told");
        assert_eq!(
            normalize(&body(Ok(answer))),
            "background task\ntask_id: JOB\nsurface: shell\nstatus: completed\nexit_code: 3\nstarted: TS\nfinished: TS\nnotification: the command has ended but left running: java.exe (pid 4711); task cancel ends them\nlogs: LOGS\n\n[stdout]\npassed\n"
        );
    }
    assert_eq!(looks(), 3);
    let tracked = runtime.get_by_id("task-e1").unwrap();
    watch.gone.notify_one();
    tracked.settled().await;
    let after = body(task.call(&ctx(&rig, "e4"), read).await);
    assert!(after.contains("\nexit_code: 3\n") && !after.contains("left running") && after.ends_with("\n\n(no new output)"), "{after}");
    assert_eq!(told.0.lock().unwrap().len(), 2, "the end of the processes is told apart");
}

/// `renderBackgroundTaskList`: a failed shell job's list row carries its cause as ` error=…`.
#[tokio::test]
async fn task_list_names_the_error_of_a_failed_shell_job() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "f1"), serde_json::json!({"command": "run-limited", "timeout_ms": 4000, "wait_ms": 1000})).await.unwrap();
    let c = ctx(&rig, "f2");
    // The kill reaches a process with a run limit, which ends it as a time-limit failure.
    rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-f1"})).await.unwrap();
    let listed = body(rig.task.call(&c, serde_json::json!({"action": "list"})).await);
    assert!(listed.contains("shell/shell failed label=run-limited error=timed out"), "{listed}");
}

#[tokio::test]
async fn survivors_that_resist_the_kill_keep_the_task_pending() {
    let rig = rig();
    let watch = FakeSurvivors::new(false);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch);
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime));
    shell.call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    let out = body(task.call(&ctx(&rig, "s2"), serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await);
    assert_eq!(
        out,
        "status: cancel-pending\ntask_id: task-s1\nthe kill was sent and the command itself exited, but processes it started are still alive. They keep being terminated and stay tracked (the folder stays held) until they are gone; re-run task cancel or task read to check again."
    );
}

/// A `task cancel` whose kill ends the command but not the processes it started is not confirmed: it answers pending and the
/// processes stay tracked with the folder held, until a cancel that terminates them confirms it.
#[tokio::test]
async fn a_cancel_that_leaves_live_descendants_stays_pending_and_tracked_until_they_are_gone() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = rig();
    let watch = FakeSurvivors::new(false);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime.clone()));
    shell.call(&ctx(&rig, "d1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let cancel = serde_json::json!({"action": "cancel", "task_id": "task-d1"});
    let pending = body(task.call(&ctx(&rig, "d2"), cancel.clone()).await);
    assert!(pending.starts_with("status: cancel-pending\n"), "{pending}");
    let row = runtime.config.tasks.get("task-d1").expect("the descendants' row");
    assert!(row.termination_unconfirmed && row.reserves_folder(), "the folder stays held while the descendants live");
    assert!(runtime.get(&ThreadId::from("t"), "task-d1").is_some_and(|job| job.survivors), "the descendants stay tracked");

    watch.kill_works.store(true, SeqCst);
    let confirmed = body(task.call(&ctx(&rig, "d3"), cancel).await);
    assert_eq!(confirmed, "status: completed\ntask_id: task-d1\ncancelled: shell/shell");
    assert!(!runtime.config.tasks.get("task-d1").unwrap().reserves_folder(), "confirmed gone ends the hold");
}

/// A cancel that lands after the command ended, while it is still handing the processes it left to a survivors task, reaches
/// them: the folder stays held through the hand-off, and the cancel answers for the survivors instead of success.
#[tokio::test]
async fn a_cancel_during_the_survivors_hand_off_reaches_the_live_descendants() {
    #[derive(Default)]
    struct Gate {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait]
    impl TaskNotifier for Gate {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
            self.entered.notify_one();
            self.release.notified().await;
            true
        }
    }
    let gate = Arc::new(Gate::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(gate.clone()));
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(FakeSurvivors::new(false));
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime.clone()));
    shell.call(&ctx(&rig, "h1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().next().expect("the command's process");
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    // The command has ended and its end is being reported; its processes are not yet tracked.
    gate.entered.notified().await;
    assert!(runtime.config.tasks.get("task-h1").is_some_and(|row| row.reserves_folder()), "the folder stays held through the hand-off");
    let cancel_ctx = ctx(&rig, "h2");
    let cancel = task.call(&cancel_ctx, serde_json::json!({"action": "cancel", "task_id": "task-h1"}));
    tokio::pin!(cancel);
    tokio::select! {
        biased;
        out = &mut cancel => panic!("the cancel answered before the hand-off: {}", body(out)),
        () = tokio::task::yield_now() => {}
    }
    gate.release.notify_one();
    let pending = body(cancel.await);
    assert!(pending.starts_with("status: cancel-pending\n"), "{pending}");
    assert!(runtime.config.tasks.get("task-h1").is_some_and(|row| row.termination_unconfirmed && row.reserves_folder()), "the survivors hold the folder");
}

/// A cancel whose kill could not confirm the survivors gone holds the row and keeps terminating on every observation pass,
/// until a re-observation finds none: then the hold ends.
#[tokio::test]
async fn an_unconfirmed_cancel_keeps_terminating_on_every_pass_until_the_survivors_are_gone() {
    let rig = rig();
    let watch = FakeSurvivors::new(false);
    let (_, task, runtime, tracked) = survivors_rig(&rig, watch.clone()).await;
    let pending = body(task.call(&ctx(&rig, "c1"), serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await);
    assert!(pending.starts_with("status: cancel-pending\n"), "{pending}");
    let held = |runtime: &ExecRuntime| runtime.config.tasks.get("task-s1").unwrap();
    assert!(held(&runtime).termination_unconfirmed, "the row is held while the processes are not confirmed gone");
    assert_eq!(held(&runtime).status, mixdog_spawn::tasks::TaskStatus::Cancelled, "the registry state is terminal at the cancel");
    assert_eq!(watch.kills.load(std::sync::atomic::Ordering::SeqCst), 1);
    // The next pass of the observation (Node's TERMINATION_RECHECK_MS) terminates them again; this time it works.
    watch.kill_works.store(true, std::sync::atomic::Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_millis(5_000)).await;
    tracked.settled().await;
    assert_eq!(watch.kills.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(!held(&runtime).termination_unconfirmed, "confirmed gone ends the hold");
}

/// A survivors task cancelled through `task` ends without a notice to its owner (Node's `cancelBackgroundTask` of a task
/// registered without `notifyOnCancel`); one whose processes end on their own tells its owner that it completed.
#[tokio::test]
async fn only_a_survivors_task_that_ends_on_its_own_notifies_its_owner() {
    for cancel in [true, false] {
        let owner = Arc::new(OwnerNotices::default());
        let rig = rig_full(Arc::new(OsPromptElevation), Some(owner.clone()));
        let watch = FakeSurvivors::new(true);
        let (_, task, _, tracked) = survivors_rig(&rig, watch.clone()).await;
        if cancel {
            task.call(&ctx(&rig, "c1"), serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await.unwrap();
        } else {
            watch.gone.notify_one();
        }
        tracked.settled().await;
        let want = if cancel { Vec::new() } else { vec![("t".to_owned(), "shell/task-s1/completed".to_owned())] };
        assert_eq!(*owner.0.lock().unwrap(), want, "cancelled: {cancel}");
    }
}

/// The tracked task started with the command, not when its survivors were observed (`trackSurvivingDescendants` passes
/// the command's `startedAtMs`): a clock that moves a second per reading shows the first reading, not a later one.
#[tokio::test]
async fn a_survivors_task_starts_when_its_command_started() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(FakeSurvivors::new(true));
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    config.now_ms = Arc::new({
        let clock = clock.clone();
        move || clock.fetch_add(1000, std::sync::atomic::Ordering::SeqCst)
    });
    let runtime = ExecRuntime::new(config);
    body(ShellTool::new(runtime.clone()).call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo hi"})).await);
    let started = body(TaskTool::new(runtime).call(&ctx(&rig, "r1"), serde_json::json!({"action": "read", "task_id": "task-s1"})).await);
    assert!(started.contains("\nstarted: 2026-01-02T03:04:05.678Z"), "{started}");
    assert!(clock.load(std::sync::atomic::Ordering::SeqCst) > golden_ms() + 1000, "the clock moved on before the survivors were observed");
}

/// Regression (item 2): after a restart, a terminal `.owner.json` record is never treated as
/// process-tree-gone unless a survivor observer confirmed no descendants remain.
#[tokio::test]
async fn kept_status_requires_process_tree_gone_after_survivor_check() {
    let cancel = CancellationToken::new();
    let owner = ThreadId::from("t");

    // 1. Without a survivor observer, finishing writes `processTreeGone: false` -> `kept_status` is `Some(None)`.
    let rig_no_watch = rig();
    let shell_no_watch = ShellTool::with_background(rig_no_watch.runtime.clone(), true);
    let out_nw = shell_no_watch.call(&ctx(&rig_no_watch, "nw1"), serde_json::json!({"command": "node fixture.js", "background": true})).await;
    let out_nw_text = body(out_nw);
    let job_nw = rig_no_watch.runtime.get_by_id("task-nw1").unwrap_or_else(|| panic!("job missing; call returned: {out_nw_text}"));
    rig_no_watch.processes.kill(&job_nw.handle).unwrap();
    job_nw.settled().await;
    assert_eq!(rig_no_watch.runtime.kept_status(&owner, "task-nw1", &cancel).await, Some(None));

    // 2. With a survivor observer and live survivors on a detached background job, `kept_status`
    //    stays `Some(None)` while survivors live, and becomes `Some(Some(Completed))` only after
    //    `finish_survivors` confirms them gone.
    let rig_watch = rig();
    let watch = FakeSurvivors::new(true);
    let mut config = rig_watch.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::with_background(runtime.clone(), true);
    let _ = shell.call(&ctx(&rig_watch, "s1"), serde_json::json!({"command": "node fixture.js", "background": true})).await.unwrap();
    let job_s1 = runtime.get_by_id("task-s1").expect("job");
    {
        let mut senders = rig_watch.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job_s1.handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    job_s1.settled().await;
    let tracked = runtime.get(&owner, "task-s1").expect("tracked survivors job");
    assert!(tracked.survivors);
    assert_eq!(runtime.kept_status(&owner, "task-s1", &cancel).await, Some(None));
    watch.gone.notify_one();
    tracked.settled().await;
    assert_eq!(runtime.kept_status(&owner, "task-s1", &cancel).await, Some(Some(JobStatus::Completed)));
}
