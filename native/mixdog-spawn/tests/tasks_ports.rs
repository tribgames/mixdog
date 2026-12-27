//! DS-PROC-5 (job strip) and DS-PROC-7 (ports), and the ports golden corpus.

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use mixdog_core_api::domain::process::KillReason;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_spawn::ports::*;
use mixdog_spawn::tasks::*;

// ----- ports corpus ---------------------------------------------------------------------------

/// DS-PROC-7: subscribe starts sampling and pushes differences; unsubscribe stops the sampler
/// (the thread count returns to its baseline).
#[test]
fn ports_sampler_pushes_diffs_and_stops_with_the_last_viewer() {
    let table: Arc<Mutex<Vec<ListeningPort>>> =
        Arc::new(Mutex::new(vec![ListeningPort { port: 3000, addresses: vec!["0.0.0.0".into()], process: Some("node".into()), pid: Some(100) }]));
    let diffs: Arc<Mutex<Vec<PortsDiff>>> = Arc::new(Mutex::new(Vec::new()));
    let (source_table, sink_diffs) = (Arc::clone(&table), Arc::clone(&diffs));
    let hub = PortsHub::with_source(
        Duration::from_millis(20),
        move || Ok(source_table.lock().unwrap().clone()),
        move |diff| sink_diffs.lock().unwrap().push(diff.clone()),
    );
    let baseline = thread_count();
    assert_eq!(hub.sampler_threads(), 0);
    std::thread::sleep(Duration::from_millis(100));
    assert!(diffs.lock().unwrap().is_empty(), "nothing is sampled before anyone views");

    hub.subscribe("viewer-1").unwrap();
    hub.subscribe("viewer-2").unwrap();
    assert_eq!(hub.sampler_threads(), 1, "one sampler for any number of viewers");
    wait_for(|| diffs.lock().unwrap().len() == 1);
    assert_eq!(diffs.lock().unwrap()[0].upserted[0].port, 3000);

    table.lock().unwrap().push(ListeningPort { port: 5173, addresses: vec!["127.0.0.1".into()], process: Some("vite".into()), pid: Some(200) });
    wait_for(|| diffs.lock().unwrap().len() == 2);
    assert_eq!(diffs.lock().unwrap()[1].upserted.len(), 1);
    assert_eq!(diffs.lock().unwrap()[1].upserted[0].port, 5173);
    table.lock().unwrap().remove(0);
    wait_for(|| diffs.lock().unwrap().len() == 3);
    assert_eq!(diffs.lock().unwrap()[2].removed, vec![3000]);
    // Unchanged samples publish nothing.
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(diffs.lock().unwrap().len(), 3);

    hub.unsubscribe("viewer-1");
    assert_eq!(hub.sampler_threads(), 1, "a viewer is left");
    hub.unsubscribe("viewer-2");
    wait_for(|| hub.sampler_threads() == 0);
    wait_for(|| thread_count() <= baseline);
    let published = diffs.lock().unwrap().len();
    table.lock().unwrap().push(ListeningPort { port: 9, addresses: vec![], process: None, pid: None });
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(diffs.lock().unwrap().len(), published, "no sampling after the last viewer left");
}

fn wait_for(condition: impl Fn() -> bool) {
    while !condition() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

// ----- job strip ------------------------------------------------------------------------------

#[derive(Default)]
struct Recorder {
    threads: Mutex<Vec<(String, ShellJobsState)>>,
    hosts: Mutex<Vec<HostShellJobs>>,
    /// The expiry wake-ups asked for, in order.
    wakeups: Mutex<Vec<u64>>,
}

impl TaskPublisher for Recorder {
    fn schedule_expiry(&self, at_ms: u64) {
        self.wakeups.lock().unwrap().push(at_ms);
    }

    fn thread_updated(&self, thread: &str, state: &ShellJobsState) {
        self.threads.lock().unwrap().push((thread.to_owned(), state.clone()));
    }

    fn host_updated(&self, state: &HostShellJobs) {
        self.hosts.lock().unwrap().push(state.clone());
    }
}

fn spec(id: &str, owner: &str, started: u64) -> TaskSpec {
    TaskSpec {
        task_id: id.to_owned(),
        surface: "shell".into(),
        op: "run".into(),
        command: format!("cmd {id}"),
        cwd: "C:\\work".into(),
        owner: Some(owner.to_owned()),
        powershell: false,
        foreground: false,
        process: None,
        started_at_ms: started,
    }
}

fn ids(rows: &[ShellJobRow]) -> Vec<&str> {
    rows.iter().map(|r| r.task_id.as_str()).collect()
}

struct Strip {
    clock: Arc<AtomicU64>,
    recorder: Arc<Recorder>,
    registry: TaskRegistry,
}

impl Strip {
    fn new() -> Self {
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let recorder = Arc::new(Recorder::default());
        let tick = Arc::clone(&clock);
        let registry = TaskRegistry::new(Arc::clone(&recorder) as Arc<dyn TaskPublisher>, move || tick.load(Ordering::SeqCst));
        Self { clock, recorder, registry }
    }

    fn last_state(&self) -> ShellJobsState {
        self.recorder.threads.lock().unwrap().last().cloned().unwrap().1
    }

    fn published(&self) -> usize {
        self.recorder.threads.lock().unwrap().len()
    }
}

const FINISH_OUTCOMES: [TaskOutcome; 2] =
    [TaskOutcome { status: TaskStatus::Completed, exit_code: Some(0) }, TaskOutcome { status: TaskStatus::Failed, exit_code: Some(2) }];

/// DS-PROC-5: starting 20 jobs publishes the state the Node poller would have sampled, running jobs newest first, with
/// no polling; a foreground command is absent until promoted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn job_strip_lists_started_jobs_newest_first_and_hides_foreground_until_promoted() {
    let baseline = thread_count();
    let strip = Strip::new();
    for i in 0..20u64 {
        let id = format!("t{i}");
        strip.registry.start(spec(&id, "th", 1_000_000 + i)).unwrap();
        let state = strip.last_state();
        assert_eq!(state.count as u64, i + 1);
        assert_eq!(state.jobs[0].task_id, id, "newest first");
        assert_eq!(state.jobs.len() as u64, i + 1);
    }
    assert_eq!(strip.published(), 20, "one state per transition");
    assert_eq!(strip.registry.host_state().count, 20);
    assert_eq!(strip.registry.start(spec("t0", "th", 5)), Err(TaskError::Exists));

    let published = strip.published();
    let mut fg = spec("fg", "th", 1_000_100);
    fg.foreground = true;
    strip.registry.start(fg).unwrap();
    assert_eq!(strip.published(), published);
    assert!(!ids(&strip.registry.thread_state("th").jobs).contains(&"fg"));
    strip.registry.promote("fg").unwrap();
    let state = strip.last_state();
    assert_eq!(state.jobs[0].task_id, "fg");
    assert_eq!(state.count, 21);

    wait_for(|| thread_count() <= baseline + 1);
}

/// Stop: terminate kills the real process tree; the exit finishes the task as cancelled/137.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn job_strip_terminate_kills_the_process_and_finishes_the_task_cancelled() {
    let strip = Strip::new();
    let manager = manager();
    let mut processes = Vec::new();
    for i in 0..3u64 {
        let h = handle(&format!("job-{i}"));
        manager.spawn(request(&h, shell("ping -n 60 127.0.0.1 >nul", "sleep 60"))).await.unwrap();
        let mut task = spec(&format!("t{i}"), "th", 1_000_000 + i);
        task.process = Some(h.clone());
        strip.registry.start(task).unwrap();
        processes.push(h);
    }
    strip.registry.start(spec("plain", "th", 1_000_010)).unwrap();
    for (n, h) in processes.iter().enumerate() {
        let task = format!("t{n}");
        strip.registry.terminate(&task, &manager).unwrap();
        let (_, exit) = collect(&manager, h).await;
        assert_eq!(exit.killed, Some(KillReason::Requested));
        strip.registry.finish(&task, TaskOutcome::of_exit(&exit)).unwrap();
        let row = strip.registry.get(&task).unwrap();
        assert_eq!((row.status, row.exit_code), (TaskStatus::Cancelled, Some(137)));
    }
    assert_eq!(strip.registry.terminate("plain", &manager), Err(TaskError::NoProcess));
    assert_eq!(strip.registry.terminate("nope", &manager), Err(TaskError::UnknownTask));
    let state = strip.registry.thread_state("th");
    assert_eq!(state.count, 1);
    assert_eq!(ids(&state.finished)[..3], ["t2", "t1", "t0"]);
}

/// A killed command whose processes are not confirmed gone is listed again; its closed owner makes it orphaned for every
/// thread of the host.
#[test]
fn job_strip_orphans_an_unconfirmed_job_when_its_owner_closes() {
    let strip = Strip::new();
    strip.registry.start(spec("t0", "th", 1_000_000)).unwrap();
    strip.registry.finish("t0", FINISH_OUTCOMES[0]).unwrap();
    strip.registry.set_termination_unconfirmed("t0", true).unwrap();
    let host = strip.registry.host_state();
    assert!(ids(&host.jobs).contains(&"t0"));
    assert!(host.orphaned.is_empty());
    strip.registry.owner_closed("th");
    let host = strip.registry.host_state();
    assert_eq!(ids(&host.orphaned), vec!["t0"]);
    strip.registry.release("t0").unwrap();
    assert!(strip.registry.host_state().orphaned.is_empty());
    assert_eq!(strip.registry.release("t0"), Err(TaskError::UnknownTask));
}
