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

    /// `busy.mjs` keeps the owner live "until the task reaches a terminal state and its completion can be delivered back": a shell off
    /// the strip stays counted one recheck past its completion reaching the owner (handed over before or after it left), or for the
    /// completion wait when none comes; an aborted one goes at once, and one back on the strip is counted as running again.
    #[test]
    fn a_finished_shell_is_counted_until_its_completion_reached_its_owner() {
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let mut counted: Counted<bool> = Counted::default();
        for task in ["late", "early", "none", "aborted", "back"] {
            counted.insert(task.to_owned(), task == "aborted");
        }
        counted.delivered("early", start);
        counted.left(|_| false, |aborted| *aborted, start);
        assert!(!counted.shells.contains_key("aborted"), "an aborted shell goes at once");
        assert!(counted.runs("back"), "a shell back on the strip is counted");
        counted.delivered("late", at(2));

        assert_eq!(counted.expire(start), Some(start + RECHECK), "the completion handed over first: one recheck");
        assert_eq!(counted.expire(start + RECHECK), Some(at(2) + RECHECK), "the completion handed over later: one recheck from then");
        assert_eq!(counted.expire(at(2) + RECHECK), Some(start + COMPLETION_WAIT), "no completion: the wait");
        assert_eq!(counted.expire(start + COMPLETION_WAIT), None);
        assert_eq!(counted.shells.keys().collect::<Vec<_>>(), ["back"], "the running shell stays");
    }

    struct FlakyThreads {
        /// The error the next publish answers; later ones succeed.
        fail: Mutex<Option<mixdog_tools::orch::util::PortError>>,
        published: tokio::sync::mpsc::UnboundedSender<()>,
    }

    #[async_trait::async_trait]
    impl ThreadState for FlakyThreads {
        async fn header(&self, _: &ThreadId) -> Result<mixdog_store::schema::record::Header, mixdog_tools::orch::util::PortError> {
            unimplemented!()
        }
        async fn patch_header(
            &self,
            _: &ThreadId,
            _: serde_json::Map<String, serde_json::Value>,
            _: Vec<String>,
        ) -> Result<(), mixdog_tools::orch::util::PortError> {
            unimplemented!()
        }
        async fn patch_header_at(
            &self,
            thread: &ThreadId,
            at: &mixdog_core_ports::ports::threads::RunFence,
            expect: serde_json::Map<String, serde_json::Value>,
            set: serde_json::Map<String, serde_json::Value>,
            unset: Vec<String>,
        ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, mixdog_tools::orch::util::PortError> {
            mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
        }
        async fn patch_header_if(
            &self,
            _: &ThreadId,
            _: serde_json::Map<String, serde_json::Value>,
            _: serde_json::Map<String, serde_json::Value>,
            _: Vec<String>,
        ) -> Result<Option<serde_json::Map<String, serde_json::Value>>, mixdog_tools::orch::util::PortError> {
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
        /// This fake holds nothing but the header it answers.
        async fn held_fields(
            &self,
            thread: &ThreadId,
            keys: &'static [&'static str],
        ) -> Result<serde_json::Map<String, serde_json::Value>, mixdog_tools::orch::util::PortError> {
            Ok(mixdog_core_ports::ports::threads::held_of(&self.header(thread).await?, keys))
        }
        async fn publish(&self, _: &ThreadId, _: Section) -> Result<(), mixdog_tools::orch::util::PortError> {
            let _ = self.published.send(());
            match self.fail.lock().unwrap().take() {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
    }

    /// A change of the host's strip reaches the `hostShellJobs` section as the poller's status shape; the consumer ends when the runtime drops its end.
    #[tokio::test]
    async fn a_host_strip_change_is_published_as_the_host_section() {
        let (strip, changes) = watch::channel(HostStrip::default());
        let recorder = Arc::new(Recorder::default());
        let consumer = tokio::spawn(host_section(changes, recorder.clone(), CancellationToken::new()));
        strip.send_modify(|current| {
            current.apply(mixdog_spawn::tasks::HostShellJobs { count: 0, jobs: Vec::new(), orphaned: Vec::new() }, 1);
        });
        drop(strip);
        consumer.await.unwrap();
        let published = recorder.0.lock().unwrap();
        assert_eq!(published.len(), 1);
        let (section, key, change) = &published[0];
        assert!(matches!(section, SectionName::HostShellJobs) && key.is_none());
        let SectionChange::Set(bytes) = change else { panic!("a strip is published as a value") };
        let value: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        assert_eq!(value, serde_json::json!({ "count": 0, "elapsedLabel": "", "jobs": [], "orphaned": [] }));
    }

    /// A strip whose publish failed is published again on the next pass, though the strip itself did not change.
    #[tokio::test(start_paused = true)]
    async fn a_failed_thread_strip_publish_is_retried() {
        let mut initial = ThreadStrips::default();
        initial.apply("t1", &ShellJobsState { count: 1, jobs: Vec::new(), finished: Vec::new() }, 1);
        let (strips, changes) = watch::channel(initial);
        let (published, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let failure = mixdog_tools::orch::util::PortError::Denied("refused once".into());
        let threads = Arc::new(FlakyThreads { fail: Mutex::new(Some(failure)), published });
        let stop = CancellationToken::new();
        let (_delivered_tx, delivered_rx) = watch::channel(0_u64);
        let consumer = tokio::spawn(thread_sections(
            changes,
            delivered_rx,
            Arc::new(|_| false),
            Arc::new(|_| false),
            threads,
            Arc::new(|_| {}),
            Arc::new(|_, _| {}),
            stop.clone(),
        ));
        strips.send_modify(|_| {});
        for _ in 0..2 {
            mixdog_rt::time::timeout(Duration::from_secs(10), seen.recv()).await.expect("the retry published").unwrap();
        }
        stop.cancel();
        consumer.await.unwrap();
    }
    /// A thread that no longer exists is not retried, and its snapshot is dropped from the strips.
    #[tokio::test(start_paused = true)]
    async fn a_missing_thread_ends_its_retry_and_its_snapshot() {
        let mut initial = ThreadStrips::default();
        initial.apply("gone", &ShellJobsState { count: 1, jobs: Vec::new(), finished: Vec::new() }, 1);
        let (strips, changes) = watch::channel(initial);
        let strips = Arc::new(strips);
        let (published, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let missing = mixdog_tools::orch::util::PortError::NotFound { target: "gone".into(), message: "no such thread".into() };
        let threads = Arc::new(FlakyThreads { fail: Mutex::new(Some(missing)), published });
        let forget: crate::exec::ForgetThread = {
            let strips = strips.clone();
            Arc::new(move |thread| {
                strips.send_modify(|all| {
                    all.forget(thread, 1);
                });
            })
        };
        let stop = CancellationToken::new();
        let (_delivered_tx, delivered_rx) = watch::channel(0_u64);
        let consumer =
            tokio::spawn(thread_sections(changes, delivered_rx, Arc::new(|_| false), Arc::new(|_| false), threads, forget, Arc::new(|_, _| {}), stop.clone()));
        strips.send_modify(|_| {});
        seen.recv().await.unwrap();
        mixdog_rt::time::sleep(Duration::from_millis(2500)).await;
        assert!(strips.borrow().is_empty(), "the snapshot is dropped");
        assert!(seen.try_recv().is_err(), "no retry follows");
        stop.cancel();
        consumer.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_drained_empty_strip_is_published_once_and_pruned() {
        let (strips, changes) = watch::channel(ThreadStrips::default());
        let strips = Arc::new(strips);
        let (published, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let (pruned_tx, mut pruned_rx) = tokio::sync::mpsc::unbounded_channel();
        let threads = Arc::new(FlakyThreads { fail: Mutex::new(None), published });
        let forget: crate::exec::ForgetThread = {
            let strips = strips.clone();
            Arc::new(move |thread| {
                strips.send_if_modified(|all| all.forget(thread, 3));
            })
        };
        let prune_empty: PruneEmptyThread = {
            let strips = strips.clone();
            Arc::new(move |thread, generation| {
                strips.send_if_modified(|all| all.prune_empty(thread, generation));
                let _ = pruned_tx.send(thread.to_owned());
            })
        };
        let stop = CancellationToken::new();
        let (_delivered_tx, delivered_rx) = watch::channel(0_u64);
        let consumer =
            tokio::spawn(thread_sections(changes, delivered_rx, Arc::new(|_| false), Arc::new(|_| false), threads, forget.clone(), prune_empty, stop.clone()));

        strips.send_modify(|all| {
            all.apply("t1", &ShellJobsState { count: 1, jobs: Vec::new(), finished: Vec::new() }, 1);
        });
        mixdog_rt::time::timeout(Duration::from_secs(5), seen.recv()).await.expect("active strip published").unwrap();
        assert!(strips.borrow().contains_key("t1"));

        strips.send_modify(|all| {
            all.apply("t1", &ShellJobsState::default(), 2);
        });
        mixdog_rt::time::timeout(Duration::from_secs(5), seen.recv()).await.expect("final empty strip published").unwrap();
        assert_eq!(mixdog_rt::time::timeout(Duration::from_secs(5), pruned_rx.recv()).await.expect("empty strip pruned").as_deref(), Some("t1"));
        assert!(strips.borrow().is_empty(), "empty strip entry is pruned once published");

        strips.send_modify(|all| {
            all.apply("t2", &ShellJobsState { count: 1, jobs: Vec::new(), finished: Vec::new() }, 3);
        });
        mixdog_rt::time::timeout(Duration::from_secs(5), seen.recv()).await.expect("t2 published").unwrap();
        forget("t2");
        assert!(strips.borrow().is_empty(), "forget_thread drops active entry");

        stop.cancel();
        consumer.await.unwrap();
    }

    struct ChanSource(mpsc::UnboundedReceiver<mixdog_core_api::domain::process::ProcessEvent>);
    #[async_trait::async_trait]
    impl mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent> for ChanSource {
        async fn next(&mut self) -> Option<mixdog_core_api::domain::process::ProcessEvent> {
            self.0.recv().await
        }
    }

    #[derive(Default)]
    struct ControlledProcesses {
        senders: Mutex<HashMap<mixdog_protocol::ProcessHandle, mpsc::UnboundedSender<mixdog_core_api::domain::process::ProcessEvent>>>,
        receivers: Mutex<HashMap<mixdog_protocol::ProcessHandle, mpsc::UnboundedReceiver<mixdog_core_api::domain::process::ProcessEvent>>>,
    }
    impl ControlledProcesses {
        fn finish(&self, task_id: &str) {
            let tx = self.senders.lock().unwrap().remove(&mixdog_protocol::ProcessHandle(task_id.to_owned())).expect("running process handle");
            let _ = tx.send(mixdog_core_api::domain::process::ProcessEvent::Exited {
                seq: 0,
                exit: mixdog_core_api::domain::process::ProcessExit { status: mixdog_core_api::domain::process::ExitStatus::Code(0), killed: None },
            });
        }
    }
    #[async_trait::async_trait]
    impl mixdog_core_api::domain::process::ProcessManager for ControlledProcesses {
        async fn spawn(
            &self,
            request: mixdog_core_api::domain::process::SpawnRequest,
        ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
            let (tx, rx) = mpsc::unbounded_channel();
            self.senders.lock().unwrap().insert(request.handle.clone(), tx);
            self.receivers.lock().unwrap().insert(request.handle.clone(), rx);
            Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1000 })
        }
        fn subscribe(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            let rx = self.receivers.lock().unwrap().remove(handle).ok_or(mixdog_core_api::domain::process::ProcessError::UnknownHandle)?;
            Ok(Box::new(ChanSource(rx)))
        }
        fn subscribe_holding(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            self.subscribe(handle, from_seq)
        }
        async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, _bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }
        fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }
        fn resize_pty(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _size: mixdog_core_api::domain::process::PtySize,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }
        fn kill(&self, handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            if let Some(tx) = self.senders.lock().unwrap().remove(handle) {
                let _ = tx.send(mixdog_core_api::domain::process::ProcessEvent::Exited {
                    seq: 0,
                    exit: mixdog_core_api::domain::process::ProcessExit {
                        status: mixdog_core_api::domain::process::ExitStatus::Code(0),
                        killed: Some(mixdog_core_api::domain::process::KillReason::Requested),
                    },
                });
            }
            Ok(())
        }
        fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
            Vec::new()
        }
    }

    struct ControlledNotifier(mpsc::UnboundedSender<(String, tokio::sync::oneshot::Sender<bool>)>);
    #[async_trait::async_trait]
    impl TaskNotifier for ControlledNotifier {
        async fn finished(&self, _: &ThreadId, _: &str, task_id: &str, _: &str, _: String) -> bool {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let _ = self.0.send((task_id.to_owned(), tx));
            rx.await.unwrap_or(false)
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

    struct DeliveryHarness {
        _dir: tempfile::TempDir,
        cwd: mixdog_core_api::domain::common::AbsPath,
        tokens: mixdog_rt::LaneTokens,
        exec: crate::exec::Exec,
        controlled_processes: Arc<ControlledProcesses>,
        processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager>,
        shells: Arc<ShellControl>,
        shell_tool: mixdog_tools::exec::ShellTool,
        delivery_rx: mpsc::UnboundedReceiver<(String, tokio::sync::oneshot::Sender<bool>)>,
        delivered_id_rx: mpsc::UnboundedReceiver<String>,
        published_rx: mpsc::UnboundedReceiver<serde_json::Value>,
        stop: CancellationToken,
        completions_task: tokio::task::JoinHandle<()>,
        strips_task: tokio::task::JoinHandle<()>,
    }

    impl DeliveryHarness {
        fn new() -> Self {
            use mixdog_core_api::domain::common::AbsPath;
            use mixdog_core_api::domain::mock::MockExtPool;
            use mixdog_core_api::domain::process::ProcessManager;
            use mixdog_spawn::LocalProcessManager;
            use mixdog_spawn::ProcessConfig;
            use mixdog_tools::exec::ShellTool;
            use mixdog_tools::exec::SkillRuntime;

            use crate::domain_seams::settings_effects::ConfiguredShell;
            use crate::exec::ExecHosts;
            use crate::exec::build_exec;

            let tokens = mixdog_rt::testing::tokens();
            let dir = tempfile::tempdir().unwrap();
            let cwd = AbsPath::new(dir.path()).unwrap();
            let local_processes = LocalProcessManager::new(tokens.spawn_io, ProcessConfig::default());
            let (exec, events) = build_exec(
                &tokens,
                dir.path(),
                dir.path().join("launchers"),
                "sh".into(),
                Arc::new(ConfiguredShell::default()),
                SkillRuntime { platform: "win32".into(), interpreter: "node".into(), entry: "skill-entry.mjs".into(), electron: false },
                ExecHosts { ext_pool: Arc::new(MockExtPool::new(1)), processes: local_processes },
            );
            let controlled_processes = Arc::new(ControlledProcesses::default());
            let processes: Arc<dyn ProcessManager> = controlled_processes.clone();
            let shells = Arc::new(ShellControl::new(exec.runtime.clone(), processes.clone()));
            let shell_tool = ShellTool::new(exec.runtime.clone());
            let is_delivered: Arc<dyn Fn(&str) -> bool + Send + Sync> = {
                let shells = shells.clone();
                Arc::new(move |id| shells.is_delivered(id))
            };
            let is_undeliverable: Arc<dyn Fn(&str) -> bool + Send + Sync> = {
                let shells = shells.clone();
                Arc::new(move |id| shells.is_undeliverable(id))
            };
            let (delivery_tx, delivery_rx) = mpsc::unbounded_channel();
            let (delivered_id_tx, delivered_id_rx) = mpsc::unbounded_channel();
            let (published_tx, published_rx) = mpsc::unbounded_channel();
            let stop = CancellationToken::new();
            let completions_task =
                tokio::spawn(completions(events.finished, Arc::new(ControlledNotifier(delivery_tx)), shells.clone(), delivered_id_tx, stop.clone()));
            let strips_task = tokio::spawn(thread_sections(
                events.thread_strips,
                shells.delivered_updates(),
                is_delivered,
                is_undeliverable,
                Arc::new(CaptureThreads(published_tx)),
                events.forget_thread,
                events.prune_empty_thread,
                stop.clone(),
            ));
            Self {
                _dir: dir,
                cwd,
                tokens,
                exec,
                controlled_processes,
                processes,
                shells,
                shell_tool,
                delivery_rx,
                delivered_id_rx,
                published_rx,
                stop,
                completions_task,
                strips_task,
            }
        }

        fn tool_ctx(&self, call: &str) -> mixdog_core_api::domain::tool::ToolContext {
            use mixdog_core_api::domain::mock::MockApprovalGate;
            use mixdog_core_api::domain::mock::MockFileService;
            use mixdog_core_api::domain::mock::MockProgress;
            use mixdog_core_api::domain::tool::SurfaceKind;
            use mixdog_core_api::domain::tool::ToolContext;
            use mixdog_core_api::domain::tool::ToolIo;
            use mixdog_protocol::ToolCallId;
            use mixdog_protocol::TurnId;

            ToolContext {
                call_id: ToolCallId::from(call),
                thread_id: ThreadId::from("t1"),
                turn_id: TurnId::from("r1"),
                tool: "shell".into(),
                cwd: self.cwd.clone(),
                surface: SurfaceKind::Lead,
                cancel: CancellationToken::new(),
                deadline: None,
                progress: Arc::new(MockProgress::default()),
                io: ToolIo { interactive: self.tokens.interactive_io, durability: self.tokens.durability_io, maintenance: self.tokens.maintenance_io },
                approvals: Arc::new(MockApprovalGate::default()),
                files: Arc::new(MockFileService::default()),
                processes: self.processes.clone(),
                options: Default::default(),
                review: None,
            }
        }

        async fn wait_strip(&mut self, pred: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
            mixdog_rt::time::timeout(Duration::from_secs(5), async {
                loop {
                    let strip = self.published_rx.recv().await.expect("strip publisher channel open");
                    if pred(&strip) {
                        return strip;
                    }
                }
            })
            .await
            .expect("expected shell strip publish")
        }

        async fn shutdown(self) {
            self.stop.cancel();
            self.completions_task.await.unwrap();
            self.strips_task.await.unwrap();
        }
    }

    fn find_finished(strip: &serde_json::Value, task_id: &str) -> Option<serde_json::Value> {
        strip["finished"].as_array().and_then(|rows| rows.iter().find(|row| row["taskId"] == task_id)).cloned()
    }

    fn row_delivered(row: &serde_json::Value) -> bool {
        row.get("delivered").and_then(serde_json::Value::as_bool).unwrap_or(false)
    }

    #[tokio::test]
    async fn thread_strip_pushes_delivered_transition_without_polling() {
        use mixdog_core_api::domain::tool::Tool as _;

        let mut h = DeliveryHarness::new();

        // 1. Hand-off via ChannelNotifier leaves the finished row undelivered until completions confirms arrival.
        h.shell_tool.call(&h.tool_ctx("del1"), serde_json::json!({"command": "echo one", "background": true})).await.unwrap();
        assert!(h.exec.runtime.get(&ThreadId::from("t1"), "task-del1").is_some(), "del1 promoted to background");
        h.controlled_processes.finish("task-del1");
        let (tid1, reply1) = mixdog_rt::time::timeout(Duration::from_secs(5), h.delivery_rx.recv()).await.expect("completions receives del1").unwrap();
        assert_eq!(tid1, "task-del1");
        let strip1 = h.wait_strip(|s| find_finished(s, "task-del1").is_some()).await;
        let row1 = find_finished(&strip1, "task-del1").unwrap();
        assert!(!row_delivered(&row1), "channel hand-off before arrival must stay undelivered: {strip1}");
        assert!(!h.shells.is_delivered("task-del1"));

        // Arrival flips delivered and pushes a new strip without polling.
        reply1.send(true).unwrap();
        let delivered1 = mixdog_rt::time::timeout(Duration::from_secs(5), h.delivered_id_rx.recv()).await.expect("delivered id sent").unwrap();
        assert_eq!(delivered1, "task-del1");
        let strip1_delivered = h.wait_strip(|s| find_finished(s, "task-del1").is_some_and(|row| row_delivered(&row))).await;
        assert_eq!(find_finished(&strip1_delivered, "task-del1").unwrap()["delivered"], serde_json::json!(true));

        // 2. Refused delivery leaves the finished row undelivered.
        h.shell_tool.call(&h.tool_ctx("del2"), serde_json::json!({"command": "echo two", "background": true})).await.unwrap();
        assert!(h.exec.runtime.get(&ThreadId::from("t1"), "task-del2").is_some(), "del2 promoted to background");
        h.controlled_processes.finish("task-del2");
        let (tid2, reply2) = mixdog_rt::time::timeout(Duration::from_secs(5), h.delivery_rx.recv()).await.expect("completions receives del2").unwrap();
        assert_eq!(tid2, "task-del2");
        reply2.send(false).unwrap();

        // A third accepted job processed by the same sequential `completions` loop proves `del2`'s refusal settled.
        h.shell_tool.call(&h.tool_ctx("del3"), serde_json::json!({"command": "echo three", "background": true})).await.unwrap();
        assert!(h.exec.runtime.get(&ThreadId::from("t1"), "task-del3").is_some(), "del3 promoted to background");
        h.controlled_processes.finish("task-del3");
        let (tid3, reply3) = mixdog_rt::time::timeout(Duration::from_secs(5), h.delivery_rx.recv()).await.expect("completions receives del3").unwrap();
        assert_eq!(tid3, "task-del3");
        assert!(!h.shells.is_delivered("task-del2"), "refused delivery must stay undelivered");
        assert!(h.delivered_id_rx.try_recv().is_err(), "refused delivery must not notify background_work");

        reply3.send(true).unwrap();
        let strip3_delivered = h.wait_strip(|s| find_finished(s, "task-del3").is_some_and(|row| row_delivered(&row))).await;
        let row2 = find_finished(&strip3_delivered, "task-del2").expect("del2 remains on finished strip");
        assert!(!row_delivered(&row2), "refused del2 remains undelivered in strip: {strip3_delivered}");
        assert_eq!(row2.get("undeliverable"), Some(&serde_json::json!(true)), "refused del2 is flagged undeliverable: {strip3_delivered}");
        assert!(row_delivered(&find_finished(&strip3_delivered, "task-del3").unwrap()));
        assert_eq!(find_finished(&strip3_delivered, "task-del3").unwrap().get("undeliverable"), None);

        h.shutdown().await;
    }

    #[tokio::test]
    async fn thread_strip_pushes_undeliverable_when_notifier_refuses() {
        use mixdog_core_api::domain::tool::Tool as _;
        use mixdog_core_session::session::shell_jobs::ShellStrips as _;

        let mut h = DeliveryHarness::new();
        h.shell_tool.call(&h.tool_ctx("ref1"), serde_json::json!({"command": "echo gone", "background": true})).await.unwrap();
        h.controlled_processes.finish("task-ref1");

        let (tid, reply) = mixdog_rt::time::timeout(Duration::from_secs(5), h.delivery_rx.recv()).await.expect("completions receives ref1").unwrap();
        assert_eq!(tid, "task-ref1");
        let strip_pending = h.wait_strip(|s| find_finished(s, "task-ref1").is_some()).await;
        let row_pending = find_finished(&strip_pending, "task-ref1").unwrap();
        assert_eq!(row_pending.get("delivered"), None);
        assert_eq!(row_pending.get("undeliverable"), None, "in-flight completion must not be flagged undeliverable");

        // Owner session closed or gone: notifier returns false -> pushes undeliverable: true without polling.
        reply.send(false).unwrap();
        let strip_undeliverable =
            h.wait_strip(|s| find_finished(s, "task-ref1").and_then(|row| row.get("undeliverable").cloned()) == Some(serde_json::json!(true))).await;
        let row_refused = find_finished(&strip_undeliverable, "task-ref1").unwrap();
        assert_eq!(row_refused.get("delivered"), None);
        assert_eq!(row_refused.get("undeliverable"), Some(&serde_json::json!(true)));
        assert!(h.delivered_id_rx.try_recv().is_err(), "refused completion must not notify background_work");

        // Initial session-load strip (`ShellStripWithDelivery`) carries the same undeliverable field.
        let snapshot = ShellStripWithDelivery(h.shells.clone()).strip(&ThreadId::from("t1")).unwrap();
        let row_snapshot = find_finished(&snapshot, "task-ref1").unwrap();
        assert_eq!(row_snapshot.get("delivered"), None);
        assert_eq!(row_snapshot.get("undeliverable"), Some(&serde_json::json!(true)));

        h.shutdown().await;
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

    #[tokio::test]
    async fn out_of_order_empty_strip_clears_an_independently_seeded_session_view() {
        use mixdog_spawn::tasks::HostShellJobs;
        use mixdog_spawn::tasks::StripPublish;
        use mixdog_spawn::tasks::TaskPublisher;
        use mixdog_spawn::tasks::TaskRegistry;
        use mixdog_spawn::tasks::TaskSpec;

        struct CaptureBatches(Mutex<Vec<StripPublish>>);
        impl TaskPublisher for CaptureBatches {
            fn thread_updated(&self, _: &str, _: &ShellJobsState) {}
            fn host_updated(&self, _: &HostShellJobs) {}
            fn schedule_expiry(&self, _: u64) {}
            fn publish(&self, batch: StripPublish) {
                self.0.lock().unwrap().push(batch);
            }
        }

        struct SeededView {
            strip: Mutex<serde_json::Value>,
            updates: mpsc::UnboundedSender<serde_json::Value>,
        }
        #[async_trait::async_trait]
        impl ThreadState for SeededView {
            async fn header(&self, _: &ThreadId) -> Result<mixdog_store::schema::record::Header, mixdog_tools::orch::util::PortError> {
                unimplemented!()
            }
            async fn patch_header(
                &self,
                _: &ThreadId,
                _: serde_json::Map<String, serde_json::Value>,
                _: Vec<String>,
            ) -> Result<(), mixdog_tools::orch::util::PortError> {
                unimplemented!()
            }
            async fn patch_header_at(
                &self,
                thread: &ThreadId,
                at: &mixdog_core_ports::ports::threads::RunFence,
                expect: serde_json::Map<String, serde_json::Value>,
                set: serde_json::Map<String, serde_json::Value>,
                unset: Vec<String>,
            ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, mixdog_tools::orch::util::PortError> {
                mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
            }
            async fn patch_header_if(
                &self,
                _: &ThreadId,
                _: serde_json::Map<String, serde_json::Value>,
                _: serde_json::Map<String, serde_json::Value>,
                _: Vec<String>,
            ) -> Result<Option<serde_json::Map<String, serde_json::Value>>, mixdog_tools::orch::util::PortError> {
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
            async fn held_fields(
                &self,
                _: &ThreadId,
                _: &'static [&'static str],
            ) -> Result<serde_json::Map<String, serde_json::Value>, mixdog_tools::orch::util::PortError> {
                unimplemented!()
            }
            async fn publish(&self, _: &ThreadId, section: Section) -> Result<(), mixdog_tools::orch::util::PortError> {
                let Section::ShellJobs(value) = section else {
                    unreachable!("expected shell jobs section");
                };
                *self.strip.lock().unwrap() = value.clone();
                let _ = self.updates.send(value);
                Ok(())
            }
        }

        let captured = Arc::new(CaptureBatches(Mutex::new(Vec::new())));
        let registry = Arc::new(TaskRegistry::new(captured.clone(), || 10_000));

        // 1. Task starts in TaskRegistry (gen 1, non-empty), but batch 1 has not reached the watch yet.
        let inc = registry
            .start_tracked(TaskSpec {
                task_id: "job-1".into(),
                surface: "shell".into(),
                op: "shell".into(),
                command: "sleep 10".into(),
                cwd: "/w".into(),
                owner: Some("t1".into()),
                powershell: false,
                foreground: false,
                process: None,
                started_at_ms: 10_000,
            })
            .unwrap();

        // 2. Session opens independently of the watch, seeding its first view directly from the registry.
        let seeded = thread_strip_with_delivery(&registry.thread_state("t1"), |_| false, |_| false);
        assert_eq!(seeded["count"], serde_json::json!(1), "seeded view starts non-empty: {seeded}");
        let (updates_tx, mut updates_rx) = mpsc::unbounded_channel();
        let view = Arc::new(SeededView { strip: Mutex::new(seeded), updates: updates_tx });

        // 3. Task is released in TaskRegistry (gen 2, empty).
        registry.release_tracked("job-1", inc).unwrap();

        let batches = std::mem::take(&mut *captured.0.lock().unwrap());
        assert_eq!(batches.len(), 2);
        let (batch1, batch2) = (&batches[0], &batches[1]);
        assert!(batch1.generation < batch2.generation);

        let (strips_tx, strips_rx) = watch::channel(ThreadStrips::default());
        let strips_tx = Arc::new(strips_tx);
        let (_delivered_tx, delivered_rx) = watch::channel(0_u64);
        let (pruned_tx, mut pruned_rx) = mpsc::unbounded_channel();
        let prune_empty: PruneEmptyThread = {
            let strips_tx = strips_tx.clone();
            Arc::new(move |thread, generation| {
                strips_tx.send_if_modified(|all| all.prune_empty(thread, generation));
                let _ = pruned_tx.send((thread.to_owned(), generation));
            })
        };
        let stop = CancellationToken::new();
        let consumer = tokio::spawn(thread_sections(
            strips_rx,
            delivered_rx,
            Arc::new(|_| false),
            Arc::new(|_| false),
            view.clone(),
            Arc::new(|_| {}),
            prune_empty,
            stop.clone(),
        ));

        let deliver = |batch: &StripPublish| {
            strips_tx.send_if_modified(|all| {
                let mut changed = false;
                for (thread, state) in &batch.threads {
                    changed |= all.apply(thread, state, batch.generation);
                }
                changed
            });
        };
        // 4. Out-of-order delivery: final empty generation (gen 2) arrives BEFORE delayed non-empty (gen 1).
        deliver(batch2);
        deliver(batch1);

        // 5. The seeded session view must receive the authoritative empty strip, then the watch entry is pruned.
        let cleared = mixdog_rt::time::timeout(Duration::from_secs(5), updates_rx.recv()).await.expect("seeded view must receive empty update").unwrap();
        assert_eq!(cleared["count"], serde_json::json!(0));
        assert_eq!(cleared["jobs"], serde_json::json!([]));
        assert_eq!(cleared["finished"], serde_json::json!([]));
        assert_eq!(view.strip.lock().unwrap()["count"], serde_json::json!(0));

        let (pruned_thread, pruned_gen) = mixdog_rt::time::timeout(Duration::from_secs(5), pruned_rx.recv()).await.expect("empty entry pruned").unwrap();
        assert_eq!((pruned_thread.as_str(), pruned_gen), ("t1", batch2.generation));
        assert!(strips_tx.borrow().is_empty(), "empty watch entry must be pruned once published");

        // 6. Another late arrival of gen 1 after prune must not resurrect the non-empty strip.
        deliver(batch1);
        assert!(strips_tx.borrow().is_empty(), "stale generation must not resurrect pruned strip");
        assert!(updates_rx.try_recv().is_err(), "stale generation must not publish to view");

        stop.cancel();
        consumer.await.unwrap();
    }

    #[tokio::test]
    async fn delayed_completion_ack_does_not_mark_same_id_survivor_successor() {
        use std::sync::atomic::AtomicBool;
        use std::sync::atomic::Ordering;

        use mixdog_core_api::domain::common::AbsPath;
        use mixdog_core_api::domain::process::ProcessManager;
        use mixdog_core_api::domain::tool::SurfaceKind;
        use mixdog_core_api::domain::tool::Tool as _;
        use mixdog_core_api::domain::tool::ToolContext;
        use mixdog_core_api::domain::tool::ToolIo;
        use mixdog_protocol::ProcessHandle;
        use mixdog_protocol::ToolCallId;
        use mixdog_protocol::TurnId;
        use mixdog_spawn::tasks::HostShellJobs;
        use mixdog_spawn::tasks::TaskPublisher;
        use mixdog_spawn::tasks::TaskRegistry;
        use mixdog_tools::exec::ExecConfig;
        use mixdog_tools::exec::ExecRuntime;
        use mixdog_tools::exec::IoLanes;
        use mixdog_tools::exec::OsPromptElevation;
        use mixdog_tools::exec::ScriptSyntax;
        use mixdog_tools::exec::ShellTool;
        use mixdog_tools::exec::SurvivorWatch;
        use mixdog_tools::exec::Survivors;
        use mixdog_tools::exec::WakeHub;
        use mixdog_tools::policy::exec::NodeCommandPolicy;

        use crate::exec::ChannelNotifier;

        struct NoopPublisher;
        impl TaskPublisher for NoopPublisher {
            fn thread_updated(&self, _: &str, _: &ShellJobsState) {}
            fn host_updated(&self, _: &HostShellJobs) {}
            fn schedule_expiry(&self, _: u64) {}
        }
        struct NoopSyntax;
        #[async_trait::async_trait]
        impl ScriptSyntax for NoopSyntax {
            async fn compiles_as_commonjs(&self, _: &ThreadId, _: &str) -> Result<bool, mixdog_core_api::domain::ext::ExtError> {
                Ok(false)
            }
        }
        type Gate = (Arc<AtomicBool>, watch::Sender<bool>);
        struct ControlledSurvivors {
            gates: Mutex<HashMap<String, Gate>>,
            watching_tx: mpsc::UnboundedSender<String>,
        }
        impl ControlledSurvivors {
            fn arm(&self, task_id: &str) -> Gate {
                let alive = Arc::new(AtomicBool::new(true));
                let (gone_tx, _) = watch::channel(false);
                self.gates.lock().unwrap().insert(task_id.to_owned(), (alive.clone(), gone_tx.clone()));
                (alive, gone_tx)
            }
        }
        #[async_trait::async_trait]
        impl SurvivorWatch for ControlledSurvivors {
            fn survivors(&self, handle: &ProcessHandle) -> Option<Survivors> {
                let gates = self.gates.lock().unwrap();
                let (alive, _) = gates.get(&handle.0)?;
                alive.load(Ordering::SeqCst).then_some(Survivors { reachable: true })
            }
            async fn wait_gone(&self, handle: &ProcessHandle, _: &CancellationToken) -> bool {
                let rx = {
                    let gates = self.gates.lock().unwrap();
                    gates.get(&handle.0).map(|(_, tx)| tx.subscribe())
                };
                let _ = self.watching_tx.send(handle.0.clone());
                if let Some(mut rx) = rx {
                    let _ = rx.wait_for(|gone| *gone).await;
                }
                true
            }
            async fn kill(&self, _: &ProcessHandle) -> bool {
                false
            }
        }

        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let cwd = AbsPath::new(dir.path()).unwrap();
        let (finished_tx, finished_rx) = mpsc::channel(64);
        let (watching_tx, mut watching_rx) = mpsc::unbounded_channel();
        let survivors = Arc::new(ControlledSurvivors { gates: Mutex::new(HashMap::new()), watching_tx });
        let tasks = Arc::new(TaskRegistry::new(Arc::new(NoopPublisher), || 10_000));
        let runtime = ExecRuntime::new(ExecConfig {
            tasks,
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().join("jobs"),
            data_dir: None,
            skill_launcher_dir: None,
            notifier: Some(Arc::new(ChannelNotifier(finished_tx))),
            survivors: Some(survivors.clone()),
            wake: WakeHub::new(),
            policy: Arc::new(NodeCommandPolicy),
            elevation: Arc::new(OsPromptElevation),
            oem: None,
            skill_runtime: None,
            shell: Arc::new(mixdog_tools::exec::FixedShell("/bin/sh".into())),
            script_syntax: Arc::new(NoopSyntax),
            windows: false,
            powershell: false,
            warm_standby: false,
            now_ms: Arc::new(|| 10_000),
        });
        let controlled_processes = Arc::new(ControlledProcesses::default());
        let processes: Arc<dyn ProcessManager> = controlled_processes.clone();
        let shells = Arc::new(ShellControl::new(runtime.clone(), processes.clone()));
        let shell_tool = ShellTool::new(runtime.clone());
        let (delivery_tx, mut delivery_rx) = mpsc::unbounded_channel();
        let (delivered_id_tx, mut delivered_id_rx) = mpsc::unbounded_channel();
        let stop = CancellationToken::new();
        let completions_task = tokio::spawn(completions(finished_rx, Arc::new(ControlledNotifier(delivery_tx)), shells.clone(), delivered_id_tx, stop.clone()));

        let make_ctx = |call: &str| ToolContext {
            call_id: ToolCallId::from(call),
            thread_id: ThreadId::from("t1"),
            turn_id: TurnId::from("r1"),
            tool: "shell".into(),
            cwd: cwd.clone(),
            surface: SurfaceKind::Lead,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(mixdog_core_api::domain::mock::MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(mixdog_core_api::domain::mock::MockApprovalGate::default()),
            files: Arc::new(mixdog_core_api::domain::mock::MockFileService::default()),
            processes: processes.clone(),
            options: Default::default(),
            review: None,
        };

        // Case A: delayed accepted (`true`) ack for the original job must not mark its same-id survivor successor delivered.
        let (alive_ok, gone_ok) = survivors.arm("task-surv-ok");
        shell_tool.call(&make_ctx("surv-ok"), serde_json::json!({ "command": "echo one", "background": true })).await.unwrap();
        controlled_processes.finish("task-surv-ok");

        let (tid1, orig_ok_reply) = mixdog_rt::time::timeout(Duration::from_secs(5), delivery_rx.recv()).await.expect("orig completion arrived").unwrap();
        assert_eq!(tid1, "task-surv-ok");
        // Wait until the survivor successor has replaced the original job in both jobs table and registry.
        let watched1 = mixdog_rt::time::timeout(Duration::from_secs(5), watching_rx.recv()).await.expect("survivor watcher started").unwrap();
        assert_eq!(watched1, "task-surv-ok");
        assert!(runtime.get_by_id("task-surv-ok").is_some_and(|job| job.survivors));

        // Now settle the original job's delayed accepted ack, then end the survivor so its own completion enters the sequential loop.
        orig_ok_reply.send(true).unwrap();
        alive_ok.store(false, Ordering::SeqCst);
        gone_ok.send_replace(true);
        let (tid1_surv, surv_ok_reply) =
            mixdog_rt::time::timeout(Duration::from_secs(5), delivery_rx.recv()).await.expect("survivor completion arrived").unwrap();
        assert_eq!(tid1_surv, "task-surv-ok");

        // By now `orig_ok_reply` has been processed, while `surv_ok_reply` is still pending: successor must remain undelivered.
        assert!(!shells.is_delivered("task-surv-ok"), "delayed accepted ack for old job must not mark successor delivered");
        assert!(!shells.is_undeliverable("task-surv-ok"));
        assert!(delivered_id_rx.try_recv().is_err(), "stale accepted ack must not emit delivered for successor");

        // Accepting the successor's own completion marks it delivered.
        surv_ok_reply.send(true).unwrap();
        let delivered_id = mixdog_rt::time::timeout(Duration::from_secs(5), delivered_id_rx.recv()).await.expect("successor delivered").unwrap();
        assert_eq!(delivered_id, "task-surv-ok");
        assert!(shells.is_delivered("task-surv-ok"));

        // Case B: delayed refused (`false`) ack for the original job must not mark its same-id survivor successor undeliverable.
        let (alive_ref, gone_ref) = survivors.arm("task-surv-ref");
        shell_tool.call(&make_ctx("surv-ref"), serde_json::json!({ "command": "echo two", "background": true })).await.unwrap();
        controlled_processes.finish("task-surv-ref");

        let (tid2, orig_ref_reply) = mixdog_rt::time::timeout(Duration::from_secs(5), delivery_rx.recv()).await.expect("orig2 completion arrived").unwrap();
        assert_eq!(tid2, "task-surv-ref");
        let watched2 = mixdog_rt::time::timeout(Duration::from_secs(5), watching_rx.recv()).await.expect("survivor2 watcher started").unwrap();
        assert_eq!(watched2, "task-surv-ref");
        assert!(runtime.get_by_id("task-surv-ref").is_some_and(|job| job.survivors));

        orig_ref_reply.send(false).unwrap();
        alive_ref.store(false, Ordering::SeqCst);
        gone_ref.send_replace(true);
        let (tid2_surv, surv_ref_reply) =
            mixdog_rt::time::timeout(Duration::from_secs(5), delivery_rx.recv()).await.expect("survivor2 completion arrived").unwrap();
        assert_eq!(tid2_surv, "task-surv-ref");

        assert!(!shells.is_undeliverable("task-surv-ref"), "delayed refusal for old job must not mark successor undeliverable");
        assert!(!shells.is_delivered("task-surv-ref"));

        // Refusing the successor's own completion marks it undeliverable.
        let mut updates = shells.delivered_updates();
        let _ = updates.borrow_and_update();
        surv_ref_reply.send(false).unwrap();
        mixdog_rt::time::timeout(Duration::from_secs(5), updates.changed()).await.expect("successor undeliverable notified").unwrap();
        assert!(shells.is_undeliverable("task-surv-ref"));
        assert!(!shells.is_delivered("task-surv-ref"));

        stop.cancel();
        completions_task.await.unwrap();
    }
}
