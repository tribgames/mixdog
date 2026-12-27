use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::state::SectionChange;
use mixdog_core_api::state::StatePublisher;
use mixdog_core_ports::ports::threads::Section;
use mixdog_core_ports::ports::threads::ThreadState;
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::shell_jobs::host_strip;
use mixdog_core_session::session::shell_jobs::thread_strip;
use mixdog_protocol::SectionName;
use mixdog_rt::TaskClass;
use mixdog_rt::time::Instant;
use mixdog_spawn::tasks::ShellJobsState;
use mixdog_tools::exec::ShellControl;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::orch::util::PortError;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;

use crate::exec::ExecEvents;
use crate::exec::Finished;
use crate::exec::HostStrip;
use crate::exec::PruneEmptyThread;
use crate::exec::ThreadStrips;
use crate::late_lifecycle::LateLifecycle;
use crate::lifecycle::ActivityGuard;
use crate::lifecycle::ActivityInfo;
use crate::lifecycle::ActivityKind;
use crate::lifecycle::BUSY_WORK_SETTLED;
use crate::lifecycle::Tracked;

/// Where the events go.
pub struct Targets {
    pub directory: Arc<SessionDirectory>,
    pub threads: Arc<dyn ThreadState>,
    pub publisher: Arc<dyn StatePublisher>,
    /// What counts the running background shells, and what stops one a confirmed stop's abort names.
    pub lifecycle: Arc<LateLifecycle>,
    pub shells: Arc<ShellControl>,
    /// Told the questions running commands ask, for the phones and this PC's toasts.
    pub notifier: NotifierInputCell,
}

/// The notifier's input, set once it is built.
pub type NotifierInputCell = Arc<std::sync::OnceLock<crate::domain_seams::notify_producer::NotifierInput>>;

/// Node rechecks a self-shutdown that busy work put off one second later (`daemon.mjs:556-561`): by then a finished background
/// task's completion (`notifySessionCompletion`) has made its owner busy, and the owner's turn holds the core.
const RECHECK: Duration = Duration::from_secs(1);

/// How long a finished shell waits for its completion to reach its owner through [`completions`]: the launching call's hook may take
/// it instead (`ToolNotify`, a worker turn's own queue, whose turn holds the core), and then it never comes.
const COMPLETION_WAIT: Duration = Duration::from_secs(5);

/// A running background shell as the lifecycle counts it; dropping it ends the activity and the wait for its abort.
struct CountedShell {
    _activity: ActivityGuard,
    _abort: Tracked,
    _waiting: DropGuard,
    /// A confirmed stop's abort named it.
    aborted: CancellationToken,
}

/// The background shells the lifecycle counts, by task id: running, or off the strip and held until their completion has made the
/// owner busy. The runtime takes a shell off the strip (`finish_row`) before it reports its completion (`report_finished`), so an
/// activity that ended with the row would let an unattended core stop before the completion's wake turn begins, where Node runs it.
struct Counted<T> {
    shells: HashMap<String, Held<T>>,
}

struct Held<T> {
    work: T,
    /// Its completion reached the owner.
    delivered: bool,
    /// Off the strip: held until then.
    until: Option<Instant>,
}

impl<T> Default for Counted<T> {
    fn default() -> Self {
        Self { shells: HashMap::new() }
    }
}

impl<T> Counted<T> {
    /// `task_id` runs: whether it is counted already (one that had left the strip is running again).
    fn runs(&mut self, task_id: &str) -> bool {
        let Some(held) = self.shells.get_mut(task_id) else { return false };
        held.until = None;
        true
    }

    fn insert(&mut self, task_id: String, work: T) {
        self.shells.insert(task_id, Held { work, delivered: false, until: None });
    }

    /// At `now` the strip lists only the shells `running` names: each other one is held for [`RECHECK`] once its completion reached
    /// the owner, or for [`COMPLETION_WAIT`] while it has not; one `at_once` names goes now, or at this wake if it was held already.
    fn left(&mut self, running: impl Fn(&str) -> bool, at_once: impl Fn(&T) -> bool, now: Instant) {
        self.shells.retain(|task_id, held| {
            if held.until.is_none() && running(task_id.as_str()) {
                return true;
            }
            if at_once(&held.work) {
                return false;
            }
            if held.until.is_none() {
                held.until = Some(now + if held.delivered { RECHECK } else { COMPLETION_WAIT });
            }
            true
        });
    }

    /// The completion of `task_id` reached its owner at `now`: a shell off the strip is held for one recheck from then.
    fn delivered(&mut self, task_id: &str, now: Instant) {
        let Some(held) = self.shells.get_mut(task_id) else { return };
        held.delivered = true;
        if held.until.is_some() {
            held.until = Some(now + RECHECK);
        }
    }

    /// Drops the shells whose hold ran out by `now`, and answers when the next hold does.
    fn expire(&mut self, now: Instant) -> Option<Instant> {
        self.shells.retain(|_, held| held.until.is_none_or(|until| until > now));
        self.shells.values().filter_map(|held| held.until).min()
    }
}

/// Each completion goes to its owner's session; once the owner takes it, the job is marked
/// delivered and its task id goes to `delivered`.
async fn completions(
    mut finished: mpsc::Receiver<Finished>,
    notifier: Arc<dyn TaskNotifier>,
    shells: Arc<ShellControl>,
    delivered: mpsc::UnboundedSender<String>,
    stop: CancellationToken,
) {
    loop {
        let next = tokio::select! {
            () = stop.cancelled() => return,
            next = finished.recv() => next,
        };
        let Some(done) = next else { return };
        if done.withdraw {
            notifier.withdraw(&done.owner, &done.task_id).await;
            continue;
        }
        // The owner's queue entry holds the report's loops from here (or the report was refused).
        let Finished { notification, card, hold, .. } = done;
        if notifier.finished_held(&done.owner, &done.surface, &done.task_id, done.incarnation, &done.status, notification, card, hold).await {
            let current = done.incarnation.is_none_or(|incarnation| shells.mark_notice_sent(&done.task_id, incarnation));
            if current {
                let _ = delivered.send(done.task_id);
            }
        } else if let Some(incarnation) = done.incarnation {
            shells.mark_undeliverable(&done.task_id, incarnation);
        }
    }
}

pub(crate) fn thread_strip_with_delivery(
    state: &ShellJobsState,
    is_delivered: impl Fn(&str) -> bool,
    is_undeliverable: impl Fn(&str) -> bool,
) -> serde_json::Value {
    let mut value = thread_strip(state, is_delivered);
    if let Some(finished) = value.get_mut("finished").and_then(serde_json::Value::as_array_mut) {
        for row in finished {
            let Some(obj) = row.as_object_mut() else { continue };
            if obj.get("delivered") == Some(&serde_json::Value::Bool(true)) {
                continue;
            }
            if obj.get("taskId").and_then(serde_json::Value::as_str).is_some_and(&is_undeliverable) {
                obj.insert("undeliverable".into(), serde_json::Value::Bool(true));
            }
        }
    }
    value
}

pub(crate) struct ShellStripWithDelivery(pub(crate) Arc<ShellControl>);

impl mixdog_core_session::session::shell_jobs::ShellStrips for ShellStripWithDelivery {
    fn strip(&self, thread: &ThreadId) -> Option<serde_json::Value> {
        Some(thread_strip_with_delivery(&self.0.tasks().thread_state(thread.as_str()), |id| self.0.is_delivered(id), |id| self.0.is_undeliverable(id)))
    }
}

const PUBLISH_RETRY: Duration = Duration::from_secs(1);

async fn host_section(mut strip: watch::Receiver<HostStrip>, publisher: Arc<dyn StatePublisher>, stop: CancellationToken) {
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            changed = strip.changed() => if changed.is_err() { return },
        }
        let state = strip.borrow_and_update().state().clone();
        publisher.publish(SectionName::HostShellJobs, None, SectionChange::Set(Bytes::from(host_strip(&state).to_string())));
    }
}

/// The questions running commands ask, published to every client and told to the phones as approvals are.
async fn prompt_section(
    shells: Arc<ShellControl>,
    directory: Arc<SessionDirectory>,
    publisher: Arc<dyn StatePublisher>,
    notifier: NotifierInputCell,
    stop: CancellationToken,
) {
    use crate::domain_seams::notify_producer::CommandPrompt;
    let mut updates = shells.runtime().prompt_updates();
    loop {
        updates.borrow_and_update();
        let value = mixdog_core_session::session::shell_prompts::section(&shells, &directory).await;
        publisher.publish(SectionName::ShellPrompts, None, SectionChange::Set(Bytes::from(serde_json::to_vec(&value).expect("protocol types serialize"))));
        if let Some(notifier) = notifier.get() {
            let prompts = value.prompts.iter().map(|prompt| CommandPrompt { id: prompt.prompt_id.clone(), thread: prompt.thread_id.as_str().to_owned() });
            notifier.command_prompts(prompts.collect());
        }
        tokio::select! {
            () = stop.cancelled() => return,
            changed = updates.changed() => if changed.is_err() { return },
        }
    }
}

/// Starts the five consumers of `events`.
pub fn consume(events: ExecEvents, targets: Targets, stop: CancellationToken) {
    let ExecEvents { finished, thread_strips, host_strip, forget_thread, prune_empty_thread } = events;
    let (delivered_tx, delivered) = mpsc::unbounded_channel();
    let delivered_updates = targets.shells.delivered_updates();
    let is_delivered: Arc<dyn Fn(&str) -> bool + Send + Sync> = {
        let shells = targets.shells.clone();
        Arc::new(move |task_id| shells.is_delivered(task_id))
    };
    let is_undeliverable: Arc<dyn Fn(&str) -> bool + Send + Sync> = {
        let shells = targets.shells.clone();
        Arc::new(move |task_id| shells.is_undeliverable(task_id))
    };
    mixdog_rt::spawn(
        "exec.prompts",
        TaskClass::Work,
        prompt_section(targets.shells.clone(), targets.directory.clone(), targets.publisher.clone(), targets.notifier, stop.clone()),
    );
    mixdog_rt::spawn("exec.finished", TaskClass::Work, completions(finished, targets.directory, targets.shells.clone(), delivered_tx, stop.clone()));
    mixdog_rt::spawn(
        "exec.thread-strips",
        TaskClass::Work,
        thread_sections(thread_strips, delivered_updates, is_delivered, is_undeliverable, targets.threads, forget_thread, prune_empty_thread, stop.clone()),
    );
    mixdog_rt::spawn("exec.background-work", TaskClass::Work, background_work(host_strip.clone(), delivered, targets.lifecycle, targets.shells, stop.clone()));
    mixdog_rt::spawn("exec.host-strip", TaskClass::Work, host_section(host_strip, targets.publisher, stop));
}
async fn background_work(
    mut strip: watch::Receiver<HostStrip>,
    mut delivered: mpsc::UnboundedReceiver<String>,
    lifecycle: Arc<LateLifecycle>,
    shells: Arc<ShellControl>,
    stop: CancellationToken,
) {
    let mut counted: Counted<CountedShell> = Counted::default();
    loop {
        // A held shell whose termination is not confirmed has finished: its processes are no task.
        let running: Vec<_> = strip.borrow_and_update().state().jobs.iter().filter(|row| !row.termination_unconfirmed).cloned().collect();
        let now = Instant::now();
        // An aborted shell's completion starts no turn: the abort closed the starts.
        counted.left(|task_id| running.iter().any(|row| row.task_id == task_id), |shell| shell.aborted.is_cancelled(), now);
        for row in running {
            if counted.runs(&row.task_id) {
                continue;
            }
            // A task no session owns keeps no session busy.
            let Some(owner) = row.owner else { continue };
            let info = ActivityInfo { kind: ActivityKind::BackgroundShell, thread_id: Some(owner.clone()), turn_id: None, title: row.command };
            let Some(activity) = lifecycle.begin_work(info, BUSY_WORK_SETTLED) else { continue };
            let abort = CancellationToken::new();
            let tracked = lifecycle.cancels().track(activity.id(), {
                let abort = abort.clone();
                Box::new(move || abort.cancel())
            });
            let waiting = CancellationToken::new();
            let aborted = abort.clone();
            let (shells, owner, task_id, ended) = (shells.clone(), ThreadId::from(owner), row.task_id.clone(), waiting.clone());
            drop(mixdog_rt::spawn("exec.background-abort", TaskClass::Work, async move {
                tokio::select! {
                    () = abort.cancelled() => drop(shells.stop_job(&owner, &task_id).await),
                    () = ended.cancelled() => {}
                }
            }));
            counted.insert(row.task_id, CountedShell { _activity: activity, _abort: tracked, _waiting: waiting.drop_guard(), aborted });
        }
        let next = counted.expire(now);
        tokio::select! {
            () = stop.cancelled() => return,
            changed = strip.changed() => if changed.is_err() { return },
            Some(task_id) = delivered.recv() => counted.delivered(&task_id, Instant::now()),
            () = mixdog_rt::time::sleep_until(next.unwrap_or(now)), if next.is_some() => {}
        }
    }
}
// The publish retry is a poll interval, not a Node timer a replay orders: on a virtual clock it must wake once per advance as tokio's sleep did,
// not stop the clock's driver at every retry deadline.
#[allow(clippy::disallowed_methods, reason = "the retry of a failed publish is not a timer of Node's lists; a replay's clock must not stop at each retry")]
#[allow(clippy::too_many_arguments, reason = "one consumer, its sources and sinks as `consume` holds them")]
async fn thread_sections(
    mut strips: watch::Receiver<ThreadStrips>,
    mut delivered_updates: watch::Receiver<u64>,
    is_delivered: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    is_undeliverable: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    threads: Arc<dyn ThreadState>,
    forget: crate::exec::ForgetThread,
    prune_empty: PruneEmptyThread,
    stop: CancellationToken,
) {
    let mut published: HashMap<String, serde_json::Value> = HashMap::new();
    let mut failed = false;
    let mut delivered_open = true;
    loop {
        // Node's poller re-read every poll: a failed publish is tried again without waiting for the strip to change.
        tokio::select! {
            () = stop.cancelled() => return,
            changed = strips.changed() => if changed.is_err() { return },
            changed = delivered_updates.changed(), if delivered_open => {
                if changed.is_err() {
                    delivered_open = false;
                    continue;
                }
            }
            () = tokio::time::sleep(PUBLISH_RETRY), if failed => {}
        }
        failed = false;
        let all = {
            let _waiting = mixdog_rt::poll_label("shell-strips.read");
            strips.borrow_and_update().clone()
        };
        let _ = delivered_updates.borrow_and_update();
        published.retain(|thread, _| all.contains_key(thread));
        let pending: Vec<(String, ShellJobsState, u64, serde_json::Value)> = all
            .into_entries()
            .filter_map(|(thread, state, generation)| {
                let value = thread_strip_with_delivery(&state, |id| is_delivered(id), |id| is_undeliverable(id));
                (published.get(&thread) != Some(&value)).then_some((thread, state, generation, value))
            })
            .collect();
        for (thread, state, generation, value) in pending {
            let section = Section::ShellJobs(value.clone());
            match threads.publish(&ThreadId::from(thread.as_str()), section).await {
                Ok(()) => {
                    if crate::exec::is_empty_strip(&state) {
                        published.remove(&thread);
                        prune_empty(&thread, generation);
                    } else {
                        published.insert(thread, value);
                    }
                }
                // A thread that no longer exists never will again: its retry and its snapshot end.
                Err(PortError::NotFound { .. }) => {
                    published.remove(&thread);
                    forget(&thread);
                }
                Err(error) => {
                    tracing::warn!(%thread, ?error, "the shell-job strip could not be published");
                    failed = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<(SectionName, Option<String>, SectionChange)>>);

    impl StatePublisher for Recorder {
        fn publish(&self, section: SectionName, key: Option<String>, change: SectionChange) {
            self.0.lock().unwrap().push((section, key, change));
        }
    }

    struct CaptureThreads(mpsc::UnboundedSender<serde_json::Value>);
    #[async_trait::async_trait]
    impl ThreadState for CaptureThreads {
        async fn header(&self, _: &ThreadId) -> Result<mixdog_store::schema::record::Header, PortError> {
            unimplemented!()
        }
        async fn patch_header(&self, _: &ThreadId, _: serde_json::Map<String, serde_json::Value>, _: Vec<String>) -> Result<(), PortError> {
            unimplemented!()
        }
        async fn patch_header_at(
            &self,
            thread: &ThreadId,
            at: &mixdog_core_ports::ports::threads::RunFence,
            expect: serde_json::Map<String, serde_json::Value>,
            set: serde_json::Map<String, serde_json::Value>,
            unset: Vec<String>,
        ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, PortError> {
            mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
        }
        async fn patch_header_if(
            &self,
            _: &ThreadId,
            _: serde_json::Map<String, serde_json::Value>,
            _: serde_json::Map<String, serde_json::Value>,
            _: Vec<String>,
        ) -> Result<Option<serde_json::Map<String, serde_json::Value>>, PortError> {
            unimplemented!()
        }
        async fn store_header(
            &self,
            thread: &ThreadId,
            write: mixdog_core_ports::ports::threads::HeaderWrite,
        ) -> mixdog_core_ports::ports::threads::HeaderStored {
            mixdog_core_ports::ports::threads::HeaderStored::of_patch(self.patch_header(thread, write.set, write.unset).await)
        }
        fn log_identity(&self, _: &ThreadId) -> Option<String> {
            None
        }
        async fn held_fields(&self, thread: &ThreadId, keys: &'static [&'static str]) -> Result<serde_json::Map<String, serde_json::Value>, PortError> {
            Ok(mixdog_core_ports::ports::threads::held_of(&self.header(thread).await?, keys))
        }
        async fn publish(&self, _: &ThreadId, section: Section) -> Result<(), PortError> {
            if let Section::ShellJobs(value) = section {
                let _ = self.0.send(value);
            }
            Ok(())
        }
    }

    fn find_finished(strip: &serde_json::Value, task_id: &str) -> Option<serde_json::Value> {
        strip["finished"].as_array().and_then(|rows| rows.iter().find(|row| row["taskId"] == task_id)).cloned()
    }

    #[tokio::test]
    async fn thread_sections_releases_strip_watch_lock_before_delivery_lookup() {
        use std::sync::atomic::AtomicBool;
        use std::sync::atomic::Ordering;

        use mixdog_spawn::tasks::ShellJobRow;
        use mixdog_spawn::tasks::TaskStatus;

        let (strips_tx, strips_rx) = watch::channel(ThreadStrips::default());
        let (_delivered_tx, delivered_rx) = watch::channel(0_u64);
        let (published_tx, mut published_rx) = mpsc::unbounded_channel();
        let stop = CancellationToken::new();

        let tx_for_cb = strips_tx.clone();
        let probed = Arc::new(AtomicBool::new(false));
        let blocked = Arc::new(AtomicBool::new(false));
        let probed_cb = probed.clone();
        let blocked_cb = blocked.clone();

        let is_delivered: Arc<dyn Fn(&str) -> bool + Send + Sync> = Arc::new(move |_| {
            if !probed_cb.swap(true, Ordering::SeqCst) {
                let tx = tx_for_cb.clone();
                let (done_tx, done_rx) = std::sync::mpsc::channel();
                let writer = std::thread::spawn(move || {
                    tx.send_modify(|_| {});
                    let _ = done_tx.send(());
                });
                if done_rx.recv_timeout(Duration::from_secs(2)).is_err() {
                    blocked_cb.store(true, Ordering::SeqCst);
                    std::mem::drop(writer);
                    return false;
                }
                writer.join().unwrap();
            }
            false
        });

        let consumer = tokio::spawn(thread_sections(
            strips_rx,
            delivered_rx,
            is_delivered,
            Arc::new(|_| false),
            Arc::new(CaptureThreads(published_tx)),
            Arc::new(|_| {}),
            Arc::new(|_, _| {}),
            stop.clone(),
        ));

        strips_tx.send_modify(|all| {
            all.apply(
                "t1",
                &ShellJobsState {
                    count: 0,
                    jobs: Vec::new(),
                    finished: vec![ShellJobRow {
                        task_id: "task-deadlock".into(),
                        command: "echo hi".into(),
                        cwd: ".".into(),
                        owner: Some("t1".into()),
                        powershell: false,
                        started_at_ms: 1,
                        termination_unconfirmed: false,
                        status: Some(TaskStatus::Completed),
                        exit_code: Some(0),
                        finished_at_ms: Some(2),
                    }],
                },
                1,
            );
        });

        let strip = mixdog_rt::time::timeout(Duration::from_secs(5), published_rx.recv()).await.expect("strip publish must not deadlock").unwrap();
        assert!(find_finished(&strip, "task-deadlock").is_some());
        assert!(probed.load(Ordering::SeqCst), "delivery callback must have run");
        assert!(!blocked.load(Ordering::SeqCst), "thread_sections must drop the strips watch read lock before calling is_delivered");

        stop.cancel();
        consumer.await.unwrap();
    }
}
