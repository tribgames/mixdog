//! A job's retention, tail replays, folder notes, limits and silence warnings.

use super::*;

/// A runtime whose job clock and task registry share one movable clock, with a finished background job `task-x1` of owner `t`.
async fn finished_background_job() -> (Rig, Arc<ExecRuntime>, Arc<std::sync::atomic::AtomicU64>, Arc<Job>) {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let mut config = rig.runtime.config.clone_for_test();
    let clock = now.clone();
    config.now_ms = Arc::new({
        let clock = clock.clone();
        move || clock.load(std::sync::atomic::Ordering::SeqCst)
    });
    config.tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(Strips(tokio::sync::watch::channel(0u64).0)), move || {
        clock.load(std::sync::atomic::Ordering::SeqCst)
    }));
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    shell.call(&ctx(&rig, "x1"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    let job = runtime.get(&ThreadId::from("t"), "task-x1").unwrap();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    job.settled().await;
    (rig, runtime, now, job)
}

/// A finished background job that left the runtime after its retention takes its row in the task registry with it: nothing else
/// would ever release it.
#[tokio::test]
async fn an_expired_job_takes_its_registry_row_with_it() {
    let (_rig, runtime, now, _job) = finished_background_job().await;
    let owner = ThreadId::from("t");
    assert_eq!(runtime.config.tasks.list().len(), 1);
    now.store(golden_ms() + 31 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    assert!(runtime.get(&owner, "task-x1").is_none());
    assert!(runtime.config.tasks.list().is_empty());
}

/// A cancelled job whose descendants survive is held with its termination unconfirmed: its job and row stay past the retention, so it
/// can still be listed and stopped.
#[tokio::test]
async fn a_job_with_unconfirmed_termination_outlives_its_retention() {
    let (_rig, runtime, now, _job) = finished_background_job().await;
    let owner = ThreadId::from("t");
    runtime.config.tasks.set_termination_unconfirmed("task-x1", true).unwrap();
    now.store(golden_ms() + 31 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    assert!(runtime.get(&owner, "task-x1").is_some());
    assert!(runtime.config.tasks.get("task-x1").is_some());
}

/// The row goes when the strip stops listing it (its own deadline, one millisecond past the retention), not a millisecond before.
#[tokio::test]
async fn a_row_the_strip_still_lists_is_not_released() {
    let (_rig, runtime, now, _job) = finished_background_job().await;
    let owner = ThreadId::from("t");
    let finished = runtime.config.tasks.get("task-x1").unwrap().finished_at_ms.unwrap();
    now.store(finished + mixdog_spawn::tasks::FINISHED_RETENTION_MS, std::sync::atomic::Ordering::SeqCst);
    assert!(runtime.get(&owner, "task-x1").is_some());
    assert!(runtime.config.tasks.get("task-x1").is_some());
    now.store(finished + mixdog_spawn::tasks::FINISHED_RETENTION_MS + 1, std::sync::atomic::Ordering::SeqCst);
    assert!(runtime.get(&owner, "task-x1").is_none());
    assert!(runtime.config.tasks.get("task-x1").is_none());
}

/// A tail replay leaves a task's read cursor where the last read stopped (`readShellTaskOutput`: an explicit tail read never
/// changes the incremental cursor), so the next `new` read still shows what no earlier one delivered.
#[tokio::test]
async fn a_tail_replay_leaves_the_next_read_where_the_last_one_stopped() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    let job = rig.runtime.get(&ThreadId::from("t"), "task-a").unwrap();
    // `echo done-out` in the background prints what the test sends it.
    let print = |bytes: &[u8]| {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        print_chunked(tx, seq, bytes);
    };
    let read = |output: &str| serde_json::json!({"action": "read", "task_id": "task-a", "output": output});

    print(b"alpha-out\n".as_slice());
    while job.captured().0.len() < "alpha-out\n".len() {
        tokio::task::yield_now().await;
    }
    let first = body(rig.task.call(&ctx(&rig, "r1"), read("new")).await);
    assert!(first.contains("[stdout]\nalpha-out"), "{first}");
    print(b"beta-out\n".as_slice());
    while job.captured().0.len() < "alpha-out\nbeta-out\n".len() {
        tokio::task::yield_now().await;
    }
    let tail = body(rig.task.call(&ctx(&rig, "r2"), read("tail")).await);
    assert!(tail.contains("[stdout]\nalpha-out\nbeta-out"), "{tail}");
    let next = body(rig.task.call(&ctx(&rig, "r3"), read("new")).await);
    assert!(next.contains("[stdout]\nbeta-out") && !next.contains("alpha-out"), "{next}");
}

/// Every finished shell call — failed or refused included — tells the turn review the folder it
/// ran in (Node `noteCommandToolSettled(effectiveToolCwd(...))` → `noteTurnWorktreeChange([cwd])`),
/// and the end of a background task does too (`completeBackgroundTask`).
#[tokio::test]
async fn a_settled_shell_command_notes_its_folder_for_the_turn_review() {
    let rig = rig();
    let session = rig.dir.path().to_string_lossy().into_owned();
    let notes = || rig.review.notes.lock().unwrap().clone();
    rig.shell.call(&ctx(&rig, "n1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    // A folder that does not exist fails the call, and the folder is still noted, resolved.
    rig.shell.call(&ctx(&rig, "n2"), serde_json::json!({"command": "echo hi", "cwd": "sub/../gone"})).await.unwrap_err();
    // So does a refused command and an invalid call.
    rig.shell.call(&ctx(&rig, "n3"), serde_json::json!({"command": "shutdown now"})).await.unwrap_err();
    rig.shell.call(&ctx(&rig, "n4"), serde_json::json!({"nope": 1})).await.unwrap_err();
    let gone = rig.dir.path().join("gone").to_string_lossy().into_owned();
    assert_eq!(notes(), vec![Some(vec![session.clone()]), Some(vec![gone]), Some(vec![session.clone()]), Some(vec![session.clone()])]);

    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    assert_eq!(notes().len(), 5);
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().find(|(tx, _)| !tx.is_closed()).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    rig.runtime.get(&ThreadId::from("t"), "task-a").unwrap().settled().await;
    assert_eq!(notes().len(), 6);
    assert_eq!(notes()[5], Some(vec![session]));
}

/// A promoted command that hits its run limit says how much of the limit was left at promotion
/// (Node: `error: timed out after 985 ms`, counted from the process start). On the paused clock a busy machine adds
/// nothing to the hold of `wait_ms`.
#[tokio::test(start_paused = true)]
async fn a_promoted_command_that_hits_its_limit_reports_the_remainder() {
    let mut rig = rig();
    let begun = tokio::time::Instant::now();
    let mut config = rig.runtime.config.clone_for_test();
    config.now_ms = Arc::new(move || golden_ms() + begun.elapsed().as_millis() as u64);
    rig.runtime = ExecRuntime::new(config);
    rig.shell = ShellTool::new(rig.runtime.clone());
    rig.task = TaskTool::new(rig.runtime.clone());
    rig.shell.call(&ctx(&rig, "l1"), serde_json::json!({"command": "run-limited", "timeout_ms": 4000, "wait_ms": 1000})).await.unwrap();
    let c = ctx(&rig, "l2");
    rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-l1"})).await.unwrap();
    let read = body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-l1"})).await);
    assert!(read.contains("status: failed\nexit_code: 124\ntimed_out: true\n"), "{read}");
    let left = regex::Regex::new(r"error: timed out after (\d+) ms").unwrap().captures(&read).unwrap()[1].parse::<u64>().unwrap();
    assert!((2900..=3000).contains(&left), "{left}: {read}");
}

/// A running task quiet past the threshold says so on read, in the digest and in the list; any
/// output resets the clock. Derived from the last output on read — no timer.
#[tokio::test]
async fn a_quiet_running_task_carries_the_silence_warning() {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let mut config = rig.runtime.config.clone_for_test();
    let clock = now.clone();
    config.now_ms = Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst));
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime));
    shell.call(&ctx(&rig, "q1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let c = ctx(&rig, "q2");
    let fresh = body(task.call(&c, serde_json::json!({"action": "read", "task_id": "task-q1"})).await);
    assert!(!fresh.contains("output_silence"), "{fresh}");
    now.store(golden_ms() + 601_000, std::sync::atomic::Ordering::SeqCst);
    let read = body(task.call(&c, serde_json::json!({"action": "read", "task_id": "task-q1"})).await);
    assert!(read.contains("\noutput_silence: no output for 10m — may be hung; inspect or cancel\nlogs: "), "{read}");
    let listed = body(task.call(&c, serde_json::json!({"action": "list"})).await);
    assert!(listed.ends_with("[output silence]\n- task-q1 no output for 10m — may be hung; inspect or cancel"), "{listed}");
}
