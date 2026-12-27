//! Shell admission: slots, saturation queues and background priority.

use super::*;

#[tokio::test]
async fn shell_waits_for_slot_when_concurrent_limit_is_reached() {
    let rig = rig();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    let finish = |procs: &FakeProcesses, id: &str| {
        let mut senders = procs.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle(format!("task-{id}"))).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    };

    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg1"));
    let (s2, c2) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg2"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    let h2 = tokio::spawn(async move { s2.call(&c2, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 2);

    // A 3rd shell waits for a slot instead of failing with "too many running processes".
    let (s3, c3) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg3"));
    let h3 = tokio::spawn(async move {
        let env = |k: &str| (k == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "5000".to_owned());
        s3.run(&c3, serde_json::json!({"command": "echo waited-ok"}), false, &env).await
    });
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(2, 1)).await.expect("3rd shell queues");

    // Releasing one foreground slot lets the 3rd call run and return its output.
    finish(&rig.processes, "fg1");
    let _ = h1.await.unwrap().unwrap();
    let out3 = body(h3.await.unwrap());
    assert_eq!(out3, "[exit code: 0]\n\nwaited-ok\n");

    finish(&rig.processes, "fg2");
    let _ = h2.await.unwrap().unwrap();
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(0, 0)).await.expect("all foreground slots released");
}

#[tokio::test]
async fn saturated_shell_queues_as_background_task_and_runs_when_slot_frees() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let pool = Arc::new(LocalShellAdmission::new(1, 16));
    rig.runtime.set_admission(pool.clone());

    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "hold1"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 1);

    // When admission wait expires, the call queues as a background task instead of failing.
    let short_wait = |k: &str| (k == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "20".to_owned());
    let queued = rig.shell.run(&ctx(&rig, "q1"), serde_json::json!({"command": "echo queued-ok"}), false, &short_wait).await;
    let started = rig.runtime.get(&ThreadId::from("t"), "task-q1").expect("the queued task").started_ms;
    assert_eq!(
        queued.as_ref().ok().and_then(|out| out.meta.clone()),
        Some(
            serde_json::json!({"code": "shell-report", "executionId": "task-q1", "card": {"label": "echo queued-ok", "started": mixdog_js::time::iso_from_ms(started as i64)}})
        )
    );
    let queued_text = body(queued);
    assert!(queued_text.contains("task_id: task-q1"), "{queued_text}");
    assert!(queued_text.contains("queued as background task [task_id: task-q1] that starts when an execution slot frees"), "{queued_text}");
    assert!(!queued_text.contains("logs:"), "unstarted queued task has no log files yet: {queued_text}");

    let queued2_text = body(rig.shell.run(&ctx(&rig, "q2"), serde_json::json!({"command": "echo never-runs"}), false, &short_wait).await);
    assert!(queued2_text.contains("task_id: task-q2"), "{queued2_text}");
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(1, 2)).await.expect("both queued tasks wait on pool");
    assert_eq!(rig.processes.seen.lock().unwrap().len(), 1, "queued tasks wait before spawning");

    // Cancelling a queued task settles it cleanly without ever spawning it and without naming an uncreated output file.
    let cancelled = body(rig.task.call(&ctx(&rig, "cancel-q2"), serde_json::json!({"action": "cancel", "task_id": "task-q2"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-q2\ncancelled: shell/shell");
    let q2 = rig.runtime.get(&ThreadId::from("t"), "task-q2").unwrap();
    q2.settled().await;
    assert_eq!(q2.status(), JobStatus::Cancelled);
    {
        let notices = told.0.lock().unwrap();
        let (_, key, notice) = notices.iter().find(|(_, k, _)| k == "shell/task-q2/cancelled").expect("cancelled notification");
        assert_eq!(key, "shell/task-q2/cancelled");
        assert!(!notice.contains("<output-file>"), "unstarted task notification must not name an uncreated output file: {notice}");
    }

    // Finishing the foreground holder lets `task-q1` acquire the slot, run, and finish.
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-hold1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h1.await.unwrap().unwrap();
    let q1 = rig.runtime.get(&ThreadId::from("t"), "task-q1").unwrap();
    q1.settled().await;
    assert_eq!(q1.status(), JobStatus::Completed);
    let waited = body(rig.task.call(&ctx(&rig, "read-q1"), serde_json::json!({"action": "read", "task_id": "task-q1"})).await);
    assert!(waited.contains("queued-ok"), "{waited}");
    assert_eq!(rig.processes.seen.lock().unwrap().len(), 2, "only hold1 and q1 spawned");
    // Observe the queued task's lease release instead of assuming it already ran before q1.settled() returned here.
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(0, 0)).await.expect("queued task releases slot after settling");
}

#[tokio::test]
async fn queued_powershell_stdin_write_failure_reports_input_failure_not_cancelled() {
    let told = Arc::new(Told::default());
    let rig = rig_shell(mixdog_rt::testing::tokens(), Arc::new(OsPromptElevation), Some(told.clone()), true);
    let pool = Arc::new(LocalShellAdmission::new(1, 16));
    rig.runtime.set_admission(pool.clone());

    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "ps-hold"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 1);

    let short_wait = |k: &str| (k == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "20".to_owned());
    let queued = body(rig.shell.run(&ctx(&rig, "ps-q1"), serde_json::json!({"command": "echo hi"}), false, &short_wait).await);
    assert!(queued.contains("task_id: task-ps-q1"), "{queued}");
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(1, 1)).await.expect("queued powershell task waits");

    // Break stdin writes before releasing the slot so the queued PowerShell job fails to receive its script.
    rig.processes.refuse_write.store(true, std::sync::atomic::Ordering::SeqCst);
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-ps-hold".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h1.await.unwrap().unwrap();

    let q1 = rig.runtime.get(&ThreadId::from("t"), "task-ps-q1").unwrap();
    q1.settled().await;
    assert_eq!(q1.status(), JobStatus::Failed);
    let read = body(rig.task.call(&ctx(&rig, "read-ps-q1"), serde_json::json!({"action": "read", "task_id": "task-ps-q1"})).await);
    assert!(read.contains("status: failed"), "{read}");
    assert!(read.contains("[stdin write failed]"), "{read}");
    assert!(!read.contains("was cancelled"), "{read}");
    {
        let notices = told.0.lock().unwrap();
        let (_, _, notice) = notices.iter().find(|(_, k, _)| k == "shell/task-ps-q1/failed").expect("failed notification");
        assert!(notice.contains("[stdin write failed]"), "{notice}");
        assert!(!notice.contains("was cancelled"), "{notice}");
    }
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(0, 0)).await.expect("slot released after stdin failure");
}

#[tokio::test]
async fn running_background_jobs_do_not_count_toward_shell_limit() {
    let rig = rig();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    // Start 3 running background jobs when max_shells is 2: none hold a foreground shell slot.
    for id in ["bg1", "bg2", "bg3"] {
        let out = body(rig.shell.call(&ctx(&rig, id), serde_json::json!({"command": "sleep 100", "background": true})).await);
        assert!(out.contains(&format!("task_id: task-{id}")), "{out}");
    }
    assert_eq!(pool.active(), 0, "background jobs release their shell slot on promotion");
    assert_eq!(rig.runtime.list(&ThreadId::from("t")).len(), 3);

    // 2 foreground shells still run concurrently while all 3 background jobs keep running.
    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg1"));
    let (s2, c2) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg2"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    let h2 = tokio::spawn(async move { s2.call(&c2, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 2);

    // Promoting a foreground shell via hold expiry (answer_by) also releases its slot immediately.
    let mut c3 = ctx(&rig, "promo1");
    c3.options.answer_by = Some(std::time::Instant::now() + std::time::Duration::from_millis(15));
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fg1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h1.await.unwrap().unwrap();
    assert_eq!(pool.active(), 1);
    let promoted = body(rig.shell.call(&c3, serde_json::json!({"command": "npm run dev"})).await);
    assert!(promoted.contains("task_id: task-promo1"), "{promoted}");
    assert_eq!(pool.active(), 1, "only fg2 still holds a foreground slot");

    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fg2".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h2.await.unwrap().unwrap();
    assert_eq!(pool.active(), 0);

    for id in ["task-bg1", "task-bg2", "task-bg3", "task-promo1"] {
        rig.task.call(&ctx(&rig, &format!("c-{id}")), serde_json::json!({"action": "cancel", "task_id": id})).await.unwrap();
    }
}

#[cfg(windows)]
type PriorityRaw = Option<u32>;

#[cfg(unix)]
type PriorityRaw = Option<i32>;
