//! The worker pool behind [`ExtPool`] (RL §11): a dispatcher task that owns the queues, the
//! workers and their slots, and nothing else. Workers are single-call processes started on
//! demand. A worker still on a cancelled call after [`CANCEL_GRACE`] is ended, and so is one
//! still there [`CLOSE_GRACE`] after shutdown or idle retirement asked it to leave.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::task::Poll;

use arc_swap::ArcSwap;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::ext::ExtCall;
use mixdog_core_api::domain::ext::ExtError;
use mixdog_core_api::domain::ext::ExtFrame;
use mixdog_core_api::domain::ext::ExtPool;
use mixdog_core_api::domain::ext::ExtWorkerId;
use mixdog_core_api::domain::ext::ExtWorkerState;
use mixdog_core_api::domain::ext::ExtWorkerStatus;
use mixdog_protocol::ThreadId;
use mixdog_rt::LaneToken;
use mixdog_rt::SpawnIo;
use mixdog_rt::TaskClass;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::browser;
use crate::browser::BrowserHandle;
use crate::browser::RenderBrowser;
use crate::browser::RenderBrowserConfig;
use crate::exits::ChildExits;
use crate::exits::ExtHostError;
use crate::frame;
use crate::process;
use crate::process::WorkerIo;
use crate::schedule::Schedule;
use crate::shared::CallOut;
use crate::shared::Event;
use crate::shared::Queued;
use crate::stream::CallStream;

/// How long a worker may keep a call after its caller dropped it and the cancel was sent, before the
/// worker is ended.
pub const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// How the grace is waited out, one future per cancelled call: the product's is a timer of [`CANCEL_GRACE`]
/// ([`timer_grace`]); a test that must move the grace by an explicit step instead of by real time passes its own to
/// `ExtHostPool::with_grace` (compiled only with the crate's `test-support` feature).
pub type GraceWait = Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

pub fn timer_grace() -> GraceWait {
    Arc::new(|| {
        Box::pin(async {
            // Nothing ends the wait but its deadline.
            let _ = mixdog_rt::scoped::Scope::new().within(CANCEL_GRACE).run(std::future::pending::<()>()).await;
        })
    })
}

/// How long a worker has to leave on `BYE` before it is ended with its job: its office session hosts quit the
/// applications they own first (`closeOfficeSessions`), 3 to 5 s for a Word and an Excel.
const CLOSE_GRACE: std::time::Duration = std::time::Duration::from_secs(10);
/// How long a worker that holds no thread's state may sit idle before it is asked to leave: a document job's parsers, OCR
/// models and page buffers stay in its memory until it exits.
const RETIRE_IDLE: std::time::Duration = std::time::Duration::from_secs(120);

/// Calls accepted and not yet released by their consumer; beyond it a call is `Overloaded`.
pub const DEFAULT_PENDING_CAP: usize = 64;

#[derive(Clone, Debug)]
pub struct ExtHostConfig {
    /// The worker program and its arguments (the core executable run as `ext-worker`).
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Worker processes at most (W).
    pub workers: usize,
    pub pending_cap: usize,
    pub spawn_io: SpawnIo,
    pub render_browser: RenderBrowserConfig,
}

/// W = min(4, max(1, cores/4)); the `office.workers` setting is clamped to 1..=cores.
pub fn worker_count(configured: Option<usize>, cores: usize) -> usize {
    let cores = cores.max(1);
    match configured {
        Some(n) => n.clamp(1, cores),
        None => (cores / 4).clamp(1, 4),
    }
}

pub struct ExtHostPool {
    events: UnboundedSender<Event>,
    status: Arc<ArcSwap<Vec<ExtWorkerStatus>>>,
    pending: Arc<AtomicUsize>,
    pending_cap: usize,
    next_call: AtomicU32,
    browser_launches: Arc<AtomicU64>,
    browser: BrowserHandle,
    /// Every accepted call's window counter, to observe the core reader's side of the windows.
    #[cfg(feature = "test-support")]
    windows: std::sync::Mutex<Vec<std::sync::Weak<AtomicU64>>>,
}

impl ExtHostPool {
    /// Starts the dispatcher on the work executor. No worker process exists until a call needs
    /// one (the host is never on the boot path). Must run inside the Tokio runtime; fails when the
    /// child-exit signal cannot be registered.
    pub fn new(config: ExtHostConfig) -> Result<Self, ExtHostError> {
        Self::build(config, timer_grace())
    }

    /// [`Self::new`] with the cancel grace waited out by `grace`. A test seam: a product build (which refuses
    /// `test-support`, see `build.rs`) cannot shorten the grace.
    #[cfg(feature = "test-support")]
    pub fn with_grace(config: ExtHostConfig, grace: GraceWait) -> Result<Self, ExtHostError> {
        Self::build(config, grace)
    }

    fn build(config: ExtHostConfig, grace: GraceWait) -> Result<Self, ExtHostError> {
        let exits = ChildExits::watch()?;
        let (events, inbox) = mpsc::unbounded_channel();
        let status = Arc::new(ArcSwap::from_pointee(Vec::new()));
        let pending_cap = config.pending_cap;
        let dispatcher_events = events.clone();
        let dispatcher_status = status.clone();
        let rt = Handle::current();
        let browser_launches = Arc::new(AtomicU64::new(0));
        let browser = browser::start(config.render_browser.clone(), config.spawn_io, rt.clone(), browser_launches.clone(), exits.clone());
        let dispatcher_browser = browser.clone();
        mixdog_rt::spawn("exthost.dispatch", TaskClass::Work, async move {
            let dispatcher = Dispatcher::new(config, rt, dispatcher_events, dispatcher_browser, dispatcher_status, exits, grace);
            dispatcher.run(inbox).await;
        });
        Ok(Self {
            events,
            status,
            pending: Arc::new(AtomicUsize::new(0)),
            pending_cap,
            next_call: AtomicU32::new(1),
            browser_launches,
            browser,
            #[cfg(feature = "test-support")]
            windows: std::sync::Mutex::default(),
        })
    }

    /// Chunk bytes the core's reader has delivered and the consumer has not yet taken, for each
    /// call still alive. A call whose window is full shows `CALL_WINDOW_BYTES`.
    #[cfg(feature = "test-support")]
    pub fn outstanding_window_bytes(&self) -> Vec<u64> {
        let mut windows = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        windows.retain(|w| w.strong_count() > 0);
        windows.iter().filter_map(std::sync::Weak::upgrade).map(|w| w.load(Ordering::Acquire)).collect()
    }

    /// The shared render browser, for in-process users (the web renderer): the same browser the
    /// workers lay HTML out in, launched on first need and closed when idle.
    pub fn render_browser(&self) -> RenderBrowser {
        RenderBrowser(self.browser.clone())
    }

    /// Shared render browsers launched so far: one while it is reused, more only after it exited.
    pub fn browser_launches(&self) -> u64 {
        self.browser_launches.load(Ordering::Relaxed)
    }

    /// Releases a thread's pin and tells its worker to drop the state held for that thread so normal idle retirement applies.
    pub fn release_thread(&self, thread: &ThreadId) {
        let _ = self.events.send(Event::ReleaseThread(thread.clone()));
    }

    /// Closes the host: every worker is asked to leave (`BYE`), one still there after `CLOSE_GRACE`
    /// has its owner kill its group, and this returns when each owner has signalled and reaped, and
    /// the shared render browser has too. The core's stop procedure must await this before the
    /// runtime is dropped, so no owner is cut off mid-wait. Calls still queued end `Unavailable`.
    pub async fn close(&self) {
        let (done, closed) = oneshot::channel();
        if self.events.send(Event::Shutdown(Some(done))).is_ok() {
            let _ = closed.await;
        }
    }
}

impl Drop for ExtHostPool {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Shutdown(None));
    }
}

impl ExtPool for ExtHostPool {
    fn call(&self, call: ExtCall) -> Result<Box<dyn EventSource<ExtFrame>>, ExtError> {
        if self.pending.fetch_add(1, Ordering::AcqRel) >= self.pending_cap {
            self.pending.fetch_sub(1, Ordering::AcqRel);
            return Err(ExtError::Overloaded);
        }
        let id = self.next_call.fetch_add(1, Ordering::Relaxed).max(1);
        let (frames_tx, frames) = mpsc::unbounded_channel();
        let outstanding = Arc::new(AtomicU64::new(0));
        #[cfg(feature = "test-support")]
        self.windows.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&outstanding));
        let route = Arc::new(OnceLock::new());
        let queued = Queued { call, out: Arc::new(CallOut { frames: frames_tx, outstanding: outstanding.clone() }), route: route.clone() };
        let stream = CallStream { id, frames, outstanding, route, events: self.events.clone(), pending: self.pending.clone(), finished: false };
        // On failure `stream` drops here and gives the pending slot back.
        self.events.send(Event::Enqueue { id, queued }).map_err(|_| ExtError::Unavailable { reason: "extension host stopped".to_owned() })?;
        Ok(Box::new(stream))
    }

    fn status(&self) -> Vec<ExtWorkerStatus> {
        self.status.load().as_ref().clone()
    }

    fn stop_worker(&self, worker: ExtWorkerId) -> Result<(), ExtError> {
        if !self.status.load().iter().any(|s| s.id == worker) {
            return Err(ExtError::UnknownWorker);
        }
        self.events.send(Event::Stop(worker.0)).map_err(|_| ExtError::UnknownWorker)
    }
}

enum WorkerState {
    /// Spawned (or being spawned) and not yet `ready`.
    Starting,
    Idle,
    Busy {
        call: u32,
        thread: ThreadId,
        since_seq: u64,
        released: bool,
    },
}

struct Worker {
    state: WorkerState,
    /// Present once the process exists.
    io: Option<WorkerIo>,
    /// "Stop worker" arrived before the process existed; applied the moment it does.
    stop_requested: bool,
    /// The idle deadline, or the BYE grace when retiring. Dropped when no longer applicable.
    retirement_timer: Option<Pin<Box<mixdog_rt::time::Sleep>>>,
    /// Asked to leave for being idle (`RETIRE_IDLE`): it takes no call, and its exit frees the slot.
    retiring: bool,
}

struct Dispatcher {
    config: ExtHostConfig,
    rt: Handle,
    events: UnboundedSender<Event>,
    browser: BrowserHandle,
    status: Arc<ArcSwap<Vec<ExtWorkerStatus>>>,
    exits: ChildExits,
    workers: BTreeMap<u32, Worker>,
    next_worker: u32,
    schedule: Schedule<Queued>,
    running: HashMap<u32, u32>,
    seq: u64,
    /// The last spawn failed; no new spawn until another call arrives.
    spawn_failed: bool,
    shutting_down: bool,
    closers: Vec<oneshot::Sender<()>>,
    grace: GraceWait,
}

impl Dispatcher {
    fn new(
        config: ExtHostConfig,
        rt: Handle,
        events: UnboundedSender<Event>,
        browser: BrowserHandle,
        status: Arc<ArcSwap<Vec<ExtWorkerStatus>>>,
        exits: ChildExits,
        grace: GraceWait,
    ) -> Self {
        let per_thread_cap = config.workers.div_ceil(2).max(1);
        Self {
            grace,
            config,
            rt,
            events,
            browser,
            status,
            exits,
            workers: BTreeMap::new(),
            next_worker: 0,
            schedule: Schedule::new(per_thread_cap),
            running: HashMap::new(),
            seq: 0,
            spawn_failed: false,
            shutting_down: false,
            closers: Vec::new(),
        }
    }

    async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Event>) {
        loop {
            tokio::select! {
                event = inbox.recv() => {
                    let Some(event) = event else { break };
                    self.on(event);
                }
                worker = Self::next_retirement(&mut self.workers) => self.retirement_due(worker),
            }
            if self.shutting_down && self.workers.is_empty() {
                break;
            }
        }
        // Every worker owner has reaped; the render browser's owner is next, so nothing of the
        // host is left running when `close` returns.
        self.browser.shutdown().await;
        for closer in self.closers.drain(..) {
            let _ = closer.send(());
        }
    }

    fn on(&mut self, event: Event) {
        match event {
            Event::Enqueue { id, queued } => {
                if self.shutting_down {
                    fail(&queued, closing());
                    return;
                }
                self.spawn_failed = false;
                let thread = queued.call.thread.clone();
                self.schedule.enqueue(thread, id, queued);
                self.pump();
            }
            Event::Dropped(call) => self.on_dropped(call),
            Event::Spawned { worker, result } => self.on_spawned(worker, result),
            Event::Ready(worker) => {
                if let Some(entry) = self.workers.get_mut(&worker)
                    && matches!(entry.state, WorkerState::Starting)
                    && !entry.stop_requested
                {
                    entry.state = WorkerState::Idle;
                    self.pump();
                }
            }
            Event::Finished { worker, call, pin } => {
                self.running.remove(&call);
                if let Some(entry) = self.workers.get_mut(&worker)
                    && let WorkerState::Busy { thread, released, .. } = std::mem::replace(&mut entry.state, WorkerState::Idle)
                {
                    self.schedule.finished(&thread, worker, Some(pin && !released));
                }
                self.pump();
            }
            Event::Exited(worker) => self.on_exited(worker),
            Event::Stop(worker) => {
                if let Some(entry) = self.workers.get_mut(&worker) {
                    match &entry.io {
                        Some(io) => stop(io),
                        None => entry.stop_requested = true,
                    }
                }
            }
            Event::ReleaseThread(thread) => self.on_release_thread(&thread),
            Event::CancelGrace { worker, call } => {
                // The worker is still on the call whose caller walked away: its parser ignored the cancel.
                if let Some(entry) = self.workers.get(&worker)
                    && matches!(entry.state, WorkerState::Busy { call: busy, .. } if busy == call)
                    && let Some(io) = &entry.io
                {
                    stop(io);
                }
            }
            Event::Shutdown(closer) => {
                self.closers.extend(closer);
                self.shutdown();
            }
            Event::CloseGrace => {
                // A worker the close's `BYE` did not end: stuck in synchronous code, or its office hosts still quitting.
                for io in self.workers.values().filter_map(|w| w.io.as_ref()) {
                    io.kill.kill();
                }
            }
        }
    }

    async fn next_retirement(workers: &mut BTreeMap<u32, Worker>) -> u32 {
        std::future::poll_fn(|cx| {
            for (&worker, entry) in workers.iter_mut() {
                if let Some(timer) = &mut entry.retirement_timer
                    && timer.as_mut().poll(cx).is_ready()
                {
                    return Poll::Ready(worker);
                }
            }
            Poll::Pending
        })
        .await
    }

    /// Refresh eligibility after dispatch and pin changes. A pin reported by an overlapping call
    /// can move to another worker, making its previous holder eligible while still idle.
    fn sync_retirement_timers(&mut self) {
        for (&worker, entry) in &mut self.workers {
            if entry.retiring {
                continue;
            }
            if !self.shutting_down && matches!(entry.state, WorkerState::Idle) && entry.io.is_some() && !self.schedule.pins_worker(worker) {
                entry.retirement_timer.get_or_insert_with(|| Box::pin(mixdog_rt::time::sleep(RETIRE_IDLE)));
            } else {
                entry.retirement_timer = None;
            }
        }
    }

    fn retirement_due(&mut self, worker: u32) {
        let Some(entry) = self.workers.get_mut(&worker) else { return };
        if entry.retirement_timer.take().is_none() {
            return;
        }
        let Some(io) = &entry.io else { return };
        if entry.retiring {
            // Only the process owner signals and reaps. Exited, not the timer, frees the slot.
            io.kill.kill();
            return;
        }
        entry.retiring = true;
        let _ = io.writer.send(frame::bye());
        entry.retirement_timer = Some(Box::pin(mixdog_rt::time::sleep(CLOSE_GRACE)));
        self.publish();
    }

    fn on_dropped(&mut self, call: u32) {
        if self.schedule.remove_queued(call).is_some() {
            return;
        }
        // Running: ask the worker to stop. Its slot stays occupied until it answers or exits, and for
        // at most `CANCEL_GRACE`: a parser that never looks at the cancel (a PDF read in synchronous
        // code) is ended with its process group, so no abandoned call keeps a worker and its CPU.
        if let Some(&worker) = self.running.get(&call)
            && let Some(io) = self.workers.get(&worker).and_then(|w| w.io.as_ref())
        {
            let _ = io.writer.send(frame::cancel(call));
            let events = self.events.clone();
            let grace = (self.grace)();
            drop(mixdog_rt::spawn("exthost.cancel-grace", TaskClass::Work, async move {
                grace.await;
                let _ = events.send(Event::CancelGrace { worker, call });
            }));
        }
    }

    fn on_spawned(&mut self, worker: u32, result: Result<process::Proc, String>) {
        match result {
            Ok(proc) => {
                let io = process::start_worker(worker, proc, self.events.clone(), self.browser.clone(), self.exits.clone());
                if self.shutting_down {
                    io.kill.kill();
                }
                if let Some(entry) = self.workers.get_mut(&worker) {
                    if entry.stop_requested {
                        stop(&io);
                    }
                    entry.io = Some(io);
                }
            }
            Err(reason) => {
                tracing::warn!(worker, %reason, "extension worker failed to start");
                self.workers.remove(&worker);
                self.spawn_failed = true;
                if self.workers.is_empty() {
                    for queued in self.schedule.drain() {
                        fail(&queued, ExtError::Unavailable { reason: reason.clone() });
                    }
                }
            }
        }
        self.publish();
    }

    fn on_exited(&mut self, worker: u32) {
        if let Some(entry) = self.workers.remove(&worker) {
            if let WorkerState::Busy { call, thread, .. } = entry.state {
                self.running.remove(&call);
                self.schedule.finished(&thread, worker, None);
            }
            self.schedule.worker_gone(worker);
        }
        self.pump();
    }

    fn on_release_thread(&mut self, thread: &ThreadId) {
        let mut target = self.schedule.release_thread(thread);
        let had_pin = target.is_some();
        let mut notified = false;
        for (&worker, entry) in &mut self.workers {
            if let WorkerState::Busy { thread: busy, released, .. } = &mut entry.state
                && busy == thread
            {
                *released = true;
                if let Some(io) = &entry.io {
                    let _ = io.writer.send(frame::release(thread.as_str()));
                    notified = true;
                }
                if target == Some(worker) {
                    target = None;
                }
            }
        }
        if let Some(worker) = target
            && let Some(io) = self.workers.get(&worker).and_then(|entry| entry.io.as_ref())
        {
            let _ = io.writer.send(frame::release(thread.as_str()));
            notified = true;
        }
        if had_pin || notified {
            self.pump();
        }
    }

    fn shutdown(&mut self) {
        self.shutting_down = true;
        for queued in self.schedule.drain() {
            fail(&queued, closing());
        }
        // BYE lets an office session host quit the application DCOM started for it (`com-adapter.mjs` installExitHook).
        let mut asked = false;
        for entry in self.workers.values_mut() {
            entry.retirement_timer = None;
            if let Some(io) = &entry.io {
                let _ = io.writer.send(frame::bye());
                asked = true;
            }
        }
        if asked {
            let events = self.events.clone();
            drop(mixdog_rt::spawn("exthost.close-grace", TaskClass::Work, async move {
                mixdog_rt::time::sleep(CLOSE_GRACE).await;
                let _ = events.send(Event::CloseGrace);
            }));
        }
        self.publish();
    }

    /// Starts every call that has a free worker, starts workers for the rest, and publishes the
    /// pool's status.
    fn pump(&mut self) {
        loop {
            let ready: Vec<u32> =
                self.workers.iter().filter(|(_, w)| matches!(w.state, WorkerState::Idle) && w.io.is_some() && !w.retiring).map(|(id, _)| *id).collect();
            let Some(assignment) = self.schedule.next(&ready) else { break };
            self.start_call(assignment.worker, assignment.thread, assignment.id, assignment.item);
        }
        self.grow();
        self.sync_retirement_timers();
        self.publish();
    }

    fn start_call(&mut self, worker: u32, thread: ThreadId, id: u32, queued: Queued) {
        let Some(entry) = self.workers.get_mut(&worker) else { return };
        let Some(io) = &entry.io else { return };
        let paths: Vec<String> = queued.call.paths.iter().map(|p| p.as_path().to_string_lossy().into_owned()).collect();
        // The slot is set before the call is written, so no frame of the call can find it empty.
        io.slot.set(id, queued.out.clone());
        let _ = queued.route.set(io.writer.clone());
        let _ = io.writer.send(frame::call(id, &queued.call.method, &queued.call.params, &paths, thread.as_str()));
        self.seq += 1;
        entry.state = WorkerState::Busy { call: id, thread, since_seq: self.seq, released: false };
        self.running.insert(id, worker);
    }

    /// Starts workers for queued calls that no live worker will take, up to W.
    fn grow(&mut self) {
        if self.shutting_down || self.spawn_failed {
            return;
        }
        let starting = self.workers.values().filter(|w| matches!(w.state, WorkerState::Starting)).count();
        let wanted = self.schedule.demand().saturating_sub(starting);
        let room = self.config.workers.saturating_sub(self.workers.len());
        for _ in 0..wanted.min(room) {
            self.spawn_worker();
        }
    }

    fn spawn_worker(&mut self) {
        let worker = self.next_worker;
        self.next_worker += 1;
        self.workers.insert(worker, Worker { state: WorkerState::Starting, io: None, stop_requested: false, retirement_timer: None, retiring: false });
        let program = self.config.program.clone();
        let args = self.config.args.clone();
        let rt = self.rt.clone();
        let events = self.events.clone();
        let submitted =
            self.config.spawn_io.submit(&CancellationToken::new(), move |_lane| process::spawn_command(&program, &args, &[], &rt).map_err(|e| e.to_string()));
        mixdog_rt::spawn("exthost.spawn", TaskClass::Work, async move {
            let result = match submitted {
                Ok(job) => job.await.map_err(|e| e.to_string()).and_then(|r| r),
                Err(full) => Err(full.to_string()),
            };
            let _ = events.send(Event::Spawned { worker, result });
        });
    }

    fn publish(&self) {
        let statuses = self
            .workers
            .iter()
            .filter(|(_, w)| w.io.is_some() && !matches!(w.state, WorkerState::Starting))
            .map(|(id, w)| ExtWorkerStatus {
                id: ExtWorkerId(*id),
                state: match &w.state {
                    WorkerState::Busy { call, since_seq, .. } => ExtWorkerState::Busy { call: u64::from(*call), since_seq: *since_seq },
                    _ => ExtWorkerState::Idle,
                },
            })
            .collect();
        self.status.store(Arc::new(statuses));
    }
}

/// Ends the worker's job or group; its exit reads as `Stopped`.
fn stop(io: &WorkerIo) {
    io.stopped.store(true, Ordering::Release);
    io.kill.kill();
}

fn closing() -> ExtError {
    ExtError::Unavailable { reason: "extension host is closing".to_owned() }
}

fn fail(queued: &Queued, error: ExtError) {
    let _ = queued.out.frames.send(ExtFrame::Done(Err(error)));
}

#[cfg(test)]
pub(crate) mod tests {

    use super::*;

    /// A scripted binary of this package (`src/bin`). Cargo names it to integration tests only, so a unit test finds it
    /// next to its own test binary, where it is built with the feature `test-support` the tests run with.
    pub(crate) fn fake_binary(name: &str) -> PathBuf {
        let exe = std::env::current_exe().expect("the test binary's path");
        let dir = exe.parent().and_then(std::path::Path::parent).expect("the target directory");
        dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }

    /// Drives a dispatcher by hand so the order of events is the test's, not the scheduler's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_that_arrives_while_the_worker_is_spawning_is_applied_when_it_exists() {
        let spawn_io = mixdog_rt::testing::tokens().spawn_io;
        let render_browser = RenderBrowserConfig { command: None, profile_root: std::env::temp_dir().join("mixdog-exthost-unit"), no_sandbox: false };
        let config = ExtHostConfig {
            program: fake_binary("ext_fake_worker"),
            args: Vec::new(),
            workers: 1,
            pending_cap: 4,
            spawn_io,
            render_browser: render_browser.clone(),
        };
        let (events, mut inbox) = mpsc::unbounded_channel();
        let status = Arc::new(ArcSwap::from_pointee(Vec::new()));
        let exits = ChildExits::watch().unwrap();
        let browser = browser::start(render_browser, spawn_io, Handle::current(), Arc::new(AtomicU64::new(0)), exits.clone());
        let mut dispatcher = Dispatcher::new(config, Handle::current(), events, browser, status.clone(), exits, timer_grace());

        dispatcher.spawn_worker();
        // The stop is handled before the spawn's completion is: no process exists yet.
        dispatcher.on(Event::Stop(0));
        assert!(dispatcher.workers[&0].io.is_none());

        async {
            loop {
                let event = inbox.recv().await.expect("dispatcher events");
                let exited = matches!(event, Event::Exited(0));
                let ready = matches!(event, Event::Ready(0));
                dispatcher.on(event);
                if ready {
                    assert!(status.load().is_empty(), "a stopped worker never serves");
                }
                if let Some(io) = dispatcher.workers.get(&0).and_then(|w| w.io.as_ref()) {
                    assert!(io.stopped.load(Ordering::Acquire), "the stop was applied once the process existed");
                }
                if exited {
                    break;
                }
            }
        }
        .await;
        assert!(dispatcher.workers.is_empty());
        assert!(status.load().is_empty());
    }

    #[tokio::test]
    async fn a_worker_that_ignores_idle_bye_is_reaped_and_replaced() {
        use std::time::Duration;

        let spawn_io = mixdog_rt::testing::tokens().spawn_io;
        let render_browser = RenderBrowserConfig {
            command: None,
            profile_root: std::env::temp_dir(), // No call leases a browser.
            no_sandbox: false,
        };
        let config = ExtHostConfig {
            program: fake_binary("ext_fake_worker"),
            args: vec!["ignore-idle-bye".into()],
            workers: 1,
            pending_cap: 4,
            spawn_io,
            render_browser: render_browser.clone(),
        };
        let (events, mut inbox) = mpsc::unbounded_channel();
        let status = Arc::new(ArcSwap::from_pointee(Vec::new()));
        let exits = ChildExits::watch().unwrap();
        let browser = browser::start(render_browser, spawn_io, Handle::current(), Arc::default(), exits.clone());
        let mut dispatcher = Dispatcher::new(config, Handle::current(), events, browser, status, exits, timer_grace());
        let watchdog = Duration::from_secs(30);
        dispatcher.spawn_worker();

        let result = async {
            mixdog_rt::time::timeout(watchdog, async {
                loop {
                    let event = inbox.recv().await.expect("dispatcher events");
                    let ready = matches!(event, Event::Ready(0));
                    dispatcher.on(event);
                    if ready {
                        break;
                    }
                }
            })
            .await
            .map_err(|_| "the first worker never became ready")?;

            // Drive only retirement deadlines by hand. All child I/O uses a real-time watchdog.
            dispatcher.retirement_due(0);
            let (frames, mut reply) = mpsc::unbounded_channel();
            dispatcher.on(Event::Enqueue {
                id: 1,
                queued: Queued {
                    call: ExtCall { thread: ThreadId::from("waiting"), method: "sleep".into(), params: serde_json::json!({"ms": 0}), paths: Vec::new() },
                    out: Arc::new(CallOut { frames, outstanding: Arc::default() }),
                    route: Arc::default(),
                },
            });

            dispatcher.retirement_due(0);
            // Do not handle any process events yet. Even if the owner has already killed and
            // reaped the child, the dispatcher must reserve its sole slot until it handles Exited.
            if dispatcher.workers.len() != 1 || !dispatcher.workers.get(&0).is_some_and(|worker| worker.retiring) || !dispatcher.schedule.has_queued() {
                return Err("grace expiry made the retiring worker's slot available before Exited");
            }
            mixdog_rt::time::timeout(watchdog, async {
                let mut reaped = false;
                loop {
                    tokio::select! {
                        event = inbox.recv() => {
                            let event = event.expect("dispatcher events");
                            reaped |= matches!(event, Event::Exited(0));
                            dispatcher.on(event);
                        }
                        frame = reply.recv() => return match frame {
                            Some(ExtFrame::Done(Ok(_))) if reaped => Ok(()),
                            _ => Err("the queued call did not succeed after the original worker was reaped"),
                        },
                    }
                }
            })
            .await
            .map_err(|_| "the worker slot was not reusable")?
        }
        .await;

        // The replacement uses the same fake; force test teardown without another grace wait.
        let _ = dispatcher.events.send(Event::Shutdown(None));
        let _ = dispatcher.events.send(Event::CloseGrace);
        mixdog_rt::time::timeout(watchdog, dispatcher.run(inbox)).await.expect("dispatcher teardown");
        result.expect("idle retirement releases the slot");
    }

    #[tokio::test]
    async fn unloading_a_pinned_thread_arms_retirement_and_exits_the_worker() {
        use std::time::Duration;

        let spawn_io = mixdog_rt::testing::tokens().spawn_io;
        let render_browser = RenderBrowserConfig { command: None, profile_root: std::env::temp_dir(), no_sandbox: false };
        let config = ExtHostConfig {
            program: fake_binary("ext_fake_worker"),
            args: Vec::new(),
            workers: 1,
            pending_cap: 4,
            spawn_io,
            render_browser: render_browser.clone(),
        };
        let (events, mut inbox) = mpsc::unbounded_channel();
        let status = Arc::new(ArcSwap::from_pointee(Vec::new()));
        let exits = ChildExits::watch().unwrap();
        let browser = browser::start(render_browser, spawn_io, Handle::current(), Arc::default(), exits.clone());
        let mut dispatcher = Dispatcher::new(config, Handle::current(), events, browser, status, exits, timer_grace());
        let watchdog = Duration::from_secs(30);
        let thread = ThreadId::from("pinned-thread");

        let (frames, mut reply) = mpsc::unbounded_channel();
        dispatcher.on(Event::Enqueue {
            id: 1,
            queued: Queued {
                call: ExtCall { thread: thread.clone(), method: "whoami".into(), params: serde_json::json!({"pin": true}), paths: Vec::new() },
                out: Arc::new(CallOut { frames, outstanding: Arc::default() }),
                route: Arc::default(),
            },
        });

        mixdog_rt::time::timeout(watchdog, async {
            let mut finished = false;
            let mut answered = false;
            while !(finished && answered) {
                tokio::select! {
                    event = inbox.recv() => {
                        let event = event.expect("dispatcher events");
                        finished |= matches!(event, Event::Finished { worker: 0, call: 1, pin: true });
                        dispatcher.on(event);
                    }
                    frame = reply.recv(), if !answered => {
                        assert!(matches!(frame, Some(ExtFrame::Done(Ok(_)))));
                        answered = true;
                    }
                }
            }
        })
        .await
        .expect("pinned call completes");

        assert!(dispatcher.schedule.pins_worker(0), "the worker is pinned after a pinned call");
        assert!(dispatcher.workers[&0].retirement_timer.is_none(), "a pinned worker does not arm idle retirement");

        dispatcher.on(Event::ReleaseThread(thread));

        assert!(!dispatcher.schedule.pins_worker(0), "releasing the thread clears its pin");
        assert!(dispatcher.workers[&0].retirement_timer.is_some(), "releasing the pin arms the existing idle retirement timer");

        dispatcher.retirement_due(0);
        assert!(dispatcher.workers[&0].retiring, "idle retirement tells the worker to exit with BYE");

        mixdog_rt::time::timeout(watchdog, async {
            loop {
                let event = inbox.recv().await.expect("dispatcher events");
                let exited = matches!(event, Event::Exited(0));
                dispatcher.on(event);
                if exited {
                    break;
                }
            }
        })
        .await
        .expect("the worker exits on BYE");

        assert!(dispatcher.workers.is_empty(), "the retired worker left the pool");
        let _ = dispatcher.events.send(Event::Shutdown(None));
        mixdog_rt::time::timeout(watchdog, dispatcher.run(inbox)).await.expect("dispatcher teardown");
    }
}
