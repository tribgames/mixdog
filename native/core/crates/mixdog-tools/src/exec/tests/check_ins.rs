//! Check-ins on silent background shells.

use super::*;

/// What a check-in test's owner was told, in order, as `(execution id, status, text)`; a withdrawal has status `withdrawn`. Each
/// check-in told wakes `entered`; while `hold` is set, its delivery then waits for `release`.
#[derive(Default)]
struct CheckInNotices {
    told: std::sync::Mutex<Vec<(String, String, String)>>,
    hold: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl CheckInNotices {
    fn check_ins(&self) -> Vec<(String, String)> {
        self.told
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, status, _)| status == super::super::CHECK_IN_STATUS)
            .map(|(id, _, text)| (id.clone(), text.clone()))
            .collect()
    }
    fn statuses(&self) -> Vec<(String, String)> {
        self.told.lock().unwrap().iter().map(|(id, status, _)| (id.clone(), status.clone())).collect()
    }
}

#[async_trait]
impl TaskNotifier for CheckInNotices {
    async fn finished(&self, _: &ThreadId, _: &str, task_id: &str, status: &str, notification: String) -> bool {
        self.told.lock().unwrap().push((task_id.to_owned(), status.to_owned(), notification));
        if status == super::super::CHECK_IN_STATUS {
            self.entered.notify_one();
            if self.hold.load(std::sync::atomic::Ordering::SeqCst) {
                self.release.notified().await;
            }
        }
        true
    }
    async fn withdraw(&self, _: &ThreadId, execution_id: &str) {
        self.told.lock().unwrap().push((execution_id.to_owned(), "withdrawn".to_owned(), String::new()));
    }
}

/// The owner's queue as the hub asks it: the notification it holds, and whether its thread is loaded (else it cannot tell).
struct CheckInQueue {
    held: std::sync::Mutex<Option<String>>,
    loaded: std::sync::atomic::AtomicBool,
}

impl super::super::wake::QueuedWake for CheckInQueue {
    fn take_queued(&self, _: &ThreadId, _: Option<&str>) -> Option<super::super::WakeReason> {
        None
    }
    fn queued(&self, _: &ThreadId, execution_id: &str) -> Option<bool> {
        self.loaded.load(std::sync::atomic::Ordering::SeqCst).then(|| self.held.lock().unwrap().as_deref() == Some(execution_id))
    }
}

const MIN: u64 = 60_000;

/// A runtime over `rig` whose clock reads `now`, telling `notices` and asking a loaded queue that holds nothing, with no watcher
/// of its own: the test looks at the shells itself.
fn check_in_runtime(rig: &Rig, now: &Arc<std::sync::atomic::AtomicU64>, notices: &Arc<CheckInNotices>) -> (Arc<ExecRuntime>, Arc<CheckInQueue>) {
    let queue = Arc::new(CheckInQueue { held: std::sync::Mutex::default(), loaded: std::sync::atomic::AtomicBool::new(true) });
    let mut config = rig.runtime.config.clone_for_test();
    let clock = now.clone();
    config.now_ms = Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst));
    config.notifier = Some(notices.clone());
    config.wake.register_queued(queue.clone());
    let runtime = ExecRuntime::new(config);
    runtime.check_in_watchers.store(false, std::sync::atomic::Ordering::SeqCst);
    (runtime, queue)
}

fn exit_process(rig: &Rig, task_id: &str) {
    let mut senders = rig.processes.senders.lock().unwrap();
    let (tx, seq) = senders.get_mut(&ProcessHandle(task_id.into())).unwrap();
    send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
}

/// Quiet check-ins: a background shell silent for 10 minutes gets its owner one notification that is not a completion (status
/// `check-in`); the next waits for another 20, then 40 minutes of silence (doubling to 80), counted from the check-in; none goes
/// while the last one may still wait in the owner's queue, whether the queue still holds it or its thread is not loaded to
/// tell; other silent shells are listed in it; output restarts the silence; the user's new turn starts the waits over from that
/// turn; a shell's end takes its check-in back out of the queue before its completion is told, and the owner's check-ins are
/// dropped once no shell runs.
#[tokio::test]
async fn a_silent_background_shell_gets_check_ins_that_back_off_and_reset() {
    assert_eq!((0..6).map(super::super::check_in_interval_ms).collect::<Vec<_>>(), [10 * MIN, 20 * MIN, 40 * MIN, 80 * MIN, 80 * MIN, 80 * MIN]);

    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let at = |minutes: u64| now.store(golden_ms() + minutes * MIN, std::sync::atomic::Ordering::SeqCst);
    let notices = Arc::new(CheckInNotices::default());
    let (runtime, queue) = check_in_runtime(&rig, &now, &notices);
    let shell = ShellTool::new(runtime.clone());
    let owner = ThreadId::from("t");
    shell.call(&ctx(&rig, "k1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    at(1);
    shell.call(&ctx(&rig, "k2"), serde_json::json!({"command": "sleep 200", "background": true})).await.unwrap();

    at(9);
    assert_eq!(runtime.check_in(&owner).await, Some(MIN), "not silent long enough yet");
    assert!(notices.check_ins().is_empty());

    at(10);
    assert_eq!(runtime.check_in(&owner).await, Some(20 * MIN));
    let first = notices.check_ins();
    assert_eq!(first.len(), 1);
    let (id, text) = &first[0];
    assert!(id.starts_with("task-k1:check-in:"), "{id}");
    assert!(
        text.contains("<status>running</status>") && text.contains("Check-in, not a completion: background shell task task-k1 wrote no output for 10m"),
        "{text}"
    );
    assert!(text.contains("cancel it (task cancel)") && text.contains("after another 20 minutes") && !text.contains("Other background shells"), "{text}");
    assert!(
        text.contains("If it is progressing, leave it and end the turn; the final answer goes out once the task ends.")
            && text.contains("if another session is waiting for this one's result, first send that result (session tool, action \"report\"), because nothing reaches it while this command runs; then end the turn."),
        "{text}"
    );

    *queue.held.lock().unwrap() = Some(id.clone());
    at(30);
    assert_eq!(runtime.check_in(&owner).await, Some(20 * MIN), "the last check-in still waits in the queue");
    *queue.held.lock().unwrap() = None;
    queue.loaded.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(runtime.check_in(&owner).await, Some(20 * MIN), "a thread not loaded may still hold it");
    assert_eq!(notices.check_ins().len(), 1);
    queue.loaded.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(runtime.check_in(&owner).await, Some(40 * MIN));
    let second = notices.check_ins();
    assert_eq!(second.len(), 2);
    assert!(second[1].0.starts_with("task-k1:check-in:"), "{second:?}");
    assert!(
        second[1].1.contains("wrote no output for 30m")
            && second[1].1.contains("after another 40 minutes")
            && second[1].1.contains("Other background shells without output:\n- task-k2 for 29m: sleep 200"),
        "{}",
        second[1].1
    );

    let k2 = runtime.get(&owner, "task-k2").unwrap();
    exit_process(&rig, "task-k2");
    k2.settled().await;
    assert!(!notices.statuses().iter().any(|(_, status)| status == "withdrawn"), "k2 had no check-in of its own");
    at(40);
    let k1 = runtime.get(&owner, "task-k1").unwrap();
    let mut taken = k1.output_updates();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-k1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"tick\n".to_vec() });
    }
    taken.changed().await.expect("the collector takes the output");
    at(75);
    assert_eq!(runtime.check_in(&owner).await, Some(5 * MIN), "output restarted the silence");
    assert_eq!(notices.check_ins().len(), 2);

    runtime.config.wake.user_prompt(&owner);
    assert_eq!(runtime.check_in(&owner).await, Some(10 * MIN), "the user's new turn starts the waits over from that turn");
    at(85);
    assert_eq!(runtime.check_in(&owner).await, Some(20 * MIN));
    let third = notices.check_ins();
    assert_eq!(third.len(), 3);
    assert!(third[2].1.contains("wrote no output for 45m") && third[2].1.contains("after another 20 minutes"), "{}", third[2].1);

    exit_process(&rig, "task-k1");
    k1.settled().await;
    let told = notices.statuses();
    let withdrawn = told.iter().position(|(id, status)| *id == third[2].0 && status == "withdrawn").expect("k1's end takes its check-in back");
    let completed = told.iter().position(|(id, status)| id == "task-k1" && status == "completed").expect("k1's completion");
    assert!(withdrawn < completed, "{told:?}");
    assert_eq!(runtime.check_in(&owner).await, None, "no background shell left: the watcher ends");
    assert_eq!(runtime.check_in_owners(), 0, "the owner's check-ins are dropped with it");
    assert_eq!(notices.check_ins().len(), 3);
}

/// A check-in being delivered when its shell ends lands before the shell's completion, and the end takes it back out after it
/// landed; an undo that discards a shell takes its check-in back out too, once.
#[tokio::test]
async fn a_check_in_is_taken_back_after_it_lands_when_its_shell_ends_or_is_undone() {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let at = |minutes: u64| now.store(golden_ms() + minutes * MIN, std::sync::atomic::Ordering::SeqCst);
    let notices = Arc::new(CheckInNotices::default());
    notices.hold.store(true, std::sync::atomic::Ordering::SeqCst);
    let (runtime, _queue) = check_in_runtime(&rig, &now, &notices);
    let shell = ShellTool::new(runtime.clone());
    let owner = ThreadId::from("t");
    shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();

    at(10);
    let delivering = tokio::spawn({
        let (runtime, owner) = (runtime.clone(), owner.clone());
        async move { runtime.check_in(&owner).await }
    });
    notices.entered.notified().await;
    let c1 = runtime.get(&owner, "task-c1").unwrap();
    exit_process(&rig, "task-c1");
    notices.release.notify_one();
    assert_eq!(delivering.await.unwrap(), Some(20 * MIN));
    c1.settled().await;
    let told = notices.statuses();
    let check_in = told[0].0.clone();
    assert!(check_in.starts_with("task-c1:check-in:") && told[0].1 == super::super::CHECK_IN_STATUS, "{told:?}");
    assert_eq!(told[1..], [(check_in, "withdrawn".to_owned()), ("task-c1".to_owned(), "completed".to_owned())], "{told:?}");

    notices.hold.store(false, std::sync::atomic::Ordering::SeqCst);
    at(20);
    shell.call(&ctx(&rig, "c2"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    at(41);
    assert_eq!(runtime.check_in(&owner).await, Some(40 * MIN));
    let check_in = notices.check_ins().last().expect("c2's check-in").0.clone();
    assert!(check_in.starts_with("task-c2:check-in:"), "{check_in}");
    runtime.withdraw_check_in("task-c2").await;
    runtime.withdraw_check_in("task-c2").await;
    let withdrawn: Vec<_> = notices.statuses().into_iter().filter(|(_, status)| status == "withdrawn").collect();
    assert_eq!(withdrawn.last(), Some(&(check_in, "withdrawn".to_owned())));
    assert_eq!(withdrawn.len(), 2, "taken back once");
}

/// A shell queued for an execution slot is no silent shell while it waits: its silence counts from its process's start.
#[tokio::test]
async fn a_queued_shell_is_silent_only_from_its_start() {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let at = |minutes: u64| now.store(golden_ms() + minutes * MIN, std::sync::atomic::Ordering::SeqCst);
    let notices = Arc::new(CheckInNotices::default());
    let (runtime, _queue) = check_in_runtime(&rig, &now, &notices);
    let owner = ThreadId::from("t");
    let (job, cancel, logs) =
        runtime.start_queued("task-q1".into(), "sleep 300".into(), rig.dir.path().to_string_lossy().into_owned(), owner.clone(), 0, None, None);
    at(10);
    assert_eq!(runtime.check_in(&owner).await, None, "a shell waiting for a slot is not silent");
    let request = SpawnRequest {
        handle: job.handle.clone(),
        command: CommandSpec::Shell { script: "sleep 300".into(), shell: None },
        cwd: AbsPath::new(rig.dir.path()).unwrap(),
        env: EnvSpec::default(),
        pty: None,
        stdin_piped: false,
        output: OutputMode::Separate,
        owner: ProcessOwner::Tool { thread_id: owner.clone(), tool_call_id: ToolCallId::from("q1") },
        time_limit: None,
        no_child_processes: false,
    };
    runtime.attach_queued(&job, &rig.manager, request, logs, &cancel, None).await.expect("the queued shell starts");
    at(19);
    assert_eq!(runtime.check_in(&owner).await, Some(MIN), "silent for 9 minutes since its start, not 19");
    assert!(notices.check_ins().is_empty());
    at(20);
    assert_eq!(runtime.check_in(&owner).await, Some(20 * MIN));
    let told = notices.check_ins();
    assert!(told.len() == 1 && told[0].1.contains("wrote no output for 10m"), "{told:?}");
}

/// The watcher looks again as soon as the owner's user sends a turn: the next check-in comes 10 minutes after that turn.
#[tokio::test(start_paused = true)]
async fn a_users_turn_restarts_the_check_in_wait_at_once() {
    let rig = rig();
    let begun = tokio::time::Instant::now();
    let notices = Arc::new(CheckInNotices::default());
    let mut config = rig.runtime.config.clone_for_test();
    config.now_ms = Arc::new(move || golden_ms() + begun.elapsed().as_millis() as u64);
    config.notifier = Some(notices.clone());
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    let owner = ThreadId::from("t");
    shell.call(&ctx(&rig, "w1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(3 * MIN)).await;
    runtime.config.wake.user_prompt(&owner);
    notices.entered.notified().await;
    let at = begun.elapsed().as_millis() as u64;
    assert!((13 * MIN..13 * MIN + 2_000).contains(&at), "the check-in came {at} ms in, not 10 minutes after the turn at 3 minutes");
}
