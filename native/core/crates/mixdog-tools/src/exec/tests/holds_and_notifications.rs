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

/// New user input ends a foreground shell hold at once and keeps the process running.
#[tokio::test]
async fn shell_hold_ends_on_user_input_and_keeps_process_running() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");
    let fg1 = ctx(&rig, "fg1");
    let call_done = std::sync::atomic::AtomicBool::new(false);
    let shell_call = async {
        let res = rig.shell.call(&fg1, serde_json::json!({"command": "npm run dev", "wait_ms": 60_000})).await;
        call_done.store(true, std::sync::atomic::Ordering::SeqCst);
        res
    };
    let message = async {
        while hub.active_waits(&t) == 0 {
            assert!(!call_done.load(std::sync::atomic::Ordering::SeqCst), "shell call returned before entering foreground hold");
            tokio::task::yield_now().await;
        }
        assert_eq!(hub.user_input(&t), 1);
    };
    let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(shell_call, message) })
        .await
        .expect("new user input must end the foreground shell hold immediately");
    let out = body(res);
    assert!(out.contains("\nmoved to background on new user input after "), "{out}");
    assert!(rig.processes.killed.lock().unwrap().is_empty(), "the command is never killed for it");
    assert_eq!(rig.runtime.get(&t, "task-fg1").unwrap().status(), JobStatus::Running);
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
