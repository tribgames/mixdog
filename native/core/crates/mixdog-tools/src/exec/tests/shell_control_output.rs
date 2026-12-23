//! Shell control output reads and the live output tail.

use super::*;

#[tokio::test]
async fn shell_control_read_output_streams_chunks_and_reports_failed_exit() {
    let r = rig();
    let control = Arc::new(ShellControl::new(r.runtime.clone(), r.processes.clone()));
    let cancel = CancellationToken::new();
    let owner = ThreadId::from("t");

    r.shell.call(&ctx(&r, "out1"), serde_json::json!({"command": "npm test", "background": true})).await.unwrap();
    let job = r.runtime.get(&owner, "task-out1").unwrap();

    // Immediate read of empty running job returns offset 0.
    let first = control.read_output(&owner, "task-out1", 0, 0, &cancel).await;
    assert!(first.found && first.running && first.text.is_empty() && first.next_offset == 0);

    // Long-poll wakes as soon as stdout/stderr arrive.
    let reader = {
        let control = control.clone();
        let owner = owner.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { control.read_output(&owner, "task-out1", 0, 2_000, &cancel).await })
    };
    tokio::task::yield_now().await;
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-out1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"\x1b[32mPASS\x1b[0m a.test\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stderr, bytes: b"FAIL b.test\n".to_vec() });
    }
    let chunk = tokio::time::timeout(std::time::Duration::from_secs(5), reader).await.expect("long-poll wakes on output").unwrap();
    assert!(chunk.found && chunk.running);
    assert_eq!(chunk.offset, 0);
    assert_eq!(chunk.text, "PASS a.test\nFAIL b.test\n");
    assert_eq!(chunk.next_offset, chunk.text.len() as u64);

    // Long-poll at the current offset wakes on exit with completed status and non-zero exit code.
    let end_reader = {
        let control = control.clone();
        let owner = owner.clone();
        let cancel = cancel.clone();
        let next = chunk.next_offset;
        tokio::spawn(async move { control.read_output(&owner, "task-out1", next, 2_000, &cancel).await })
    };
    tokio::task::yield_now().await;
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-out1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(1), killed: None } });
    }
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), end_reader).await.expect("long-poll wakes on exit").unwrap();
    assert!(ended.found && !ended.running);
    assert_eq!(ended.status, "completed");
    assert_eq!(ended.exit_code, Some(1));
    assert!(ended.text.is_empty());
    tokio::time::timeout(std::time::Duration::from_secs(5), job.settled()).await.expect("job settles");

    // Re-reading from 0 after completion still returns the full visible log and exit metadata.
    let replay = control.read_output(&owner, "task-out1", 0, 0, &cancel).await;
    assert!(replay.found && !replay.running && replay.status == "completed" && replay.exit_code == Some(1));
    assert_eq!(replay.text, "PASS a.test\nFAIL b.test\n");

    // Another thread cannot read this job's output.
    let other = control.read_output(&ThreadId::from("other"), "task-out1", 0, 0, &cancel).await;
    assert!(!other.found);
}

#[tokio::test]
async fn running_foreground_shell_emits_live_output_tail_progress() {
    use mixdog_core_api::domain::tool::ProgressSink;
    use mixdog_core_api::domain::tool::ToolProgress;

    struct CaptureProgress {
        tails: std::sync::Mutex<Vec<String>>,
        notify: tokio::sync::Notify,
    }
    impl ProgressSink for CaptureProgress {
        fn progress(&self, progress: ToolProgress) {
            if let ToolProgress::Output(bytes) = progress {
                self.tails.lock().unwrap().push(String::from_utf8_lossy(&bytes).into_owned());
                self.notify.notify_waiters();
            }
        }
    }

    let r = rig();
    let capture = Arc::new(CaptureProgress { tails: std::sync::Mutex::new(Vec::new()), notify: tokio::sync::Notify::new() });
    let mut c = ctx(&r, "live1");
    c.progress = capture.clone();

    let shell = r.shell;
    let processes = r.processes;
    let handle = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": "npm test"})).await });

    // Wait for the fake process to be spawned.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if processes.senders.lock().unwrap().contains_key(&ProcessHandle("task-live1".into())) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "process never spawned");
        tokio::task::yield_now().await;
    }

    {
        let mut senders = processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-live1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"l1\nl2\nl3\nl4\nl5\nl6\nl7\n".to_vec() });
    }

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let notified = capture.notify.notified();
            if capture.tails.lock().unwrap().iter().any(|t| t == "l3\nl4\nl5\nl6\nl7") {
                return;
            }
            notified.await;
        }
    })
    .await
    .expect("live tail progress must emit the last 5 lines");

    {
        let mut senders = processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-live1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    handle.await.unwrap().unwrap();
}

// Paused clock: the pace window runs on tokio time, so a busy machine cannot spend it before the second read begins.
#[tokio::test(start_paused = true)]
async fn shell_control_read_output_paces_chatty_job_and_wakes_immediately_on_exit() {
    let r = rig();
    let control = Arc::new(ShellControl::new(r.runtime.clone(), r.processes.clone()));
    let cancel = CancellationToken::new();
    let owner = ThreadId::from("t");

    r.shell.call(&ctx(&r, "pace1"), serde_json::json!({"command": "npm run dev", "background": true})).await.unwrap();
    let job = r.runtime.get(&owner, "task-pace1").unwrap();

    // First chunk delivered immediately on open (`wait_ms = 0`).
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-pace1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"burst-0\n".to_vec() });
    }
    let mut updates = job.output_updates();
    while job.read_viewer_output(0).text.is_empty() {
        updates.changed().await.unwrap();
    }
    let first = control.read_output(&owner, "task-pace1", 0, 0, &cancel).await;
    assert_eq!(first.text, "burst-0\n");

    // Emit two rapid follow-up chunks right after the first delivery: a paced read must coalesce them
    // over the 80 ms pace window rather than returning back-to-back at round-trip rate.
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-pace1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"burst-1\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"burst-2\n".to_vec() });
    }
    let start = tokio::time::Instant::now();
    let second = control.read_output(&owner, "task-pace1", first.next_offset, 2_000, &cancel).await;
    let elapsed = start.elapsed();
    assert_eq!(second.text, "burst-1\nburst-2\n");
    assert!(
        elapsed >= std::time::Duration::from_millis(super::super::jobs::VIEWER_OUTPUT_PACE_MS / 2),
        "paced read returned too quickly ({elapsed:?}) for chatty job"
    );

    // Job exit during the pace window must wake immediately without waiting out the pace interval.
    let exit_reader = {
        let control = control.clone();
        let owner = owner.clone();
        let cancel = cancel.clone();
        let next = second.next_offset;
        tokio::spawn(async move { control.read_output(&owner, "task-pace1", next, 2_000, &cancel).await })
    };
    tokio::task::yield_now().await;
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-pace1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"final\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), exit_reader).await.expect("exit wakes paced read").unwrap();
    assert!(!ended.running);
    assert_eq!(ended.text, "final\n");
    assert_eq!(ended.exit_code, Some(0));
}

#[tokio::test]
async fn detached_shell_with_survivors_preserves_viewer_output_and_running_state() {
    struct GatedNotifier {
        gated: std::sync::atomic::AtomicBool,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl TaskNotifier for GatedNotifier {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
            if !self.gated.swap(true, std::sync::atomic::Ordering::SeqCst) {
                self.entered.notify_waiters();
                self.release.notified().await;
            }
            true
        }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let base = rig_full(
        Arc::new(OsPromptElevation),
        Some(Arc::new(GatedNotifier { gated: std::sync::atomic::AtomicBool::new(false), entered: entered.clone(), release: release.clone() })),
    );
    let watch = FakeSurvivors::new(true);
    let mut config = base.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    let control = ShellControl::new(runtime.clone(), base.processes.clone());
    let owner = ThreadId::from("t");
    let cancel = CancellationToken::new();

    shell.call(&ctx(&base, "survout"), serde_json::json!({"command": "spawn-bg", "background": true})).await.unwrap();
    let initial_job = runtime.get(&owner, "task-survout").unwrap();

    {
        let mut senders = base.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-survout".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"line-1\n".to_vec() });
    }
    let mut updates = initial_job.output_updates();
    while initial_job.read_viewer_output(0).text.is_empty() {
        updates.changed().await.unwrap();
    }
    let first = control.read_output(&owner, "task-survout", 0, 0, &cancel).await;
    assert!(first.found && first.running);
    assert_eq!(first.text, "line-1\n");
    let after_first = first.next_offset;
    assert_eq!(after_first, 7);

    // Emit final command output and exit while surviving children stay alive.
    {
        let mut senders = base.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-survout".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"line-2\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }

    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified()).await.expect("finish_job must reach notifier");

    // During report_finished (before track_survivors replaces the job), readers must keep seeing running:true.
    let during_notify = control.read_output(&owner, "task-survout", after_first, 0, &cancel).await;
    assert!(during_notify.found && during_notify.running, "must not report transient finished while continuing as survivors: {during_notify:?}");
    assert_eq!(during_notify.status, "running");
    assert_eq!(during_notify.exit_code, None);
    assert_eq!(during_notify.text, "line-2\n");
    assert_eq!((during_notify.offset, during_notify.next_offset, during_notify.truncated), (after_first, 14, false));

    let during_notify_caught_up = control.read_output(&owner, "task-survout", during_notify.next_offset, 0, &cancel).await;
    assert!(during_notify_caught_up.found && during_notify_caught_up.running);
    assert_eq!(
        (during_notify_caught_up.text.as_str(), during_notify_caught_up.offset, during_notify_caught_up.next_offset, during_notify_caught_up.truncated),
        ("", 14, 14, false)
    );

    release.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), initial_job.settled()).await.expect("initial job settles after notifier releases");

    let tracked = runtime.get(&owner, "task-survout").expect("tracked survivor job must replace exited job under same id");
    assert!(tracked.survivors);

    // After handoff to tracked survivors: caught-up poll keeps offset 14 (never resets to 0) and fresh poll sees full output.
    let after_handoff_poll = control.read_output(&owner, "task-survout", 14, 0, &cancel).await;
    assert!(after_handoff_poll.found && after_handoff_poll.running);
    assert_eq!(after_handoff_poll.status, "running");
    assert_eq!(
        (after_handoff_poll.text.as_str(), after_handoff_poll.offset, after_handoff_poll.next_offset, after_handoff_poll.truncated),
        ("", 14, 14, false)
    );

    let after_handoff_full = control.read_output(&owner, "task-survout", 0, 0, &cancel).await;
    assert!(after_handoff_full.found && after_handoff_full.running);
    assert_eq!(
        (after_handoff_full.text.as_str(), after_handoff_full.offset, after_handoff_full.next_offset, after_handoff_full.truncated),
        ("line-1\nline-2\n", 0, 14, false)
    );

    // Once survivors exit, output stays intact for retention and running transitions to false once.
    watch.gone.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), tracked.settled()).await.expect("tracked survivor job settles when children exit");

    let after_exit_poll = control.read_output(&owner, "task-survout", 14, 0, &cancel).await;
    assert!(after_exit_poll.found && !after_exit_poll.running);
    assert_eq!(after_exit_poll.status, "completed");
    assert_eq!((after_exit_poll.text.as_str(), after_exit_poll.offset, after_exit_poll.next_offset, after_exit_poll.truncated), ("", 14, 14, false));

    let after_exit_full = control.read_output(&owner, "task-survout", 0, 0, &cancel).await;
    assert!(after_exit_full.found && !after_exit_full.running);
    assert_eq!(after_exit_full.status, "completed");
    assert_eq!(
        (after_exit_full.text.as_str(), after_exit_full.offset, after_exit_full.next_offset, after_exit_full.truncated),
        ("line-1\nline-2\n", 0, 14, false)
    );
}
