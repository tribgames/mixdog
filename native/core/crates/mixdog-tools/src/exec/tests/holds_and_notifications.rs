//! Foreground holds, wakes and the delivery of finished jobs.

use super::*;

/// Another background task ending during a foreground shell hold does not end it: only the held command, or new user
/// input, does.
#[tokio::test]
async fn another_tasks_end_does_not_cut_a_shell_hold() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");
    let exit = |id: &str| {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle(id.into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    };

    rig.shell.call(&ctx(&rig, "peer1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let fg1 = ctx(&rig, "fg1");
    let shell_call = rig.shell.call(&fg1, serde_json::json!({"command": "npm run dev", "wait_ms": 5000}));
    let drive_shell = async {
        while hub.active_waits(&t) == 0 {
            tokio::task::yield_now().await;
        }
        exit("task-peer1");
        tokio::task::yield_now().await;
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fg1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"done\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    };
    let (shell_res, ()) = tokio::join!(shell_call, drive_shell);
    assert_eq!(body(shell_res), "[exit code: 0]\n\ndone\n");
}

/// Finding 4: `background: true` skips wake checks and always reports "started in the background".
#[tokio::test]
async fn background_start_reports_started_in_the_background_even_with_pending_wakes() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");
    hub.user_input(&t);
    let out = body(rig.shell.call(&ctx(&rig, "bg1"), serde_json::json!({"command": "sleep 100", "background": true})).await);
    assert!(out.contains("started in the background; still running."), "{out}");
    assert!(!out.contains("on new user input"), "{out}");
}

/// Findings 5, 10, 11: shell and task schemas remain valid and expose their action, output, and timeout contracts; the task
/// tool has no blocking wait.
#[test]
fn shell_and_task_specs_match_exit_hold_and_budget_contracts() {
    for raw in [include_str!("../specs/task.json"), include_str!("../specs/task.agent.json")] {
        let spec: JsonValue = serde_json::from_str(raw).unwrap();
        let desc = spec["description"].as_str().unwrap();
        assert!(desc.contains("Completions and check-ins arrive automatically") && desc.contains("end the turn"), "{desc}");
        assert!(desc.contains("never state or predict a pending task's result"), "{desc}");
        let props = &spec["inputSchema"]["properties"];
        assert_eq!(props["action"]["enum"], serde_json::json!(["list", "read", "cancel"]));
        assert_eq!(props["output"]["enum"], serde_json::json!(["new", "tail"]));
        assert!(props.get("timeout_ms").is_none());
    }
    for raw in [include_str!("../specs/shell.powershell.json"), include_str!("../specs/shell.posix.json")] {
        let spec: JsonValue = serde_json::from_str(raw).unwrap();
        let desc = spec["description"].as_str().unwrap();
        assert!(desc.contains("on new user input (if mid-turn steering is supported) or a deliverable task notification, backgrounds"), "{desc}");
        let props = &spec["inputSchema"]["properties"];
        for key in ["command", "cwd", "background", "wait_ms", "timeout_ms"] {
            assert!(props.get(key).is_some(), "missing {key}");
        }
    }
    for raw in [include_str!("../specs/shell.powershell.foreground.json"), include_str!("../specs/shell.posix.foreground.json")] {
        let spec: JsonValue = serde_json::from_str(raw).unwrap();
        let props = &spec["inputSchema"]["properties"];
        assert!(props.get("command").is_some());
        assert!(props.get("timeout_ms").is_some());
        assert!(props.get("background").is_none());
        assert!(props.get("wait_ms").is_none());
    }
}

/// A queued notification ends a foreground shell hold with the notification reason while keeping the process running;
/// an explicit `background: true` start still reports "started in the background".
#[tokio::test]
async fn shell_hold_ends_on_notification_with_reason_and_keeps_process_running() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");

    // Mid-hold notification wakes the foreground hold and backgrounds the process without killing it.
    let fg1 = ctx(&rig, "fg1");
    let call_done = std::sync::atomic::AtomicBool::new(false);
    let shell_call = async {
        let res = rig.shell.call(&fg1, serde_json::json!({"command": "npm run dev", "wait_ms": 60_000})).await;
        call_done.store(true, std::sync::atomic::Ordering::SeqCst);
        res
    };
    let notify = async {
        while hub.active_waits(&t) == 0 {
            assert!(!call_done.load(std::sync::atomic::Ordering::SeqCst), "shell call returned before entering foreground hold");
            tokio::task::yield_now().await;
        }
        assert_eq!(hub.notification(&t, Some("task-agent-9")), 1);
    };
    let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(shell_call, notify) })
        .await
        .expect("notification must end foreground shell hold immediately");
    let out = body(res);
    assert!(out.contains("because a notification arrived (delivered to you now); still running."), "{out}");
    assert!(!out.contains("on new user input"), "{out}");
    assert!(rig.processes.killed.lock().unwrap().is_empty(), "notification must background, never kill");
    assert_eq!(rig.runtime.get(&t, "task-fg1").unwrap().status(), JobStatus::Running);

    // Pre-queued notification from the session source releases the next foreground hold once at entry, then never repeats.
    struct OneShotWake(Mutex<Option<Option<String>>>);
    impl super::super::wake::QueuedWake for OneShotWake {
        fn take_queued(&self, _: &ThreadId, waited_task_id: Option<&str>) -> Option<super::super::WakeReason> {
            let mut slot = self.0.lock().unwrap();
            let id = slot.as_ref()?;
            if waited_task_id.is_some() && id.as_deref() == waited_task_id {
                return None;
            }
            Some(super::super::WakeReason::Notification(slot.take().flatten()))
        }
    }
    let queued_wake = Arc::new(OneShotWake(Mutex::new(Some(Some("task-agent-10".into())))));
    hub.register_queued(queued_wake.clone());
    let out2 = body(
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            rig.shell.call(&ctx(&rig, "fg2"), serde_json::json!({"command": "npm run dev", "wait_ms": 60_000})),
        )
        .await
        .expect("pre-queued notification must release foreground hold at entry"),
    );
    assert!(out2.contains("because a notification arrived (delivered to you now); still running."), "{out2}");
    let mut fg3 = ctx(&rig, "fg3");
    fg3.options.answer_by = Some(std::time::Instant::now() + std::time::Duration::from_millis(20));
    let out3 = body(rig.shell.call(&fg3, serde_json::json!({"command": "npm run dev", "wait_ms": 60_000})).await);
    assert!(!out3.contains("because a notification arrived"), "consumed notification must not repeat: {out3}");

    // Explicit background: true ignores pending notification wakes.
    *queued_wake.0.lock().unwrap() = Some(Some("task-agent-11".into()));
    let bg = body(rig.shell.call(&ctx(&rig, "bg1"), serde_json::json!({"command": "sleep 100", "background": true})).await);
    assert!(bg.contains("started in the background; still running."), "{bg}");
    assert!(!bg.contains("because a notification arrived"), "{bg}");
}

/// While `finish_job` has marked a background job finished and is still delivering its notification (before `settled` flips
/// to true), a `task read` still observes the final output atomically and never loses it to `(no new output)`.
#[tokio::test]
async fn shell_task_read_during_finish_job_notification_keeps_final_output() {
    struct GatedNotifier {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl TaskNotifier for GatedNotifier {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
            self.entered.notify_waiters();
            self.release.notified().await;
            true
        }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let r = rig_full(Arc::new(OsPromptElevation), Some(Arc::new(GatedNotifier { entered: entered.clone(), release: release.clone() })));

    let t = ThreadId::from("t");
    r.shell.call(&ctx(&r, "fin1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = r.runtime.get(&t, "task-fin1").unwrap();

    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fin1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"FINAL_LINE_42\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }

    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified()).await.expect("finish_job must reach notifier");
    assert_eq!(job.status(), JobStatus::Completed);
    assert!(!job.is_settled(), "job is in the post-finished, pre-settled window");

    let read = body(
        tokio::time::timeout(std::time::Duration::from_secs(5), r.task.call(&ctx(&r, "w1"), serde_json::json!({"action": "read", "task_id": "task-fin1"})))
            .await
            .expect("a read of a finished job returns at once"),
    );
    assert!(read.contains("status: completed"), "{read}");
    assert!(read.contains("FINAL_LINE_42"), "final output must never be lost in the finish_job window: {read}");
    assert!(!read.contains("(no new output)"), "{read}");

    release.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), job.settled()).await.expect("job must finish settling after notifier releases");
}

#[tokio::test]
async fn finished_shell_job_reports_delivered_on_notice_and_ack() {
    struct GatedNotifier {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        accept: bool,
    }
    #[async_trait]
    impl TaskNotifier for GatedNotifier {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
            self.entered.notify_waiters();
            self.release.notified().await;
            self.accept
        }
    }

    // 1. Notice accepted: finished before notifier confirms arrival is undelivered, delivered once accepted.
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let r = rig_full(Arc::new(OsPromptElevation), Some(Arc::new(GatedNotifier { entered: entered.clone(), release: release.clone(), accept: true })));
    let control = ShellControl::new(r.runtime.clone(), r.processes.clone());
    let mut updates = control.delivered_updates();

    r.shell.call(&ctx(&r, "del1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = r.runtime.get(&ThreadId::from("t"), "task-del1").unwrap();
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-del1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified()).await.expect("finish_job reaches notifier");
    assert_eq!(job.status(), JobStatus::Completed);
    assert!(!control.is_delivered("task-del1"), "finished job before notice completes is undelivered");

    release.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), updates.changed()).await.expect("notice delivery signals strip update").unwrap();
    assert!(control.is_delivered("task-del1"), "finished job after notice is delivered");
    tokio::time::timeout(std::time::Duration::from_secs(5), job.settled()).await.expect("job settles");

    // 2. Notice refused (returns false): stays undelivered until acknowledged by `task read`.
    let entered_ref = Arc::new(tokio::sync::Notify::new());
    let release_ref = Arc::new(tokio::sync::Notify::new());
    let r2 = rig_full(Arc::new(OsPromptElevation), Some(Arc::new(GatedNotifier { entered: entered_ref.clone(), release: release_ref.clone(), accept: false })));
    let control2 = ShellControl::new(r2.runtime.clone(), r2.processes.clone());
    let mut updates2 = control2.delivered_updates();
    r2.shell.call(&ctx(&r2, "del2"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job2 = r2.runtime.get(&ThreadId::from("t"), "task-del2").unwrap();
    {
        let mut senders = r2.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-del2".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), entered_ref.notified()).await.expect("finish_job reaches refusing notifier");
    release_ref.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), job2.settled()).await.expect("job2 settles");
    assert!(!control2.is_delivered("task-del2"), "refused notice leaves finished job undelivered");

    r2.task.call(&ctx(&r2, "rd2"), serde_json::json!({"action": "read", "task_id": "task-del2"})).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), updates2.changed()).await.expect("ack signals strip update").unwrap();
    assert!(control2.is_delivered("task-del2"), "finished job after ack is delivered");
}

#[tokio::test]
async fn finished_shell_job_without_hook_or_notifier_is_undeliverable() {
    let r = rig_full(Arc::new(OsPromptElevation), None);
    let control = ShellControl::new(r.runtime.clone(), r.processes.clone());
    let mut updates = control.delivered_updates();

    r.shell.call(&ctx(&r, "no_not"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = r.runtime.get(&ThreadId::from("t"), "task-no_not").unwrap();
    assert!(!control.is_delivered("task-no_not"));
    assert!(!control.is_undeliverable("task-no_not"), "running job is not undeliverable");

    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-no_not".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), updates.changed()).await.expect("undeliverable signals strip update").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), job.settled()).await.expect("job settles");
    assert!(!control.is_delivered("task-no_not"), "job with no hook or notifier is not delivered");
    assert!(control.is_undeliverable("task-no_not"), "job with no hook or notifier is undeliverable");

    r.task.call(&ctx(&r, "rd_no_not"), serde_json::json!({"action": "read", "task_id": "task-no_not"})).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), updates.changed()).await.expect("ack signals strip update").unwrap();
    assert!(control.is_delivered("task-no_not"));
    assert!(!control.is_undeliverable("task-no_not"));
}
