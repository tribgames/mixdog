//! `ingest/transcript-watcher.mjs`: keeps transcripts flowing into the store while the runtime is
//! up - a debounced per-file ingest on change events and a periodic safety sweep over recently
//! active transcripts. The change source is the core's one OS watcher (`FolderWatcher`), attached
//! recursively to the root on every platform.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use mixdog_rt::{CancellationToken, LaneToken};
use mixdog_statefile::metadata;
use mixdog_workspace::watcher::{ChangeKind, ChangeSink, FolderWatcher};
use tokio::sync::Semaphore;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::TranscriptIngest;
use super::discovery::{Active, discover_active_transcripts, is_watchable, mtime_ms};
use crate::bots::delivery::env::RetryTimer;
use crate::memory::cycles::requests::wait;
use crate::memory::error::Result;
use crate::memory::lifecycle::{Reservation, Scope};

const SAFETY_POLL: Duration = Duration::from_secs(5 * 60);
const DEBOUNCE: Duration = Duration::from_millis(500);
/// Matches `BACKFILL_CONCURRENCY` (`service/maintenance.rs`).
const SWEEP_CONCURRENCY: usize = 3;
/// The id of the watch on the shared `FolderWatcher`; the composed sink routes batches carrying it
/// to [`TranscriptSink::change_sink`].
pub const WATCH_ID: &str = "memory-transcripts";

fn log(message: &str) {
    mixdog_rt::memory_stderr!("{}", message.trim_end_matches('\n'));
}

fn select_unconsumed(mut active: Vec<Active>, consumed: &Mutex<HashMap<String, f64>>) -> Vec<PathBuf> {
    active.sort_by(|a, b| b.mtime.total_cmp(&a.mtime));
    let consumed = consumed.lock().expect("consumed");
    if consumed.is_empty() {
        return active.into_iter().map(|entry| entry.path).collect();
    }
    active
        .into_iter()
        .filter(|entry| {
            let key = entry.path.to_string_lossy();
            !consumed.get(key.as_ref()).is_some_and(|prev| *prev >= entry.mtime)
        })
        .map(|entry| entry.path)
        .collect()
}

async fn run_bounded<T, F, Fut>(items: Vec<T>, concurrency: usize, stop: &CancellationToken, work: F)
where
    F: Fn(T) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    futures::stream::iter(items.into_iter().take_while(|_| !stop.is_cancelled()))
        .map(work)
        .buffer_unordered(concurrency.max(1))
        .for_each(|()| std::future::ready(()))
        .await;
}

#[derive(Default)]
struct Queue {
    closed: bool,
    active: usize,
    /// The debounce timer waiting for each file, under its number; cancelling it ends the wait.
    pending: HashMap<String, (u64, CancellationToken)>,
    next_timer: u64,
    /// Fired debounces awaiting a free ingest slot, deduplicated by path key (zero waiting tasks).
    ready: VecDeque<(String, PathBuf)>,
    ready_keys: HashSet<String>,
}

struct Admission {
    limit: usize,
    queue: Mutex<Queue>,
    slots: Semaphore,
}

struct AdmissionGuard<'a> {
    admission: &'a Admission,
    armed: bool,
}

impl Drop for AdmissionGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut queue = self.admission.queue.lock().expect("pending");
            queue.active = queue.active.saturating_sub(1);
        }
    }
}

enum FireOutcome<'a> {
    Admitted(AdmissionGuard<'a>, PathBuf),
    Queued,
    Ignored,
}

impl Admission {
    fn new(limit: usize) -> Self {
        Self { limit, queue: Mutex::default(), slots: Semaphore::new(limit) }
    }

    fn schedule(&self, key: String, work: &Scope) -> Option<(u64, CancellationToken, Reservation)> {
        let mut queue = self.queue.lock().expect("pending");
        if queue.closed || queue.ready_keys.contains(&key) {
            return None;
        }
        // An inert slot under the lock; the work is installed after the lock is released, so a cut that refuses it destroys nothing under the lock.
        let reservation = work.reserve()?;
        queue.next_timer += 1;
        let id = queue.next_timer;
        let timer = CancellationToken::new();
        let waiting = timer.clone();
        if let Some((_, old)) = queue.pending.insert(key, (id, timer)) {
            old.cancel();
        }
        Some((id, waiting, reservation))
    }

    fn fire(&self, key: &str, id: u64, file: PathBuf) -> FireOutcome<'_> {
        let mut queue = self.queue.lock().expect("pending");
        if !queue.pending.get(key).is_some_and(|(held, _)| *held == id) {
            return FireOutcome::Ignored;
        }
        queue.pending.remove(key);
        if queue.closed {
            return FireOutcome::Ignored;
        }
        if queue.active < self.limit {
            queue.active += 1;
            FireOutcome::Admitted(AdmissionGuard { admission: self, armed: true }, file)
        } else {
            if queue.ready_keys.insert(key.to_owned()) {
                queue.ready.push_back((key.to_owned(), file));
            }
            FireOutcome::Queued
        }
    }

    fn next_or_release(&self, guard: &mut AdmissionGuard<'_>) -> Option<PathBuf> {
        let mut queue = self.queue.lock().expect("pending");
        if !queue.closed
            && let Some((key, path)) = queue.ready.pop_front()
        {
            queue.ready_keys.remove(&key);
            return Some(path);
        }
        queue.active = queue.active.saturating_sub(1);
        guard.armed = false;
        None
    }

    fn close(&self) {
        let mut queue = self.queue.lock().expect("pending");
        queue.closed = true;
        for (_, (_, timer)) in queue.pending.drain() {
            timer.cancel();
        }
        queue.ready.clear();
        queue.ready_keys.clear();
        self.slots.close();
    }

    #[cfg(test)]
    fn timers_waiting(&self) -> usize {
        self.queue.lock().expect("pending").pending.len()
    }
}

struct Sink(UnboundedSender<Vec<String>>);

impl ChangeSink for Sink {
    fn changed(&self, _watch_id: &str, paths: Vec<String>, _kind: ChangeKind) {
        let _ = self.0.send(paths);
    }
}

struct Shared {
    root: PathBuf,
    ingest: Arc<TranscriptIngest>,
    /// `consumedMtime`: a file whose mtime was fully consumed is not read again until it changes.
    consumed: Mutex<HashMap<String, f64>>,
    /// Bounds concurrent ingests and coalesces saturated debounces under one lock so `stop` cancels queued work.
    admission: Admission,
    /// The watcher's group of the database's owner: the event and sweep tasks and every debounce, sleeping or ingesting. The registry is its only
    /// bookkeeping (a completed debounce retires with its slot); shutdown waits for the group before the store closes.
    work: Scope,
    timer: Arc<dyn RetryTimer>,
    #[cfg(test)]
    ingests_started: std::sync::atomic::AtomicUsize,
}

impl Shared {
    /// `ingestOne`: ingests one file unless its mtime was already fully consumed.
    async fn ingest_one(&self, file: &Path) {
        // Each path rejoins the FIFO behind waiting sweep paths, even under continuous edits.
        let Ok(_slot) = self.admission.slots.acquire().await else { return };
        #[cfg(test)]
        self.ingests_started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let lane = self.ingest.io.maintenance;
        let key = file.to_string_lossy().into_owned();
        let stat = {
            let file = file.to_owned();
            match lane.submit_wait(&CancellationToken::new(), move |lane| metadata(lane, &file).ok().map(|m| (m.len() as f64, mtime_ms(&m)))).await {
                Ok(job) => job.await.ok().flatten(),
                Err(_) => None,
            }
        };
        let Some((size, Some(mtime))) = stat else { return };
        if self.consumed.lock().expect("consumed").get(&key).is_some_and(|prev| *prev >= mtime) {
            return;
        }
        let ingested = self.ingest.ingest_transcript_file(file, None).await;
        match ingested {
            Ok(n) => {
                // Marked consumed only once the persisted offset has passed the observed size: on a
                // transient insert error the offset stays before the failed line, and caching the
                // mtime would hide the retry until the file changed again.
                if self.ingest.get_offset(file).is_some_and(|off| off.bytes >= size) {
                    self.consumed.lock().expect("consumed").insert(key, mtime);
                }
                if n > 0 {
                    let base = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    log(&format!("[transcript-watch] ingested {n} entries from {base}\n"));
                }
            }
            Err(error) => log(&format!("[transcript-watch] ingest error: {}\n", error.message())),
        }
    }

    async fn ingest_and_drain(&self, mut file: PathBuf, mut guard: AdmissionGuard<'_>) {
        loop {
            self.ingest_one(&file).await;
            match self.admission.next_or_release(&mut guard) {
                Some(next) => file = next,
                None => break,
            }
        }
    }

    fn prune(&self, active: &[Active]) {
        if self.consumed.lock().expect("consumed").is_empty() {
            return;
        }
        let keep: HashSet<String> = active.iter().map(|a| a.path.to_string_lossy().into_owned()).collect();
        self.consumed.lock().expect("consumed").retain(|key, _| keep.contains(key));
    }

    /// `safetySweep`: recently active transcripts, newest first with bounded concurrency.
    async fn safety_sweep(&self, stop: &CancellationToken) {
        if stop.is_cancelled() {
            return;
        }
        let now = (self.ingest.now)() as f64;
        let active = discover_active_transcripts(self.ingest.io.maintenance, &self.root, now).await;
        self.prune(&active);
        let paths = select_unconsumed(active, &self.consumed);
        run_bounded(paths, SWEEP_CONCURRENCY, stop, |path| async move { self.ingest_one(&path).await }).await;
    }

    /// `scheduleIngest`: a burst of events for one file becomes one ingest, 500 ms after the last.
    fn schedule_ingest(self: &Arc<Self>, file: PathBuf) {
        let key = file.to_string_lossy().into_owned();
        let Some((id, waiting, reservation)) = self.admission.schedule(key.clone(), &self.work) else { return };
        let this = Arc::clone(self);
        let _debounce = reservation.activate("memory-transcript-debounce", async move {
            tokio::select! {
                () = waiting.cancelled() => return,
                () = wait(this.timer.as_ref(), DEBOUNCE) => {}
            }
            if let FireOutcome::Admitted(guard, file) = this.admission.fire(&key, id, file) {
                this.ingest_and_drain(file, guard).await;
            }
        });
    }
}

/// A running watcher; [`TranscriptWatcher::stop`] ends it. Its tasks are a group of the database's owner, started only after the handle exists
/// ([`TranscriptWatcher::new`], then [`TranscriptWatcher::start`]): the owner publishes the handle first, so no task runs that its stop cannot reach.
pub struct TranscriptWatcher {
    shared: Arc<Shared>,
    folders: Arc<FolderWatcher>,
    stop: CancellationToken,
}

/// `startTranscriptWatcher`: resolves after the first active-transcript sweep.
pub async fn start_transcript_watcher(
    root: PathBuf,
    ingest: Arc<TranscriptIngest>,
    folders: Arc<FolderWatcher>,
    sink: &TranscriptSink,
    timer: Arc<dyn RetryTimer>,
) -> TranscriptWatcher {
    let watcher = TranscriptWatcher::new(root, ingest, folders, timer);
    watcher.start(sink).await;
    watcher
}

impl TranscriptWatcher {
    /// The watcher's handle; nothing runs until [`Self::start`].
    pub fn new(root: PathBuf, ingest: Arc<TranscriptIngest>, folders: Arc<FolderWatcher>, timer: Arc<dyn RetryTimer>) -> Self {
        let shared = Arc::new(Shared {
            root,
            ingest: ingest.clone(),
            consumed: Mutex::default(),
            admission: Admission::new(SWEEP_CONCURRENCY),
            work: ingest.db.scope().sub_scope(),
            timer,
            #[cfg(test)]
            ingests_started: Default::default(),
        });
        Self { shared, folders, stop: CancellationToken::new() }
    }

    /// The OS watch, the first sweep, then the periodic sweep task. A watcher already stopped starts nothing.
    pub async fn start(&self, sink: &TranscriptSink) {
        let (shared, folders, stop) = (&self.shared, &self.folders, &self.stop);
        let root = shared.root.clone();
        let scope = shared.work.clone();
        if stop.is_cancelled() {
            return;
        }
        match folders.watch(WATCH_ID, &root, true) {
            Ok(()) => {
                log(&format!("[transcript-watch] fs.watch(recursive) active on {}\n", root.display()));
                let (events, mut changes) = (Arc::clone(shared), sink.receiver());
                let stopped = stop.clone();
                let _events = scope.spawn("memory-transcript-events", async move {
                    loop {
                        let paths = tokio::select! {
                            () = stopped.cancelled() => break,
                            paths = changes.recv() => match paths { Some(paths) => paths, None => break },
                        };
                        for path in paths {
                            let path = PathBuf::from(path);
                            let Ok(relative) = path.strip_prefix(&events.root) else { continue };
                            if is_watchable(&relative.to_string_lossy()) {
                                events.schedule_ingest(path);
                            }
                        }
                    }
                });
            }
            Err(error) => log(&format!("[transcript-watch] fs.watch setup failed: {} \u{2014} relying on safety sweep only\n", error.message)),
        }
        // Runtime readiness includes the first sweep: without it a lazily started memory service can
        // answer recall before the current session's persisted rows exist.
        shared.safety_sweep(stop).await;
        if stop.is_cancelled() {
            return;
        }
        let (sweeper, stopped) = (Arc::clone(shared), stop.clone());
        let _sweep = scope.spawn("memory-transcript-sweep", async move {
            loop {
                tokio::select! {
                    () = stopped.cancelled() => break,
                    () = wait(sweeper.timer.as_ref(), SAFETY_POLL) => {}
                }
                sweeper.safety_sweep(&stopped).await;
            }
        });
    }
}

/// The channel between the OS watcher's thread and the watcher's event task. Build it first, hand
/// [`TranscriptSink::change_sink`] to the `FolderWatcher`, then pass it to
/// [`start_transcript_watcher`].
pub struct TranscriptSink {
    tx: UnboundedSender<Vec<String>>,
    rx: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Vec<String>>>>,
}

impl Default for TranscriptSink {
    fn default() -> Self {
        let (tx, rx) = unbounded_channel();
        Self { tx, rx: Mutex::new(Some(rx)) }
    }
}

impl TranscriptSink {
    /// The sink the shared `FolderWatcher` routes this watcher's batches to.
    pub fn change_sink(&self) -> Arc<dyn ChangeSink> {
        Arc::new(Sink(self.tx.clone()))
    }

    fn receiver(&self) -> tokio::sync::mpsc::UnboundedReceiver<Vec<String>> {
        self.rx.lock().expect("sink receiver").take().expect("a transcript sink serves one watcher")
    }
}

impl TranscriptWatcher {
    /// `stop()`: no timer is armed from now on, those waiting end, and the sweep and the OS
    /// watch end. An ingest already running finishes: [`Self::finished`] waits for it.
    pub fn stop(&self) {
        self.stop.cancel();
        self.close_timers();
        self.folders.unwatch(WATCH_ID);
        self.shared.consumed.lock().expect("consumed").clear();
    }

    fn close_timers(&self) {
        self.shared.admission.close();
    }

    /// Waits, after [`Self::stop`], for everything the watcher started: its group is sealed (no timer is armed after `stop`, which set `closed`)
    /// and the wait is the owner's own idle wait of that group: the event and sweep tasks, the cancelled timers and the ingestions running. The
    /// caller persists offsets and closes the store only after this returns. A wait abandoned at the stop's deadline leaves them owned, and the
    /// owner's revocation ends them.
    pub async fn finished(&self) -> Result<()> {
        self.close_timers();
        self.shared.work.seal();
        self.shared.work.idle().await;
        Ok(())
    }

    /// The watcher's work still outstanding.
    #[cfg(test)]
    pub(crate) fn outstanding(&self) -> usize {
        self.shared.work.running()
    }
}

#[cfg(test)]
impl TranscriptWatcher {
    /// Debounce timers armed and not yet fired.
    pub(crate) fn timers_waiting(&self) -> usize {
        self.shared.admission.timers_waiting()
    }

    /// Ingests that took their slot: from then on `stop` no longer cancels them, and `finished` waits for them.
    pub(crate) fn ingests_started(&self) -> usize {
        self.shared.ingests_started.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn admission_coalesces_saturated_debounces_without_extra_waiters_and_drains_on_release() {
        let admission = Admission::new(SWEEP_CONCURRENCY);
        let scope = Scope::new();
        let mut guards = Vec::new();
        for idx in 0..SWEEP_CONCURRENCY {
            let key = format!("busy-{idx}.jsonl");
            let (id, _tok, _res) = admission.schedule(key.clone(), &scope).unwrap();
            let FireOutcome::Admitted(guard, _) = admission.fire(&key, id, PathBuf::from(&key)) else {
                panic!("slot {idx} should admit");
            };
            guards.push(guard);
        }

        let (id_a, _tok_a, _res_a) = admission.schedule("a.jsonl".into(), &scope).unwrap();
        assert!(matches!(admission.fire("a.jsonl", id_a, PathBuf::from("a.jsonl")), FireOutcome::Queued));
        assert!(admission.schedule("a.jsonl".into(), &scope).is_none());

        let (id_b, _tok_b, _res_b) = admission.schedule("b.jsonl".into(), &scope).unwrap();
        assert!(matches!(admission.fire("b.jsonl", id_b, PathBuf::from("b.jsonl")), FireOutcome::Queued));
        assert_eq!(admission.timers_waiting(), 0);

        let mut drained = Vec::new();
        for mut guard in guards {
            while let Some(path) = admission.next_or_release(&mut guard) {
                drained.push(path);
            }
        }
        assert_eq!(drained, vec![PathBuf::from("a.jsonl"), PathBuf::from("b.jsonl")]);
        assert_eq!(admission.queue.lock().expect("pending").active, 0);
    }

    #[test]
    fn admission_close_cancels_pending_and_clears_queued_ready_while_admitted_finish() {
        let admission = Admission::new(SWEEP_CONCURRENCY);
        let scope = Scope::new();
        let mut guards = Vec::new();
        for idx in 0..SWEEP_CONCURRENCY {
            let key = format!("run-{idx}.jsonl");
            let (id, _tok, _res) = admission.schedule(key.clone(), &scope).unwrap();
            let FireOutcome::Admitted(guard, _) = admission.fire(&key, id, PathBuf::from(&key)) else {
                panic!("slot {idx} should admit");
            };
            guards.push(guard);
        }

        let (id_q, _tok_q, _res_q) = admission.schedule("queued.jsonl".into(), &scope).unwrap();
        assert!(matches!(admission.fire("queued.jsonl", id_q, PathBuf::from("queued.jsonl")), FireOutcome::Queued));
        let (_id_p, tok_p, _res_p) = admission.schedule("pending.jsonl".into(), &scope).unwrap();
        assert_eq!(admission.timers_waiting(), 1);

        admission.close();
        assert!(tok_p.is_cancelled());
        assert_eq!(admission.timers_waiting(), 0);
        assert!(admission.schedule("after-close.jsonl".into(), &scope).is_none());

        for mut guard in guards {
            assert!(admission.next_or_release(&mut guard).is_none());
        }
        assert_eq!(admission.queue.lock().expect("pending").active, 0);
    }

    #[test]
    fn select_unconsumed_orders_newest_first_and_skips_already_consumed_files() {
        let consumed = Mutex::new(HashMap::from([("done.jsonl".to_owned(), 200.0), ("updated.jsonl".to_owned(), 150.0)]));
        let active = vec![
            Active { path: PathBuf::from("older.jsonl"), mtime: 100.0 },
            Active { path: PathBuf::from("done.jsonl"), mtime: 200.0 },
            Active { path: PathBuf::from("updated.jsonl"), mtime: 250.0 },
            Active { path: PathBuf::from("newest.jsonl"), mtime: 300.0 },
        ];
        assert_eq!(select_unconsumed(active, &consumed), vec![PathBuf::from("newest.jsonl"), PathBuf::from("updated.jsonl"), PathBuf::from("older.jsonl")]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_bounded_caps_concurrent_work_and_completes_every_item() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let completed = Arc::new(AtomicUsize::new(0));
        let stop = CancellationToken::new();

        run_bounded((0usize..12).collect(), SWEEP_CONCURRENCY, &stop, |_| {
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            let completed = Arc::clone(&completed);
            async move {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::task::yield_now().await;
                active.fetch_sub(1, Ordering::SeqCst);
                completed.fetch_add(1, Ordering::SeqCst);
            }
        })
        .await;

        assert_eq!(peak.load(Ordering::SeqCst), SWEEP_CONCURRENCY);
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert_eq!(completed.load(Ordering::SeqCst), 12);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn run_bounded_stops_admitting_after_cancel_while_finishing_in_flight() {
        let started = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = tokio::sync::watch::channel(false);
        let release_tx = Arc::new(release_tx);
        let stop = CancellationToken::new();

        run_bounded((0usize..10).collect(), SWEEP_CONCURRENCY, &stop, |_| {
            let started = Arc::clone(&started);
            let finished = Arc::clone(&finished);
            let release_tx = Arc::clone(&release_tx);
            let mut release_rx = release_rx.clone();
            let stop = stop.clone();
            async move {
                if started.fetch_add(1, Ordering::SeqCst) + 1 == SWEEP_CONCURRENCY {
                    stop.cancel();
                    let _ = release_tx.send(true);
                } else {
                    let _ = release_rx.wait_for(|&released| released).await;
                }
                finished.fetch_add(1, Ordering::SeqCst);
            }
        })
        .await;

        assert_eq!(started.load(Ordering::SeqCst), SWEEP_CONCURRENCY);
        assert_eq!(finished.load(Ordering::SeqCst), SWEEP_CONCURRENCY);
    }
}
