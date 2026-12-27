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

/// The owner's queue as the hub asks it: the notification it holds, whether its thread is loaded (else it cannot tell), and
/// whether it is an agent's that has ended its turn.
struct CheckInQueue {
    held: std::sync::Mutex<Option<String>>,
    loaded: std::sync::atomic::AtomicBool,
    left: std::sync::atomic::AtomicBool,
}

impl super::super::wake::QueuedWake for CheckInQueue {
    fn take_queued(&self, _: &ThreadId, _: Option<&str>) -> Option<super::super::WakeReason> {
        None
    }
    fn queued(&self, _: &ThreadId, execution_id: &str) -> Option<bool> {
        self.loaded.load(std::sync::atomic::Ordering::SeqCst).then(|| self.held.lock().unwrap().as_deref() == Some(execution_id))
    }
    fn agent_left(&self, _: &ThreadId) -> bool {
        self.left.load(std::sync::atomic::Ordering::SeqCst)
    }
}

const MIN: u64 = 60_000;

/// A runtime over `rig` whose clock reads `now`, telling `notices` and asking a loaded queue that holds nothing, with no watcher
/// of its own: the test looks at the shells itself.
fn check_in_runtime(rig: &Rig, now: &Arc<std::sync::atomic::AtomicU64>, notices: &Arc<CheckInNotices>) -> (Arc<ExecRuntime>, Arc<CheckInQueue>) {
    watched_runtime(rig, now, notices, None)
}

/// [`check_in_runtime`] whose processes' use `watch` reads.
fn watched_runtime(
    rig: &Rig,
    now: &Arc<std::sync::atomic::AtomicU64>,
    notices: &Arc<CheckInNotices>,
    watch: Option<Arc<dyn SurvivorWatch>>,
) -> (Arc<ExecRuntime>, Arc<CheckInQueue>) {
    let queue = Arc::new(CheckInQueue { held: std::sync::Mutex::default(), loaded: true.into(), left: false.into() });
    let mut config = rig.runtime.config.clone_for_test();
    let clock = now.clone();
    config.now_ms = Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst));
    config.notifier = Some(notices.clone());
    config.survivors = watch;
    config.wake.register_queued(queue.clone());
    let runtime = ExecRuntime::new(config);
    runtime.check_in_watchers.store(false, std::sync::atomic::Ordering::SeqCst);
    (runtime, queue)
}

/// The one reading of every command's processes, set by the test, and how often the processes were read.
#[derive(Default)]
struct ScriptedUse {
    used: std::sync::Mutex<Option<TreeUse>>,
    reads: std::sync::atomic::AtomicUsize,
}

impl ScriptedUse {
    fn cpu_seconds(&self, seconds: u64) {
        *self.used.lock().unwrap() = Some(TreeUse { cpu_us: seconds * 1_000_000, io_bytes: 0 });
    }
    fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }
}

struct UseWatch(Arc<ScriptedUse>);

#[async_trait]
impl SurvivorWatch for UseWatch {
    fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
        None
    }
    async fn wait_gone(&self, _: &ProcessHandle, _: &CancellationToken) -> bool {
        true
    }
    async fn kill(&self, _: &ProcessHandle) -> bool {
        true
    }
    fn used(&self, handles: &[ProcessHandle]) -> Vec<Option<TreeUse>> {
        self.0.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        vec![*self.0.used.lock().unwrap(); handles.len()]
    }
}

/// Waits until the reading taken as `job` moved to the background is kept.
async fn noted(job: &Job) {
    while !job.activity_noted() {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

async fn print(rig: &Rig, job: &Job, bytes: &[u8]) {
    let mut taken = job.output_updates();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: bytes.to_vec() });
    }
    taken.changed().await.expect("the collector takes the output");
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
        text.contains("If it is making progress or is meant to keep running (a server, a watcher), leave it and end the turn without writing to the user.")
            && !text.contains("processes are active")
            && text.contains("first send that result (session tool, action \"report\"), because nothing reaches it while this command runs."),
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
    print(&rig, &k1, b"tick\n").await;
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
        runtime.start_queued("task-q1".into(), "sleep 300".into(), None, rig.dir.path().to_string_lossy().into_owned(), owner.clone(), 0, None, None);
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

/// A silent shell whose processes work gets no check-in and is read once an interval, until it was silent for the longest one:
/// then one says that they are active. Once they stop, the next check-in comes as for any silent shell.
#[tokio::test]
async fn a_silent_shell_that_works_is_checked_in_only_after_the_longest_interval() {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let at = |minutes: u64| now.store(golden_ms() + minutes * MIN, std::sync::atomic::Ordering::SeqCst);
    let notices = Arc::new(CheckInNotices::default());
    let used = Arc::new(ScriptedUse::default());
    used.cpu_seconds(1);
    let (runtime, _queue) = watched_runtime(&rig, &now, &notices, Some(Arc::new(UseWatch(used.clone()))));
    let shell = ShellTool::new(runtime.clone());
    let owner = ThreadId::from("t");
    shell.call(&ctx(&rig, "a1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    noted(&runtime.get(&owner, "task-a1").unwrap()).await;

    for minutes in (10..80).step_by(10) {
        at(minutes);
        used.cpu_seconds(minutes * 6);
        assert_eq!(runtime.check_in(&owner).await, Some(10 * MIN), "working at {minutes} minutes");
    }
    at(75);
    assert_eq!(runtime.check_in(&owner).await, Some(5 * MIN));
    assert_eq!((used.reads(), notices.check_ins().len()), (8, 0), "one reading as it started and one an interval");
    at(80);
    used.cpu_seconds(480);
    assert_eq!(runtime.check_in(&owner).await, Some(20 * MIN));
    let first = notices.check_ins();
    assert!(first.len() == 1 && first[0].1.contains("wrote no output for 1h") && first[0].1.contains("Its processes are active: "), "{first:?}");
    let short = mixdog_protocol::short_note::short_note(&first[0].1).expect("a check-in");
    assert!(short.contains("Its processes are active") && short.contains("Next check-in after 20 more silent minutes."), "{short}");

    at(100);
    used.cpu_seconds(481);
    assert_eq!(runtime.check_in(&owner).await, Some(40 * MIN), "a second of background noise in 20 minutes is no work");
    let second = notices.check_ins();
    assert!(second.len() == 2 && !second[1].1.contains("processes are active"), "{second:?}");

    at(140);
    used.cpu_seconds(700);
    assert_eq!(runtime.check_in(&owner).await, Some(40 * MIN));
    runtime.config.wake.user_prompt(&owner);
    assert_eq!(runtime.check_in(&owner).await, Some(10 * MIN), "the user's turn starts the looks over too");
}

/// A silent shell that works, left by an agent that has ended its turn, gets its check-in after 20 minutes and then after 20 and
/// 40 more: it says that the processes are active and that the agent may no longer need it. While the agent runs a turn, the shell
/// is told of as any other.
#[tokio::test]
async fn a_working_shell_an_agent_left_is_checked_in_after_twenty_minutes() {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let notices = Arc::new(CheckInNotices::default());
    let used = Arc::new(ScriptedUse::default());
    used.cpu_seconds(1);
    let (runtime, queue) = watched_runtime(&rig, &now, &notices, Some(Arc::new(UseWatch(used.clone()))));
    queue.left.store(true, std::sync::atomic::Ordering::SeqCst);
    let owner = ThreadId::from("t");
    ShellTool::new(runtime.clone()).call(&ctx(&rig, "l1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    noted(&runtime.get(&owner, "task-l1").unwrap()).await;
    let look = async |minutes: u64| {
        now.store(golden_ms() + minutes * MIN, std::sync::atomic::Ordering::SeqCst);
        used.cpu_seconds(1 + minutes * 6);
        (runtime.check_in(&owner).await.map(|ms| ms / MIN), notices.check_ins().len())
    };
    assert_eq!(look(10).await, (Some(10), 0));
    assert_eq!(look(20).await, (Some(20), 1));
    let text = notices.check_ins()[0].1.clone();
    assert!(
        text.contains("This is a check-in; the task is still running. Its processes are active: ")
            && text.contains(" You ended your turn while it runs: if it only waits for something that has happened or is no longer needed, cancel it."),
        "{text}"
    );
    let short = mixdog_protocol::short_note::short_note(&text).expect("a check-in");
    assert!(short.contains("endless loop. You ended your turn while it runs: "), "{short}");
    assert_eq!(look(40).await, (Some(40), 2));
    queue.left.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(look(80).await, (Some(40), 2), "the agent works again and looks after its own");
}

/// Every shell due at a look is read by the one reading of the processes, for a check-in and for a prompt alike.
#[tokio::test]
async fn all_shells_of_a_look_are_read_at_once() {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let notices = Arc::new(CheckInNotices::default());
    let used = Arc::new(ScriptedUse::default());
    used.cpu_seconds(1);
    let (runtime, _queue) = watched_runtime(&rig, &now, &notices, Some(Arc::new(UseWatch(used.clone()))));
    let shell = ShellTool::new(runtime.clone());
    let owner = ThreadId::from("t");
    for call in ["m1", "m2", "m3"] {
        shell.call(&ctx(&rig, call), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
        let job = runtime.get(&owner, &format!("task-{call}")).unwrap();
        noted(&job).await;
        print(&rig, &job, b"Proceed? ").await;
    }
    let started = used.reads();
    now.fetch_add(MIN, std::sync::atomic::Ordering::SeqCst);
    assert!(runtime.look_for_prompt(&owner).await);
    assert_eq!(used.reads() - started, 1, "three prompts");
    now.fetch_add(9 * MIN, std::sync::atomic::Ordering::SeqCst);
    used.cpu_seconds(100);
    assert_eq!(runtime.check_in(&owner).await, Some(10 * MIN), "all three work");
    assert_eq!(used.reads() - started, 2, "three silent shells");
}

/// What a shell used before it fell silent is no work in its silence: it is watched for two minutes before it is judged. One whose
/// use cannot be read is checked in as if there were no reading.
#[tokio::test]
async fn work_before_the_silence_does_not_count_and_an_unreadable_use_changes_nothing() {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let at = |minutes: u64| now.store(golden_ms() + minutes * MIN, std::sync::atomic::Ordering::SeqCst);
    let notices = Arc::new(CheckInNotices::default());
    let used = Arc::new(ScriptedUse::default());
    used.cpu_seconds(1);
    let (runtime, _queue) = watched_runtime(&rig, &now, &notices, Some(Arc::new(UseWatch(used.clone()))));
    let shell = ShellTool::new(runtime.clone());
    let owner = ThreadId::from("t");
    shell.call(&ctx(&rig, "u1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = runtime.get(&owner, "task-u1").unwrap();
    noted(&job).await;
    at(30);
    print(&rig, &job, b"built\n").await;
    used.cpu_seconds(900);
    at(40);
    assert_eq!(runtime.check_in(&owner).await, Some(2 * MIN));
    assert!(notices.check_ins().is_empty());
    at(42);
    assert_eq!(runtime.check_in(&owner).await, Some(20 * MIN));
    assert_eq!(notices.check_ins().len(), 1);

    *used.used.lock().unwrap() = None;
    at(62);
    assert_eq!(runtime.check_in(&owner).await, Some(40 * MIN));
    assert_eq!(notices.check_ins().len(), 2);
}

/// A shell whose last line is a prompt is told of once, when nothing followed for half a minute and its processes were idle over
/// a look; a new prompt is told again.
#[tokio::test]
async fn a_shell_waiting_at_a_prompt_is_told_of_once() {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let at = |seconds: u64| now.store(golden_ms() + seconds * 1_000, std::sync::atomic::Ordering::SeqCst);
    let notices = Arc::new(CheckInNotices::default());
    let used = Arc::new(ScriptedUse::default());
    used.cpu_seconds(1);
    let (runtime, queue) = watched_runtime(&rig, &now, &notices, Some(Arc::new(UseWatch(used.clone()))));
    let shell = ShellTool::new(runtime.clone());
    let owner = ThreadId::from("t");
    shell.call(&ctx(&rig, "p1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = runtime.get(&owner, "task-p1").unwrap();
    noted(&job).await;
    print(&rig, &job, b"3 files\nOverwrite <a>? [y/N] ").await;
    let look = async |seconds: u64| {
        at(seconds);
        assert!(runtime.look_for_prompt(&owner).await, "the shell runs");
        notices.check_ins().len()
    };
    assert_eq!((look(20).await, used.reads()), (0, 1), "written a moment ago");
    assert_eq!(look(30).await, 0, "not yet known to be idle");
    used.cpu_seconds(11);
    assert_eq!(look(45).await, 0, "it works");
    assert_eq!(look(60).await, 1);
    let (id, text) = notices.check_ins()[0].clone();
    assert_eq!(super::super::checked_in_job(&id), Some("task-p1"));
    assert!(
        text.contains("task task-p1 wrote no output for 1m: sleep 100")
            && text.contains("It appears to wait for an answer")
            && text.contains("run it again with the answer")
            && text.contains("\n\nPrompt: Overwrite &lt;a&gt;? [y/N]\n</result>"),
        "{text}"
    );
    let short = mixdog_protocol::short_note::short_note(&text).expect("a check-in");
    assert!(short.contains("cancel it, then run it again") && short.ends_with("\nPrompt: Overwrite &lt;a&gt;? [y/N]\n</task>"), "{short}");
    let reads = used.reads();
    assert_eq!((look(75).await, look(90).await, used.reads()), (1, 1, reads), "told once, and not read again");

    *queue.held.lock().unwrap() = Some(id);
    print(&rig, &job, b"y\nPassword: ").await;
    assert_eq!((look(120).await, look(135).await), (1, 1), "the first still waits in the queue");
    *queue.held.lock().unwrap() = None;
    assert_eq!(look(150).await, 2);
    print(&rig, &job, b"\ndownloading: ").await;
    assert_eq!((look(180).await, look(195).await), (2, 2), "no prompt");
    exit_process(&rig, "task-p1");
    job.settled().await;
    assert!(!runtime.look_for_prompt(&owner).await, "no shell runs");
}

/// The runtime of [`watched_runtime`] over real processes and the system's own reading of what they use.
fn real_runtime(now: &Arc<std::sync::atomic::AtomicU64>, notices: &Arc<CheckInNotices>) -> (Rig, Arc<ExecRuntime>) {
    let mut rig = rig();
    let manager = mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, mixdog_spawn::ProcessConfig::default());
    rig.manager = Arc::new(manager.clone());
    let (runtime, _queue) = watched_runtime(&rig, now, notices, Some(Arc::new(mixdog_spawn::survivors::ProcessSurvivors::new(manager))));
    (rig, runtime)
}

/// The system's reading tells a command whose child computes from one that sleeps.
#[tokio::test]
async fn a_real_busy_child_reads_as_work_and_a_sleep_does_not() {
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let (rig, runtime) = real_runtime(&now, &Arc::default());
    let shell = ShellTool::new(runtime.clone());
    let busy = if cfg!(windows) { "cmd /c 'for /L %i in (0,0,1) do @rem'" } else { "sh -c 'while :; do :; done'; :" };
    for (call, command, works) in [("b1", busy, true), ("i1", LONG_SLEEP, false)] {
        shell.call(&ctx(&rig, call), serde_json::json!({"command": command, "background": true})).await.unwrap();
        let job = runtime.get(&ThreadId::from("t"), &format!("task-{call}")).unwrap();
        let judged = async {
            // The shell's own start computes too, so a look or two may pass before the command shows.
            loop {
                let read = async || runtime.read_activity(std::slice::from_ref(&job)).await[0].expect("a reading");
                let (begun, before) = (std::time::Instant::now(), read().await);
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                let after = read().await;
                if after.worked_since(before, begun.elapsed().as_millis() as u64) == works {
                    break;
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), judged).await.unwrap_or_else(|_| panic!("{command} reads as work: {}", !works));
        rig.manager.kill(&job.handle).unwrap();
        job.settled().await;
    }
}

/// A program that reads its answer from the hidden console waits although the shell's input is empty, and its owner is told.
#[cfg(windows)]
#[tokio::test]
async fn a_real_console_prompt_is_told_of() {
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let notices = Arc::new(CheckInNotices::default());
    let (rig, runtime) = real_runtime(&now, &notices);
    let shell = ShellTool::new(runtime.clone());
    let owner = ThreadId::from("t");
    let command = "[Console]::Out.Write('Press any key '); $null = $Host.UI.RawUI.ReadKey()";
    shell.call(&ctx(&rig, "r1"), serde_json::json!({"command": command, "background": true})).await.unwrap();
    let job = runtime.get(&owner, "task-r1").unwrap();
    let told = async {
        while notices.check_ins().is_empty() {
            now.fetch_add(30_000, std::sync::atomic::Ordering::SeqCst);
            assert!(runtime.look_for_prompt(&owner).await, "it waits");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(60), told).await.expect("the prompt is told of");
    let text = notices.check_ins()[0].1.clone();
    assert!(text.contains("\n\nPrompt: Press any key\n"), "{text}");
    rig.manager.kill(&job.handle).unwrap();
    job.settled().await;
}
