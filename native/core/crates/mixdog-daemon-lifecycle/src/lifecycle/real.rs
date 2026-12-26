use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::mpsc;

use bytes::Bytes;
use mixdog_app_protocol::v2::host::CoreDrainParams;
use mixdog_app_protocol::v2::host::DrainRunning;
use mixdog_app_server_transport::ConnectionHub;
use mixdog_core_api::StatePublisher;
use mixdog_core_api::state::SectionChange;
use mixdog_exthost::ExtHostPool;
use mixdog_protocol::SectionName;

use super::DiscoveryPhase;
use super::DiscoveryState;
use super::DrainNotice;
use super::Running;
use super::ports::CorePort;
use super::ports::Exiter;
use super::ports::ManagedDrain;
use super::ports::Publication;
use crate::discovery;
use crate::discovery::CoreState;
use crate::discovery::Discovery;

/// A blocking step the composition supplies: the session actors' final barriers, or closing the
/// data handles (store logs, the data-dir handle).
pub type Hook = Arc<dyn Fn() + Send + Sync>;

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Aborts one unit of registered work, for the reason its registrant gives a stop of the core.
type AbortWork = Box<dyn Fn() + Send + Sync>;

/// The aborts of registered work, by activity id. A registrant calls
/// [`CancelRegistry::track`] with its guard's id and what aborts its work; the entry goes
/// when the returned [`Tracked`] drops. One activity can hold several (a busy session's turn and
/// the manual compaction that runs beside it): each leaves on its own.
///
/// An abort can run between `begin_activity` and `track`: it lists the activity but finds no
/// work, and a second abort is refused once the first one started. So the first abort marks the
/// registry, and a `track` that comes after the mark aborts its work at once.
#[derive(Default)]
pub struct CancelRegistry {
    state: Mutex<Works>,
}

#[derive(Default)]
struct Works {
    by_activity: HashMap<u64, Vec<(u64, AbortWork)>>,
    next_key: u64,
    aborting: bool,
}

impl CancelRegistry {
    pub fn track(self: &Arc<Self>, activity_id: u64, abort: AbortWork) -> Tracked {
        let mut state = locked(&self.state);
        if state.aborting {
            abort();
        }
        state.next_key += 1;
        let key = state.next_key;
        state.by_activity.entry(activity_id).or_default().push((key, abort));
        drop(state);
        Tracked { registry: Arc::clone(self), activity_id, key }
    }

    /// A confirmed stop cancels the running work: the core ends with it.
    pub fn is_aborting(&self) -> bool {
        locked(&self.state).aborting
    }

    fn cancel(&self, running: &[Running]) {
        let mut state = locked(&self.state);
        state.aborting = true;
        for work in running {
            for (_, abort) in state.by_activity.get(&work.id).into_iter().flatten() {
                abort();
            }
        }
    }
}

pub struct Tracked {
    registry: Arc<CancelRegistry>,
    activity_id: u64,
    key: u64,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        let mut state = locked(&self.registry.state);
        if let Some(works) = state.by_activity.get_mut(&self.activity_id) {
            works.retain(|(key, _)| *key != self.key);
            if works.is_empty() {
                state.by_activity.remove(&self.activity_id);
            }
        }
    }
}

/// What the core port acts on.
pub struct CoreWiring {
    /// The app-feed section publisher (`SectionFeedState`).
    pub state: Arc<dyn StatePublisher>,
    pub connections: Arc<ConnectionHub>,
    pub ext_host: Arc<ExtHostPool>,
    /// The core's runtime, to await the extension host's close from the release thread.
    pub runtime: tokio::runtime::Handle,
    pub cancel: Arc<CancelRegistry>,
    /// A confirmed stop: no session starts work from here on (`SessionDirectory::stop_starts`).
    pub stop_starts: Hook,
    /// Ends the new-task attempts in flight at a stop request (`SessionDirectory::cut_new_tasks`).
    pub cut_new_tasks: Hook,
    /// Starts them again once the drain of the stop request that cut them is cancelled (`SessionDirectory::reopen_new_tasks`).
    pub reopen_new_tasks: Hook,
    pub final_barriers: Hook,
    /// The user's `release{pid}` decision on an undecidable prior owner (the verdict gate).
    pub release_decision: Arc<dyn Fn(u32) + Send + Sync>,
    /// The core's stop steps (`ComposedCore::run_stop_steps`, wired in `serving.rs`). Product limit: the stopped core still holds `state/core.sqlite` and
    /// `index/store.sqlite` open in this process (the parts holding them outlive the stop and the runtime); only the process exit that ends the
    /// release (`ProcessExiter::exit`) closes them.
    pub close_data_handles: Arc<dyn Fn(&ManagedDrain) + Send + Sync>,
    /// The release's Node-text reason (`CorePort::release_started`), kept for the stop steps.
    pub release_started: Arc<dyn Fn(&str) + Send + Sync>,
    /// Writes out the queued daemon-log lines (`DaemonLog::flush`), right before the process ends.
    pub flush_log: Hook,
    /// Sends the `core/drain` notification to every connected client. It is a notification, not
    /// a section, and `StatePublisher` carries sections only, so the composition supplies the
    /// app-feed sender.
    pub drain_feed: Arc<dyn Fn(CoreDrainParams) + Send + Sync>,
}

/// [`CorePort`] over the running core.
pub struct RuntimeCore {
    wiring: CoreWiring,
}

impl RuntimeCore {
    pub fn new(wiring: CoreWiring) -> Self {
        Self { wiring }
    }

    fn publish(&self, section: SectionName, value: &serde_json::Value) {
        match serde_json::to_vec(value) {
            Ok(bytes) => self.wiring.state.publish(section, None, SectionChange::Set(Bytes::from(bytes))),
            Err(error) => tracing::error!(%error, "a lifecycle section was not encoded"),
        }
    }
}

impl CorePort for RuntimeCore {
    /// The `core` section as `CoreState::Draining{reason}` (`protocol.md:298`,
    /// `mixdog-app-protocol/src/v1.rs:98`); the drain's id, running list and token go out as the
    /// separate `core/drain` notification (`lifecycle-remote.md:288`).
    fn drain_notice(&self, notice: &DrainNotice) {
        self.publish(SectionName::Core, &serde_json::json!({ "state": "draining", "reason": notice.reason }));
        (self.wiring.drain_feed)(CoreDrainParams {
            drain_id: notice.drain_id.clone(),
            running: notice
                .running
                .iter()
                .map(|work| DrainRunning { thread_id: work.thread_id.clone(), turn_id: work.turn_id.clone(), kind: work.kind, title: work.title.clone() })
                .collect(),
            confirm_token: notice.confirm_token.clone(),
        });
    }

    /// The `core` section as `CoreState::Serving` (`mixdog-app-protocol/src/v1.rs`).
    fn serving(&self) {
        self.publish(SectionName::Core, &serde_json::json!({ "state": "serving" }));
    }

    fn health(&self, stalled_ms: u64) {
        self.publish(SectionName::CoreHealth, &serde_json::json!({ "stalledMs": stalled_ms }));
    }

    fn cancel_running(&self, running: &[Running]) {
        // First, and for every session: one between two pieces of work has nothing registered to cancel.
        (self.wiring.stop_starts)();
        self.wiring.cancel.cancel(running);
    }

    fn cut_new_tasks(&self) {
        (self.wiring.cut_new_tasks)();
    }

    fn reopen_new_tasks(&self) {
        (self.wiring.reopen_new_tasks)();
    }

    fn release_decision(&self, pid: u32) {
        (self.wiring.release_decision)(pid);
    }

    fn release_started(&self, reason: &str) {
        (self.wiring.release_started)(reason);
    }

    fn final_barriers(&self) {
        (self.wiring.final_barriers)();
    }

    fn close_connections(&self) {
        self.wiring.connections.close_all();
    }

    fn close_ext_host(&self) {
        self.wiring.runtime.block_on(self.wiring.ext_host.close());
    }

    fn close_data_handles(&self, drain: &ManagedDrain) {
        (self.wiring.close_data_handles)(drain);
    }

    fn flush_log(&self) {
        (self.wiring.flush_log)();
    }
}

enum Job {
    Publish(Box<Discovery>),
    /// The index rebuild moved: the last document is written again with the progress as it is when this one is handled.
    Refresh,
    /// Everything queued before it has been written; `withdraw` removes the file as well.
    Barrier {
        withdraw: bool,
        done: mpsc::Sender<()>,
    },
    #[cfg(test)]
    Recheck(mpsc::Sender<Result<(), &'static str>>),
}

type WriteDocument = Box<dyn Fn(&Path, &Discovery) -> std::io::Result<()> + Send>;

/// What a publication that still fails after the replace's retries does. Boot-path states (`booting`, `blocked`, `migrating`,
/// `serving`) are fatal as Node's initial publication is (`daemon.mjs`: the awaited `publishDaemonDiscovery` rejects into
/// `main().catch`, which shuts down with code 2): a daemon whose discovery file never names it is one no client can reach.
/// A `draining` state is logged only, as Node logs a failed later republish.
pub type OnFatal = Box<dyn Fn(&std::io::Error) + Send>;

/// [`Publication`] over `<runtime root>/daemon.json`: the lifecycle contributes the phase, the
/// blocked record and the drain id; the rest of the document is the template.
///
/// `publish` is called inline from `Lifecycle::apply`, which can run on a runtime worker, and the
/// write syncs to disk. So the document is built on the caller and written by one
/// `mixdog-discovery` thread, in the order published: the last state wins.
pub struct DiscoveryPublication {
    base: Discovery,
    /// The RPC port, published only while serving.
    rpc: Mutex<Option<discovery::Port>>,
    /// The ssh listener's port, published with `rpc` and only while serving.
    ssh_rpc: Mutex<Option<discovery::Port>>,
    /// The core runs its models through the desktop's model proxy; the serving document then advertises it.
    model_proxy: std::sync::atomic::AtomicBool,
    jobs: Arc<Mutex<mpsc::Sender<Job>>>,
    /// This boot's index rebuild and owed rewrites: their sessions done and total are named by the document while the core
    /// boots, and while work still runs behind a serving core (the owed sensitive rewrites). The writer
    /// thread reads it when it writes, so what is written never goes backwards.
    rebuild: Arc<mixdog_store::sqlite::RebuildProgress>,
}

/// Whether a document is of a core that has not yet begun to serve: only then is a rebuild under way.
fn booting(state: CoreState) -> bool {
    matches!(state, CoreState::Booting | CoreState::Migrating)
}

fn rebuild_of(progress: &mixdog_store::sqlite::RebuildProgress) -> Option<discovery::Rebuild> {
    progress.snapshot().map(|(done, total)| discovery::Rebuild { done, total, failed: progress.failed() })
}

/// What a document of `state` names of the progress: all of it while the core boots; once it serves, work still running
/// behind it (the owed sensitive rewrites) until it ends, and for the rest of the boot any of it that failed (those sessions
/// stay unread until the next start).
fn rebuild_for(state: CoreState, progress: &mixdog_store::sqlite::RebuildProgress) -> Option<discovery::Rebuild> {
    rebuild_of(progress)
        .filter(|rebuild| booting(state) || (state == CoreState::Serving && (rebuild.done + rebuild.failed < rebuild.total || rebuild.failed > 0)))
}

impl DiscoveryPublication {
    /// `base` carries the pid, endpoints and the core section with its control port; its
    /// `state`, `blocked`, `drain` and `rpc` are replaced on every publish.
    pub fn new(root: PathBuf, base: Discovery, on_fatal: OnFatal) -> Self {
        let owned = Arc::new(discovery::OwnedDiscovery::start(root.clone()));
        let kept = owned.clone();
        let write: WriteDocument = Box::new(move |_root, document| kept.publish(document));
        Self::spawn(root, base, write, Some(owned), on_fatal)
    }

    #[cfg(test)]
    fn with_writer(root: PathBuf, base: Discovery, write: WriteDocument, on_fatal: OnFatal) -> Self {
        Self::spawn(root, base, write, None, on_fatal)
    }

    fn spawn(root: PathBuf, base: Discovery, write: WriteDocument, owned: Option<Arc<discovery::OwnedDiscovery>>, on_fatal: OnFatal) -> Self {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let jobs = Arc::new(Mutex::new(jobs));
        let instance_id = base.core.instance_id.clone();
        let rebuild = Arc::new(mixdog_store::sqlite::RebuildProgress::default());
        // One wake-up is queued at a time, whatever the number of sessions that finish before it is handled. The reporter holds no
        // strong reference to the queue: a boot that is dropped ends the writer thread.
        let wake = Arc::new(std::sync::atomic::AtomicBool::new(false));
        rebuild.on_change(Box::new({
            let (jobs, wake) = (Arc::downgrade(&jobs), wake.clone());
            move || {
                if wake.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                if let Some(jobs) = jobs.upgrade() {
                    let _ = locked(&jobs).send(Job::Refresh);
                }
            }
        }));
        let (reporter, reporter_handle) = (rebuild.clone(), rebuild);
        std::thread::Builder::new()
            .name("mixdog-discovery".into())
            .spawn(move || {
                let mut last: Option<Box<Discovery>> = None;
                let put = |document: &mut Discovery| {
                    if let Err(error) = write(&root, document) {
                        tracing::error!(%error, "discovery was not published");
                        if document.core.state != CoreState::Draining {
                            on_fatal(&error);
                        }
                    }
                };
                for job in inbox {
                    match job {
                        Job::Publish(mut document) => {
                            document.core.rebuild = rebuild_for(document.core.state, &reporter);
                            put(&mut document);
                            last = Some(document);
                        }
                        Job::Refresh => {
                            wake.store(false, std::sync::atomic::Ordering::SeqCst);
                            if let Some(document) = last.as_mut().filter(|document| booting(document.core.state) || document.core.state == CoreState::Serving) {
                                let now = rebuild_for(document.core.state, &reporter);
                                if document.core.rebuild != now {
                                    document.core.rebuild = now;
                                    put(document);
                                }
                            }
                        }
                        Job::Barrier { withdraw, done } => {
                            if withdraw {
                                let withdrawn = match &owned {
                                    Some(owned) => owned.release(&instance_id),
                                    None => discovery::withdraw(&root, &instance_id),
                                };
                                if let Err(error) = withdrawn {
                                    tracing::error!(%error, "discovery was not withdrawn");
                                }
                            }
                            let _ = done.send(());
                        }
                        #[cfg(test)]
                        Job::Recheck(done) => {
                            let result = match &owned {
                                Some(owned) => owned.await_recheck(),
                                None => Ok(()),
                            };
                            let _ = done.send(result);
                        }
                    }
                }
            })
            .expect("the OS refused a discovery thread");
        Self { base, rpc: Mutex::new(None), ssh_rpc: Mutex::new(None), model_proxy: std::sync::atomic::AtomicBool::new(false), jobs, rebuild: reporter_handle }
    }

    /// This boot's rebuild reporter: the store open that rebuilds the index advances it, and the document names it.
    pub fn rebuild_progress(&self) -> Arc<mixdog_store::sqlite::RebuildProgress> {
        self.rebuild.clone()
    }

    /// Marks the core as running its models through the model proxy: the next `serving` publish carries
    /// `endpoints.modelProxy`. The proxy rides the RPC listener (a PC's connection declares `capabilities.modelProxy`
    /// there, DS §12.4), so that listener is the endpoint.
    pub fn set_model_proxy(&self, on: bool) {
        self.model_proxy.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Records the bound RPC listener; the next `serving` publish names it.
    pub fn set_rpc_port(&self, port: u16) {
        *locked(&self.rpc) = Some(discovery::Port { port });
    }

    /// Records the bound ssh listener; the next `serving` publish names it as `core.sshRpc`, beside `core.rpc`. Both are set
    /// before the core is set serving (`serving::attach`), so no document carries one without the other.
    pub fn set_ssh_rpc_port(&self, port: u16) {
        *locked(&self.ssh_rpc) = Some(discovery::Port { port });
    }

    /// The bound RPC listener's port, once `set_rpc_port` has recorded it.
    pub fn rpc_port(&self) -> Option<u16> {
        locked(&self.rpc).as_ref().map(|port| port.port)
    }

    /// Blocks until every state published so far is on disk. Never call it from a runtime worker.
    pub fn flush(&self) {
        self.barrier(false);
    }

    #[cfg(test)]
    pub(crate) fn await_recheck(&self) {
        let (done, wait) = mpsc::channel();
        locked(&self.jobs).send(Job::Recheck(done)).expect("discovery thread is running");
        wait.recv_timeout(std::time::Duration::from_secs(15))
            .expect("discovery thread ended before recheck completed")
            .expect("discovery watcher recheck failed");
    }

    fn barrier(&self, withdraw: bool) {
        let (done, wait) = mpsc::channel();
        if locked(&self.jobs).send(Job::Barrier { withdraw, done }).is_ok() {
            let _ = wait.recv();
        }
    }
}

impl Publication for DiscoveryPublication {
    fn publish(&self, state: &DiscoveryState) {
        let mut document = self.base.clone();
        document.core.state = match state.phase {
            DiscoveryPhase::Booting => CoreState::Booting,
            DiscoveryPhase::Blocked => CoreState::Blocked,
            DiscoveryPhase::Migrating => CoreState::Migrating,
            DiscoveryPhase::Serving => CoreState::Serving,
            DiscoveryPhase::Draining => CoreState::Draining,
        };
        document.core.blocked = state.blocked.as_ref().and_then(|blocked| serde_json::to_value(blocked).ok());
        document.core.drain = state.drain_id.as_ref().map(|id| serde_json::json!({ "drainId": id }));
        document.core.rpc = match state.phase {
            DiscoveryPhase::Serving => locked(&self.rpc).clone(),
            _ => None,
        };
        document.core.ssh_rpc = match state.phase {
            DiscoveryPhase::Serving => locked(&self.ssh_rpc).clone(),
            _ => None,
        };
        document.endpoints.model_proxy = document
            .core
            .rpc
            .as_ref()
            .filter(|_| self.model_proxy.load(std::sync::atomic::Ordering::SeqCst))
            .map(|rpc| discovery::SessionEndpoint { port: rpc.port, token: self.base.endpoints.session.token.clone() });
        // Sent under the sender's lock, so concurrent publishes keep the order `apply` decided. The rebuild's progress is added
        // where the document is written.
        let _ = locked(&self.jobs).send(Job::Publish(Box::new(document)));
    }

    /// Runs on the release thread, after every queued state.
    fn withdraw(&self) {
        self.barrier(true);
    }
}

/// [`Exiter`] that ends the process once the release has finished.
pub struct ProcessExiter;

impl Exiter for ProcessExiter {
    #[allow(clippy::disallowed_methods, reason = "this is the one place the core ends its process")]
    fn exit(&self, code: i32) {
        crate::crash_record::record_exit(code);
        std::process::exit(code);
    }
}

#[cfg(test)]
mod model_proxy_tests {
    use super::*;

    #[test]
    fn serving_advertises_the_model_proxy_only_for_a_core_that_runs_through_it() {
        let state = DiscoveryState { phase: DiscoveryPhase::Serving, blocked: None, drain_id: None };
        let read =
            |root: &Path| -> serde_json::Value { serde_json::from_slice(&mixdog_fsio::read(&mixdog_fsio::Unlaned, discovery::path(root)).unwrap()).unwrap() };
        let template = || Discovery {
            pid: 1,
            endpoints: discovery::Endpoints { session: discovery::SessionEndpoint { port: 4001, token: "tok".into() }, model_proxy: None },
            core: discovery::CoreSection {
                version: "1.5.0".into(),
                build: "b".into(),
                instance_id: "inst".into(),
                process_start_time: "1".into(),
                state: discovery::CoreState::Booting,
                blocked: None,
                drain: None,
                rpc: None,
                ssh_rpc: None,
                rebuild: None,
                control: discovery::Port { port: 4001 },
            },
        };
        let own = tempfile::tempdir().unwrap();
        let own_login = DiscoveryPublication::new(own.path().to_path_buf(), template(), Box::new(|_| {}));
        own_login.set_rpc_port(5005);
        own_login.publish(&state);
        own_login.flush();
        assert!(read(own.path())["endpoints"].get("modelProxy").is_none());

        let proxied = tempfile::tempdir().unwrap();
        let publication = DiscoveryPublication::new(proxied.path().to_path_buf(), template(), Box::new(|_| {}));
        publication.set_rpc_port(5005);
        publication.set_model_proxy(true);
        publication.publish(&DiscoveryState { phase: DiscoveryPhase::Booting, blocked: None, drain_id: None });
        publication.flush();
        assert!(read(proxied.path())["endpoints"].get("modelProxy").is_none(), "nothing is advertised before the core serves");
        publication.publish(&state);
        publication.flush();
        assert_eq!(read(proxied.path())["endpoints"]["modelProxy"], serde_json::json!({ "port": 5005, "token": "tok" }));
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "tests read and check the discovery file directly")]
mod discovery_publication_tests {
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::mpsc;

    use super::*;
    use crate::discovery::CoreSection;
    use crate::discovery::Endpoints;
    use crate::discovery::Port;
    use crate::discovery::SessionEndpoint;

    fn template() -> Discovery {
        Discovery {
            pid: 1234,
            endpoints: Endpoints { session: SessionEndpoint { port: 4001, token: "t".into() }, model_proxy: None },
            core: CoreSection {
                version: "1.4.6".into(),
                build: "b6".into(),
                instance_id: "inst".into(),
                process_start_time: "99".into(),
                state: CoreState::Booting,
                blocked: None,
                drain: None,
                rpc: None,
                ssh_rpc: None,
                rebuild: None,
                control: Port { port: 4001 },
            },
        }
    }

    fn read(root: &std::path::Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(discovery::path(root)).unwrap()).unwrap()
    }

    #[test]
    fn discovery_names_the_phase_and_the_rpc_port_only_while_serving() {
        let root = tempfile::tempdir().unwrap();
        let publication = DiscoveryPublication::new(root.path().to_path_buf(), template(), Box::new(|_| {}));
        publication.set_rpc_port(5005);
        let state = |phase, drain_id| DiscoveryState { phase, blocked: None, drain_id };

        publication.publish(&state(DiscoveryPhase::Booting, None));
        publication.flush();
        assert_eq!(read(root.path())["core"]["state"], "booting");
        assert!(read(root.path())["core"].get("rpc").is_none());

        publication.publish(&state(DiscoveryPhase::Serving, None));
        publication.flush();
        assert_eq!(read(root.path())["core"]["state"], "serving");
        assert_eq!(read(root.path())["core"]["rpc"]["port"], 5005);
        assert_eq!(read(root.path())["pid"], 1234);

        publication.publish(&state(DiscoveryPhase::Draining, Some("d1".into())));
        publication.flush();
        let draining = read(root.path());
        assert_eq!(draining["core"]["state"], "draining");
        assert_eq!(draining["core"]["drain"]["drainId"], "d1");
        assert!(draining["core"].get("rpc").is_none(), "rpc goes away while draining");

        publication.publish(&state(DiscoveryPhase::Serving, None));
        publication.flush();
        assert_eq!(read(root.path())["core"]["rpc"]["port"], 5005, "cancelDrain gives rpc back");
        assert!(read(root.path())["core"].get("drain").is_none());

        publication.withdraw();
        assert!(!discovery::path(root.path()).exists());
    }

    #[test]
    fn discovery_names_the_rebuild_while_it_runs_and_not_before_or_once_done() {
        let root = tempfile::tempdir().unwrap();
        let publication = DiscoveryPublication::new(root.path().to_path_buf(), template(), Box::new(|_| {}));
        let progress = publication.rebuild_progress();
        let state = |phase| DiscoveryState { phase, blocked: None, drain_id: None };
        let rebuild = |root: &std::path::Path| read(root)["core"].get("rebuild").cloned();

        publication.publish(&state(DiscoveryPhase::Booting));
        publication.flush();
        assert_eq!(rebuild(root.path()), None, "a start that needs no rebuild names none");

        progress.begin(3);
        publication.flush();
        assert_eq!(rebuild(root.path()), Some(serde_json::json!({ "done": 0, "total": 3 })));
        for done in 1..=3 {
            progress.advance();
            publication.flush();
            assert_eq!(rebuild(root.path()), Some(serde_json::json!({ "done": done, "total": 3 })));
        }

        publication.publish(&state(DiscoveryPhase::Serving));
        publication.flush();
        assert_eq!(rebuild(root.path()), None, "a serving core names no finished work");
        // The owed sensitive rewrites run behind the serving core: their progress is named until they end.
        progress.extend(2);
        publication.flush();
        assert_eq!(rebuild(root.path()), Some(serde_json::json!({ "done": 3, "total": 5 })));
        progress.advance();
        publication.flush();
        assert_eq!(rebuild(root.path()), Some(serde_json::json!({ "done": 4, "total": 5 })));
        progress.advance();
        publication.flush();
        assert_eq!(rebuild(root.path()), None, "work behind the serving core is no longer named once it ends");
        // A session of it that fails is told apart from the done ones, for the rest of the boot.
        progress.extend(1);
        progress.fail();
        publication.flush();
        assert_eq!(rebuild(root.path()), Some(serde_json::json!({ "done": 5, "total": 6, "failed": 1 })));
    }

    /// The progress of a rebuild: done and total.
    type Progress = (u64, u64);

    /// Sessions finish on many threads while the lifecycle publishes: what is written never goes backwards, and ends at the total.
    #[test]
    fn discovery_never_writes_the_rebuild_backwards_under_concurrent_progress_and_publishes() {
        let written: Arc<Mutex<Vec<Option<Progress>>>> = Arc::default();
        let write: WriteDocument = Box::new({
            let written = written.clone();
            move |_root, document| {
                written.lock().unwrap().push(document.core.rebuild.map(|rebuild| (rebuild.done, rebuild.total)));
                Ok(())
            }
        });
        let root = tempfile::tempdir().unwrap();
        let publication = Arc::new(DiscoveryPublication::with_writer(root.path().to_path_buf(), template(), write, Box::new(|_| {})));
        let progress = publication.rebuild_progress();
        publication.publish(&DiscoveryState { phase: DiscoveryPhase::Booting, blocked: None, drain_id: None });
        progress.begin(1000);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..250 {
                        progress.advance();
                    }
                });
            }
            scope.spawn(|| {
                for _ in 0..50 {
                    publication.publish(&DiscoveryState { phase: DiscoveryPhase::Booting, blocked: None, drain_id: None });
                }
            });
        });
        publication.flush();
        let written = written.lock().unwrap();
        let counts: Vec<u64> = written.iter().flatten().map(|(done, _)| *done).collect();
        assert!(counts.windows(2).all(|pair| pair[0] <= pair[1]), "never backwards: {counts:?}");
        assert_eq!(written.last().copied().flatten(), Some((1000, 1000)), "ends at the total");
    }

    #[test]
    fn a_dropped_boot_ends_its_writer_and_its_reporter_cannot_reach_it() {
        let root = tempfile::tempdir().unwrap();
        let publication = DiscoveryPublication::new(root.path().to_path_buf(), template(), Box::new(|_| {}));
        let progress = publication.rebuild_progress();
        drop(publication);
        progress.begin(2);
        progress.advance();
        assert_eq!(progress.snapshot(), Some((1, 2)), "the reporter still counts, and telling a gone publication is a no-op");
    }

    #[test]
    fn withdraw_leaves_a_file_another_core_published() {
        let root = tempfile::tempdir().unwrap();
        let mut other = template();
        other.core.instance_id = "someone-else".into();
        discovery::publish(root.path(), &other).unwrap();
        DiscoveryPublication::new(root.path().to_path_buf(), template(), Box::new(|_| {})).withdraw();
        assert_eq!(read(root.path())["core"]["instanceId"], "someone-else");
    }

    /// A publication whose every write fails with the error the discovery file's reader causes on Windows.
    fn failing_publication(fatal: mpsc::Sender<String>) -> (DiscoveryPublication, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let write: WriteDocument = Box::new(|_root, _document| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)));
        let on_fatal: OnFatal = Box::new(move |error| fatal.send(error.to_string()).unwrap());
        (DiscoveryPublication::with_writer(root.path().to_path_buf(), template(), write, on_fatal), root)
    }

    #[test]
    fn a_boot_state_that_cannot_be_published_is_fatal_and_a_draining_one_is_only_logged() {
        let (fatal, failures) = mpsc::channel();
        let (publication, _root) = failing_publication(fatal);
        let state = |phase| DiscoveryState { phase, blocked: None, drain_id: None };

        publication.publish(&state(DiscoveryPhase::Draining));
        publication.flush();
        assert!(failures.try_recv().is_err(), "a failed draining publication is not fatal");

        publication.publish(&state(DiscoveryPhase::Serving));
        publication.flush();
        assert!(failures.try_recv().is_ok(), "a failed serving publication is fatal");
    }

    #[test]
    fn publishing_never_writes_on_the_calling_thread_and_the_last_state_wins() {
        let caller = std::thread::current().id();
        let written = Arc::new(Mutex::new(Vec::<(std::thread::ThreadId, String)>::new()));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Mutex::new(Some(release_rx));
        let write: WriteDocument = {
            let written = Arc::clone(&written);
            Box::new(move |_root, document| {
                if std::thread::current().id() != caller
                    && let Some(gate) = release_rx.lock().unwrap().take()
                {
                    let _ = gate.recv();
                }
                let phase = serde_json::to_value(document.core.state).unwrap().as_str().unwrap().to_owned();
                written.lock().unwrap().push((std::thread::current().id(), phase));
                Ok(())
            })
        };
        let root = tempfile::tempdir().unwrap();
        let publication = DiscoveryPublication::with_writer(root.path().to_path_buf(), template(), write, Box::new(|_| {}));
        let state = |phase| DiscoveryState { phase, blocked: None, drain_id: None };
        for phase in [DiscoveryPhase::Booting, DiscoveryPhase::Serving, DiscoveryPhase::Draining, DiscoveryPhase::Serving] {
            publication.publish(&state(phase));
        }
        assert!(written.lock().unwrap().len() < 4, "publish returned before the slow writes finished");
        drop(release_tx);
        publication.flush();
        let written = written.lock().unwrap();
        assert!(written.iter().all(|(thread, _)| *thread != std::thread::current().id()));
        let phases: Vec<&str> = written.iter().map(|(_, phase)| phase.as_str()).collect();
        assert_eq!(phases, ["booting", "serving", "draining", "serving"]);
    }

    #[test]
    fn a_deleted_discovery_file_comes_back_until_the_core_withdraws_it() {
        let root = tempfile::tempdir().unwrap();
        let publication = DiscoveryPublication::new(root.path().to_path_buf(), template(), Box::new(|_| {}));
        publication.publish(&DiscoveryState { phase: DiscoveryPhase::Serving, blocked: None, drain_id: None });
        publication.flush();
        let file = discovery::path(root.path());
        std::fs::remove_file(&file).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !file.is_file() {
            assert!(std::time::Instant::now() < deadline, "discovery was not restored");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        publication.withdraw();
        publication.await_recheck();
        assert!(!file.exists());
    }
}
