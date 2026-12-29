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

/// Prints `bytes` from the process of `job` and waits until the job took them.
pub(super) async fn printed(rig: &Rig, job: &Job, bytes: &[u8]) {
    let before = job.captured_bytes();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        print_chunked(tx, seq, bytes);
    }
    while job.captured_bytes() < before + bytes.len() {
        tokio::task::yield_now().await;
    }
}

/// Ends the process of `t`'s job `id` with exit code 0.
pub(super) fn exit(rig: &Rig, id: &str) {
    let mut senders = rig.processes.senders.lock().unwrap();
    let (tx, seq) = senders.get_mut(&rig.runtime.get(&ThreadId::from("t"), id).unwrap().handle).unwrap();
    send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
}

/// Ends the process of `job` with exit code 0; the notice its owner was told by.
async fn notice_of(rig: &Rig, told: &Told, job: &Job) -> String {
    exit(rig, &job.id);
    job.settled().await;
    let what = format!("shell/{}/completed", job.id);
    told.0.lock().unwrap().iter().find(|(_, of, _)| *of == what).map(|(_, _, text)| text.clone()).expect("the owner is told")
}

/// The held result of a command moved to the background carried what it printed so far, and so did a read since: the notice at
/// its end gives what came after them alone, and says so when nothing did.
#[tokio::test]
async fn the_notice_at_the_end_gives_only_output_no_result_carried_yet() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let owner = ThreadId::from("t");
    let start = async |call: &str| {
        let started = rig.shell.call(&ctx(&rig, call), serde_json::json!({"command": format!("echo HELD-{call}; Start-Sleep 30"), "background": true})).await;
        assert!(body(started).contains(&format!("HELD-{call}")), "the held result carries what was printed");
        rig.runtime.get(&owner, &format!("task-{call}")).unwrap()
    };
    let read = async |call: &str, id: &str, output: &str| {
        body(rig.task.call(&ctx(&rig, call), serde_json::json!({"action": "read", "task_id": id, "output": output})).await)
    };

    let held = start("held").await;
    printed(&rig, &held, b"AFTER\n").await;
    let notice = notice_of(&rig, &told, &held).await;
    assert!(notice.contains("AFTER") && !notice.contains("HELD-held\n"), "{notice}");

    let silent = start("silent").await;
    let notice = notice_of(&rig, &told, &silent).await;
    assert!(notice.contains("(no new output)") && !notice.contains("HELD-silent\n"), "{notice}");

    for output in ["new", "tail"] {
        let call = format!("read_{output}");
        let job = start(&call).await;
        printed(&rig, &job, b"MIDWAY\n").await;
        assert!(read(&format!("{call}_1"), &job.id, output).await.contains("MIDWAY"));
        printed(&rig, &job, b"LAST\n").await;
        let notice = notice_of(&rig, &told, &job).await;
        assert!(notice.contains("LAST"), "{output}: {notice}");
        assert!(!notice.contains("MIDWAY"), "a read of its {output} output gave that line: {notice}");
    }
}

/// A compaction may have taken the results that carried the output, and a result cut from its turn never arrived: the notice
/// gives all of it again. One of another conversation or call changes nothing.
#[tokio::test]
async fn the_notice_at_the_end_gives_again_what_the_conversation_may_not_hold() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let forgotten: [(&str, bool, fn(&ExecRuntime)); 4] = [
        ("compacted", true, |runtime| runtime.forget_given("t")),
        ("cancelled", true, |runtime| runtime.results_cut("t", &["cancelled".to_owned()])),
        ("elsewhere", false, |runtime| runtime.forget_given("u")),
        ("unrelated", false, |runtime| runtime.results_cut("t", &["another".to_owned()])),
    ];
    for (call, again, forget) in forgotten {
        let command = format!("echo HELD-{call}; Start-Sleep 30");
        rig.shell.call(&ctx(&rig, call), serde_json::json!({"command": command, "background": true})).await.unwrap();
        let job = rig.runtime.get(&ThreadId::from("t"), &format!("task-{call}")).unwrap();
        forget(&rig.runtime);
        printed(&rig, &job, b"LAST\n").await;
        let notice = notice_of(&rig, &told, &job).await;
        assert!(notice.contains("LAST\n"), "{notice}");
        assert_eq!(notice.contains(&format!("HELD-{call}\n")), again, "{notice}");
    }
}

/// The notice waits in the owner's queue with the whole of it beside, for as long as what it leaves out is known to be given.
#[tokio::test]
async fn a_notice_that_waits_is_told_when_what_it_leaves_out_is_forgotten() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let (owner, hub) = (ThreadId::from("t"), &rig.runtime.config.wake);
    let command = "echo HELD-once; Start-Sleep 30";
    rig.shell.call(&ctx(&rig, "once"), serde_json::json!({"command": command, "background": true})).await.unwrap();
    let job = rig.runtime.get(&owner, "task-once").unwrap();
    printed(&rig, &job, b"LAST\n").await;
    let notice = notice_of(&rig, &told, &job).await;
    assert!(!notice.contains("HELD-once\n"), "{notice}");
    let whole = hub.take_whole(&owner, "task-once").expect("the notice leaves something out");
    assert!(whole.contains("HELD-once\nLAST\n") && whole.starts_with("<task-notification>"), "{whole}");
    assert_eq!(hub.take_whole(&owner, "task-once"), None);
    assert!(hub.given_stands(&owner, "task-once"));
    hub.forget_given(&owner);
    assert!(!hub.given_stands(&owner, "task-once"));
}

/// A replay of the last output that starts inside a line did not give the start of it: the notice names that line.
#[tokio::test]
async fn the_notice_at_the_end_names_a_line_a_replay_began_inside_of() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    rig.shell.call(&ctx(&rig, "long"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = rig.runtime.get(&ThreadId::from("t"), "task-long").unwrap();
    printed(&rig, &job, format!("START{}\nSHORT\n", "y".repeat(80 * 1024)).as_bytes()).await;
    let tail = body(rig.task.call(&ctx(&rig, "long_1"), serde_json::json!({"action": "read", "task_id": "task-long", "output": "tail"})).await);
    assert!(tail.contains("SHORT") && !tail.contains("START"), "{tail}");
    let notice = notice_of(&rig, &told, &job).await;
    assert!(notice.contains("line 1 cut out of earlier results"), "{notice}");
}

/// What a result cut out was not delivered: the notice gives it when it fits, and names it where it does not.
#[tokio::test]
async fn the_notice_at_the_end_gives_what_an_earlier_result_cut_out() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let owner = ThreadId::from("t");
    rig.shell.call(&ctx(&rig, "cut"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    let job = rig.runtime.get(&owner, "task-cut").unwrap();
    let rows: Vec<String> = (0..200).map(|i| format!("row {i:03} {}", "y".repeat(48))).collect();
    printed(&rig, &job, (rows.join("\n") + "\n").as_bytes()).await;
    let read = body(rig.task.call(&ctx(&rig, "cut_1"), serde_json::json!({"action": "read", "task_id": "task-cut"})).await);
    printed(&rig, &job, b"LAST\n").await;
    let notice = notice_of(&rig, &told, &job).await;
    assert!(rows.iter().any(|row| !read.contains(row)), "the read is cut: {read}");
    for row in &rows {
        assert_ne!(read.contains(row), notice.contains(row), "each line is delivered once: {row}\n{read}\n---\n{notice}");
    }
    assert!(notice.contains("\nLAST\n"), "{notice}");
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
