//! A dedicated server process tree owned by one live ACP session ([`ProcessScope::PerSessionServer`], and short-lived
//! server questions): started in a private temporary unpack folder, kept warm across that session's turns, closed by
//! stdin EOF so it reaps its helpers and unpacked files, and tracked through exit for replacements, sign-out and app stop.
//!
//! [`ProcessScope::PerSessionServer`]: crate::preset::ProcessScope::PerSessionServer

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_protocol::ThreadId;
use mixdog_rt::TaskClass;
use serde_json::Value;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::agents::Agents;
use crate::agents::OpeningId;
use crate::agents::lock;
use crate::connection::Connection;
use crate::connection::Fault;
use crate::connection::TEMP_FOLDER;
use crate::connection::Temp;
use crate::connection::remove_folder;
use crate::files::TextFiles;
use crate::preset::AgentPreset;
use crate::session::AgentSession;
use crate::session::Open;
use crate::session::OwnedSession;
use crate::session::Program;
use crate::session::Wake;
use crate::session::initialize_with;
use crate::session::launch;
use crate::shared::SharedSlot;
use crate::shared::grace;

/// Who owns a dedicated server process tree (`OwnServer` / `OwnHostSlot` / `TrackedStop`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OwnHostOwner {
    /// A long-lived thread session.
    Thread(ThreadId),
    /// A short-lived search, image, or one-shot question session whose back-to-back stops serialize.
    Ephemeral(Option<ThreadId>),
    /// A temporary server started solely to run `logout` during `sign_out`.
    Logout,
}

impl OwnHostOwner {
    pub(crate) fn thread(&self) -> Option<&ThreadId> {
        match self {
            Self::Thread(thread) => Some(thread),
            Self::Ephemeral(thread) => thread.as_ref(),
            Self::Logout => None,
        }
    }

    pub(crate) fn is_ephemeral(&self) -> bool {
        matches!(self, Self::Ephemeral(_))
    }
}

/// A server process stop currently in flight, tracked for app shutdown, sign-out, updates and per-thread replacements.
pub(crate) struct TrackedStop {
    pub(crate) preset: Option<String>,
    pub(crate) owner: Option<OwnHostOwner>,
    pub(crate) done: CancellationToken,
    pub(crate) handle: JoinHandle<()>,
}

/// One slot in `Agents::own_servers`: either reserving a spawn before temp/process creation, or a live server tree.
pub(crate) enum OwnHostSlot {
    Starting { preset: String, owner: OwnHostOwner, stop: CancellationToken, done: CancellationToken },
    Running(Arc<OwnServer>),
}

impl OwnHostSlot {
    pub(crate) fn preset(&self) -> &str {
        match self {
            Self::Starting { preset, .. } => preset,
            Self::Running(host) => &host.preset,
        }
    }

    fn thread(&self) -> Option<&ThreadId> {
        match self {
            Self::Starting { owner, .. } => owner.thread(),
            Self::Running(host) => host.owner.thread(),
        }
    }
}

#[derive(Default)]
struct State {
    /// Holds deferring stdin EOF (such as `sign_out` sending `logout` on a running host).
    holds: usize,
    /// True once `initialize` succeeded and the server can answer protocol requests such as `logout`.
    initialized: bool,
    /// True once the host was asked to close (session ended, open cancelled/failed, or account left).
    close_requested: bool,
    /// True once graceful stop has been spawned and tracked in `Agents::stops`.
    stopping: bool,
}

/// One dedicated server process tree owned by a single ACP session.
pub(crate) struct OwnServer {
    id: u64,
    pub(crate) preset: String,
    owner: OwnHostOwner,
    epoch: u64,
    grace: Option<std::time::Duration>,
    pub(crate) connection: Arc<Connection>,
    agents: Weak<Agents>,
    closing: CancellationToken,
    state: Mutex<State>,
}

impl OwnServer {
    /// Fires as soon as this server is asked to close so its session detaches immediately and cannot be registered.
    pub(crate) fn closing(&self) -> &CancellationToken {
        &self.closing
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing.is_cancelled() || self.connection.exited().is_cancelled()
    }

    /// Requests graceful EOF closure of this server process tree, tracked in [`Agents::stops`].
    /// Idempotent: only the first caller spawns the stop task. If a [`HostHold`] is active (e.g., `sign_out` sending
    /// `logout`), closure is deferred until the last hold drops.
    pub(crate) fn close(self: &Arc<Self>) {
        self.close_inner(false);
    }

    /// Forces graceful EOF closure immediately, even if a hold is active (used by app shutdown).
    pub(crate) fn close_now(self: &Arc<Self>) {
        self.close_inner(true);
    }

    fn close_inner(self: &Arc<Self>, ignore_holds: bool) {
        let should_stop = {
            let mut state = lock(&self.state);
            state.close_requested = true;
            if state.stopping || (!ignore_holds && state.holds > 0) {
                false
            } else {
                state.stopping = true;
                true
            }
        };
        self.closing.cancel();
        if !should_stop {
            return;
        }
        let connection = self.connection.clone();
        let close_grace = self.grace;
        let stop_task = async move {
            if let Some(limit) = close_grace {
                connection.close_gracefully(limit).await;
            } else {
                connection.kill();
                connection.exited().cancelled().await;
            }
        };
        if let Some(agents) = self.agents.upgrade() {
            let mut hosts = lock(&agents.own_servers);
            let done = CancellationToken::new();
            let stop_done = done.clone();
            let handle = if tokio::runtime::Handle::try_current().is_ok() {
                mixdog_rt::spawn("acp.host.stop", TaskClass::Work, async move {
                    let _signal = stop_done.drop_guard();
                    stop_task.await;
                })
            } else {
                self.connection.kill();
                done.cancel();
                hosts.remove(&self.id);
                return;
            };
            agents.track_stop_entry(TrackedStop { preset: Some(self.preset.clone()), owner: Some(self.owner.clone()), done, handle });
            hosts.remove(&self.id);
        } else if tokio::runtime::Handle::try_current().is_ok() {
            drop(mixdog_rt::spawn("acp.host.stop", TaskClass::Work, stop_task));
        } else {
            self.connection.kill();
        }
    }

    /// Marks `initialize` complete so `sign_out` can reuse this running server for `logout`.
    fn mark_initialized(&self) {
        lock(&self.state).initialized = true;
    }

    /// Acquires a temporary hold preventing EOF while `sign_out` asks this server to `logout`.
    pub(crate) fn try_hold(self: &Arc<Self>) -> Option<HostHold> {
        let mut state = lock(&self.state);
        if !state.initialized || state.close_requested || state.stopping || self.connection.exited().is_cancelled() {
            return None;
        }
        state.holds += 1;
        Some(HostHold(self.clone()))
    }

    /// Reports what the server told of itself on its session open, honoring account hand-over epoch.
    pub(crate) async fn first_answered(&self, preset: &AgentPreset, capabilities: &Value, answer: &Value) {
        if let Some(agents) = self.agents.upgrade() {
            agents.server_told(preset, capabilities, answer, self.epoch).await;
        }
    }
}

/// Temporary hold keeping an [`OwnServer`] from closing stdin while `sign_out` runs `logout` on it.
pub(crate) struct HostHold(Arc<OwnServer>);

impl HostHold {
    pub(crate) fn connection(&self) -> &Arc<Connection> {
        &self.0.connection
    }
}

impl Drop for HostHold {
    fn drop(&mut self) {
        let close_now = {
            let mut state = lock(&self.0.state);
            state.holds -= 1;
            state.holds == 0 && state.close_requested && !state.stopping
        };
        if close_now {
            self.0.close();
        }
    }
}

/// RAII guard owning a freshly spawned [`OwnServer`] until transferred into an [`AgentSession`].
/// Dropping an undisarmed guard (open cancelled, failed, or late answer after cancellation) closes the tree via EOF
/// and tracks its exit + temp folder cleanup in [`Agents::stops`].
pub(crate) struct OpeningHost {
    server: Option<Arc<OwnServer>>,
    capabilities: Value,
}

impl OpeningHost {
    pub(crate) fn server(&self) -> &Arc<OwnServer> {
        self.server.as_ref().expect("OpeningHost held until disarmed")
    }

    pub(crate) fn capabilities(&self) -> &Value {
        &self.capabilities
    }

    pub(crate) fn disarm(mut self) -> (Arc<OwnServer>, Value) {
        (self.server.take().expect("OpeningHost held until disarmed"), self.capabilities.clone())
    }
}

impl Drop for OpeningHost {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.close();
        }
    }
}

/// Removes an unfinished `Starting` slot and cancels its `done` token when the start task exits.
struct StartingCleanup {
    agents: Arc<Agents>,
    id: u64,
    done: CancellationToken,
}

impl Drop for StartingCleanup {
    fn drop(&mut self) {
        let mut hosts = lock(&self.agents.own_servers);
        if matches!(hosts.get(&self.id), Some(OwnHostSlot::Starting { .. })) {
            hosts.remove(&self.id);
        }
        drop(hosts);
        self.done.cancel();
    }
}

/// RAII handle for a temporary server started solely to run `logout` during `sign_out`.
/// Registered in `own_servers` as `Starting` before temp/process creation and transitioned to `Running(Arc<OwnServer>)`
/// as soon as the process starts so `Agents::shutdown` closes it immediately even before `sign_out` is polled again.
pub(crate) struct LogoutHost {
    server: Option<Arc<OwnServer>>,
}

impl LogoutHost {
    pub(crate) fn connection(&self) -> &Arc<Connection> {
        &self.server.as_ref().expect("LogoutHost holds server until dropped").connection
    }

    pub(crate) fn closing(&self) -> &CancellationToken {
        self.server.as_ref().expect("LogoutHost holds server until dropped").closing()
    }
}

impl Drop for LogoutHost {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.close();
        }
    }
}

impl Agents {
    /// Starts a temporary server process for `sign_out` (`logout`), tracked in `own_servers` from before temp/process
    /// creation under `shared`'s lock so `Agents::shutdown` can never finish before it starts or exits.
    pub(crate) async fn start_logout_server(self: &Arc<Self>, preset: &AgentPreset, program: &Program, cwd: AbsPath) -> Result<LogoutHost, Fault> {
        let id = self.next_check.fetch_add(1, Ordering::Relaxed);
        let stop = CancellationToken::new();
        let done = CancellationToken::new();
        {
            let _shared = lock(&self.shared);
            if self.stopping.load(Ordering::SeqCst) {
                return Err(Fault::Start("ACP agents are stopping".to_owned()));
            }
            lock(&self.own_servers)
                .insert(id, OwnHostSlot::Starting { preset: preset.id.clone(), owner: OwnHostOwner::Logout, stop: stop.clone(), done: done.clone() });
        }
        let graceful = preset.scope.uses_server_lifecycle();
        let (tell, started) = tokio::sync::oneshot::channel();
        let (agents, preset_owned, program_owned, stop_task, done_task) = (self.clone(), preset.clone(), program.clone(), stop.clone(), done.clone());
        drop(mixdog_rt::spawn("acp.signout.start", TaskClass::Work, async move {
            let _cleanup = StartingCleanup { agents: agents.clone(), id, done: done_task };
            let temp = if graceful {
                match agents.server_temp().await {
                    Ok(folder) => Some(folder),
                    Err(fault) => {
                        let _ = tell.send(Err(fault));
                        return;
                    }
                }
            } else {
                None
            };
            if stop_task.is_cancelled() || tell.is_closed() || agents.stopping.load(Ordering::SeqCst) {
                if let Some(folder) = temp {
                    remove_folder(agents.parts.files.as_ref(), folder, TEMP_FOLDER).await;
                }
                let _ = tell.send(Err(Fault::Start("ACP agents are stopping".to_owned())));
                return;
            }
            let temp = temp.map(|folder| Temp { folder, files: agents.parts.files.clone() });
            let (connection, _incoming) = match Connection::start_in(agents.parts.processes.clone(), launch(&preset_owned, &program_owned, cwd), temp).await {
                Ok(started) => started,
                Err(fault) => {
                    let _ = tell.send(Err(fault));
                    return;
                }
            };
            let server = Arc::new(OwnServer {
                id,
                preset: preset_owned.id.clone(),
                owner: OwnHostOwner::Logout,
                epoch: 0,
                grace: graceful.then(|| grace(0)),
                connection: connection.clone(),
                agents: Arc::downgrade(&agents),
                closing: CancellationToken::new(),
                state: Mutex::default(),
            });
            let stopped = {
                let _shared = lock(&agents.shared);
                if stop_task.is_cancelled() || tell.is_closed() || agents.stopping.load(Ordering::SeqCst) {
                    let mut hosts = lock(&agents.own_servers);
                    let stop_done = CancellationToken::new();
                    let signal = stop_done.clone();
                    let conn = connection.clone();
                    let handle = mixdog_rt::spawn("acp.signout.stop", TaskClass::Work, async move {
                        let _signal = signal.drop_guard();
                        if graceful {
                            conn.close_gracefully(grace(0)).await;
                        } else {
                            conn.kill();
                            conn.exited().cancelled().await;
                        }
                    });
                    agents.track_stop_entry(TrackedStop { preset: Some(preset_owned.id.clone()), owner: Some(OwnHostOwner::Logout), done: stop_done, handle });
                    hosts.remove(&id);
                    true
                } else {
                    lock(&agents.own_servers).insert(id, OwnHostSlot::Running(server.clone()));
                    false
                }
            };
            if stopped {
                let _ = tell.send(Err(Fault::Start("ACP agents are stopping".to_owned())));
                return;
            }
            {
                let (watch_agents, exited) = (Arc::downgrade(&agents), connection.exited().clone());
                drop(mixdog_rt::spawn("acp.host.watch", TaskClass::Work, async move {
                    exited.cancelled().await;
                    if let Some(agents) = watch_agents.upgrade() {
                        lock(&agents.own_servers).remove(&id);
                    }
                }));
            }
            drop(tell.send(Ok(LogoutHost { server: Some(server) })));
        }));
        let cancel_on_drop = stop.drop_guard();
        let host = started.await.map_err(|_| Fault::Start("ACP agents are stopping".to_owned()))??;
        cancel_on_drop.disarm();
        Ok(host)
    }

    /// Starts a dedicated server process tree for one session, runs `initialize`, and opens the session on it.
    /// The process starts in `probe_cwd` with a private unpack temp folder, while the ACP session runs in `open.cwd`.
    /// Any cancellation or failure closes the process gracefully via stdin EOF and tracks its tree exit + temp cleanup.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_own_server(
        self: &Arc<Self>,
        preset: &AgentPreset,
        program: &Program,
        owner: OwnHostOwner,
        opening: Option<OpeningId>,
        files: Arc<dyn TextFiles>,
        open: Open<'_>,
        wake: Wake,
        on_exit: Box<dyn FnOnce() + Send>,
    ) -> Result<OwnedSession, Fault> {
        let launch_cwd = AbsPath::new(self.parts.probe_cwd.clone())
            .ok_or_else(|| Fault::Start(format!("{} is not an absolute folder to start the agent in", self.parts.probe_cwd.display())))?;
        let id = self.next_check.fetch_add(1, Ordering::Relaxed);
        let stop = CancellationToken::new();
        let done = CancellationToken::new();
        let epoch = {
            let _shared = lock(&self.shared);
            self.may_open(preset)?;
            if opening.as_ref().is_some_and(|token| !self.is_opening_current(token)) {
                return Err(Fault::Start("its start was ended".to_owned()));
            }
            let epoch = self.account_epoch(&preset.id);
            lock(&self.own_servers)
                .insert(id, OwnHostSlot::Starting { preset: preset.id.clone(), owner: owner.clone(), stop: stop.clone(), done: done.clone() });
            epoch
        };
        let (tell, started) = tokio::sync::oneshot::channel();
        let (agents, preset_owned, program_owned, owner_owned, stop_task) = (self.clone(), preset.clone(), program.clone(), owner.clone(), stop.clone());
        // Spawn temp-folder creation and process launch in an owned task so cancelling the caller future never
        // orphans a temp directory or a process mid-spawn; `shutdown` and `sign_out` await `done` + `stops`.
        drop(mixdog_rt::spawn("acp.host.start", TaskClass::Work, async move {
            let _cleanup = StartingCleanup { agents: agents.clone(), id, done };
            let folder = match agents.server_temp().await {
                Ok(folder) => folder,
                Err(fault) => {
                    let _ = tell.send(Err(fault));
                    return;
                }
            };
            if stop_task.is_cancelled() || tell.is_closed() {
                remove_folder(agents.parts.files.as_ref(), folder, TEMP_FOLDER).await;
                let _ = tell.send(Err(Fault::Start("its start was ended".to_owned())));
                return;
            }
            let temp = Temp { folder, files: agents.parts.files.clone() };
            let (connection, incoming) =
                match Connection::start_in(agents.parts.processes.clone(), launch(&preset_owned, &program_owned, launch_cwd), Some(temp)).await {
                    Ok(started) => started,
                    Err(fault) => {
                        let _ = tell.send(Err(fault));
                        return;
                    }
                };
            let server = Arc::new(OwnServer {
                id,
                preset: preset_owned.id.clone(),
                owner: owner_owned.clone(),
                epoch,
                grace: Some(grace(1)),
                connection: connection.clone(),
                agents: Arc::downgrade(&agents),
                closing: CancellationToken::new(),
                state: Mutex::default(),
            });
            let rejected = {
                let _shared = lock(&agents.shared);
                let fault = if stop_task.is_cancelled()
                    || tell.is_closed()
                    || agents.account_epoch(&preset_owned.id) != epoch
                    || opening.as_ref().is_some_and(|token| !agents.is_opening_current(token))
                {
                    Some(Fault::Start("its start was ended".to_owned()))
                } else {
                    agents.may_open(&preset_owned).err()
                };
                if let Some(fault) = fault {
                    let mut hosts = lock(&agents.own_servers);
                    let stop_done = CancellationToken::new();
                    let signal = stop_done.clone();
                    let conn = connection.clone();
                    let handle = mixdog_rt::spawn("acp.host.rejected", TaskClass::Work, async move {
                        let _signal = signal.drop_guard();
                        conn.close_gracefully(grace(0)).await;
                    });
                    agents.track_stop_entry(TrackedStop { preset: Some(preset_owned.id.clone()), owner: Some(owner_owned.clone()), done: stop_done, handle });
                    hosts.remove(&id);
                    Some(fault)
                } else {
                    lock(&agents.own_servers).insert(id, OwnHostSlot::Running(server.clone()));
                    None
                }
            };
            if let Some(fault) = rejected {
                let _ = tell.send(Err(fault));
                return;
            }
            // Remove the host from `own_servers` if the process exits unexpectedly on its own while idle/opening.
            {
                let (watch_agents, exited) = (Arc::downgrade(&agents), connection.exited().clone());
                drop(mixdog_rt::spawn("acp.host.watch", TaskClass::Work, async move {
                    exited.cancelled().await;
                    if let Some(agents) = watch_agents.upgrade() {
                        lock(&agents.own_servers).remove(&id);
                    }
                }));
            }
            let guard = OpeningHost { server: Some(server), capabilities: Value::Null };
            // If the caller already cancelled and dropped `started`, dropping the returned `OpeningHost` closes the tree.
            drop(tell.send(Ok((guard, incoming))));
        }));

        let _cancel_on_drop = stop.drop_guard();
        let (mut guard, incoming) = started.await.map_err(|_| Fault::Start("its start was ended".to_owned()))??;
        let server = guard.server().clone();
        let capabilities = initialize_with(&server.connection, open.preset.quirks.fs_read_text_file).await?;
        server.mark_initialized();
        guard.capabilities = capabilities;
        AgentSession::open_own_server(guard, incoming, files, open, wake, on_exit).await
    }

    /// Holds one initialized running dedicated server of `preset_id` so `sign_out` can send `logout` on it.
    pub(crate) fn hold_running_own_server(&self, preset_id: &str) -> Option<HostHold> {
        let candidates: Vec<Arc<OwnServer>> = lock(&self.own_servers)
            .values()
            .filter_map(|slot| match slot {
                OwnHostSlot::Running(host) if host.preset == preset_id && !matches!(host.owner, OwnHostOwner::Logout) => Some(host.clone()),
                _ => None,
            })
            .collect();
        candidates.into_iter().find_map(|host| host.try_hold())
    }

    /// Whether any dedicated server of `preset_id` is currently starting or running.
    pub(crate) fn has_own_server_of(&self, preset_id: &str) -> bool {
        lock(&self.own_servers).values().any(|slot| slot.preset() == preset_id)
    }

    /// Awaits every previous server and tracked stop currently in flight for `thread` so replacements never overlap
    /// or accumulate stopping trees, and an abandoned prompt is never reattached while its old host can run it.
    pub(crate) async fn await_thread_stops(&self, thread: &ThreadId) {
        loop {
            let starting_done = self.close_matching_own_servers(false, |slot| slot.thread() == Some(thread));
            let pending: Vec<CancellationToken> = {
                let mut stops = lock(&self.stops);
                stops.retain(|stop| !stop.done.is_cancelled() || !stop.handle.is_finished());
                stops
                    .iter()
                    .filter(|stop| stop.owner.as_ref().and_then(OwnHostOwner::thread) == Some(thread) && !stop.done.is_cancelled())
                    .map(|stop| stop.done.clone())
                    .collect()
            };
            let held_closing: Vec<CancellationToken> = lock(&self.own_servers)
                .values()
                .filter_map(|slot| match slot {
                    OwnHostSlot::Running(host) if host.owner.thread() == Some(thread) => Some(host.connection.exited().clone()),
                    _ => None,
                })
                .collect();
            if starting_done.is_empty() && pending.is_empty() && held_closing.is_empty() {
                return;
            }
            for done in starting_done {
                done.cancelled().await;
            }
            for done in pending {
                done.cancelled().await;
            }
            for exited in held_closing {
                exited.cancelled().await;
            }
        }
    }

    /// Awaits every in-progress ephemeral (`search`/`image`/question) stop for `preset_id` before starting the next
    /// short-lived server so back-to-back calls never overlap with or accumulate stopping trees.
    pub(crate) async fn await_ephemeral_stops(&self, preset_id: &str) {
        loop {
            let starting: Vec<CancellationToken> = lock(&self.own_servers)
                .values()
                .filter_map(|slot| match slot {
                    OwnHostSlot::Starting { preset, owner, stop, done }
                        if preset == preset_id && owner.is_ephemeral() && stop.is_cancelled() && !done.is_cancelled() =>
                    {
                        Some(done.clone())
                    }
                    _ => None,
                })
                .collect();
            let pending: Vec<CancellationToken> = {
                let mut stops = lock(&self.stops);
                stops.retain(|stop| !stop.done.is_cancelled() || !stop.handle.is_finished());
                stops
                    .iter()
                    .filter(|stop| {
                        stop.preset.as_deref() == Some(preset_id) && stop.owner.as_ref().is_some_and(OwnHostOwner::is_ephemeral) && !stop.done.is_cancelled()
                    })
                    .map(|stop| stop.done.clone())
                    .collect()
            };
            if starting.is_empty() && pending.is_empty() {
                return;
            }
            for done in starting {
                done.cancelled().await;
            }
            for done in pending {
                done.cancelled().await;
            }
        }
    }

    /// Awaits every tracked stop currently in flight for `preset_id`.
    pub(crate) async fn await_preset_stops(&self, preset_id: &str) {
        loop {
            let pending: Vec<CancellationToken> = {
                let mut stops = lock(&self.stops);
                stops.retain(|stop| !stop.done.is_cancelled() || !stop.handle.is_finished());
                stops.iter().filter(|stop| stop.preset.as_deref() == Some(preset_id) && !stop.done.is_cancelled()).map(|stop| stop.done.clone()).collect()
            };
            if pending.is_empty() {
                return;
            }
            for done in pending {
                done.cancelled().await;
            }
        }
    }

    /// Cancels matching `Starting` slots and collects matching `Running` hosts under `shared`'s lock so a concurrent
    /// `Starting` -> `Running` transition cannot slip past a preset retirement or shutdown.
    pub(crate) fn collect_matching_own_servers(
        &self,
        _shared: &HashMap<String, SharedSlot>,
        mut matches: impl FnMut(&OwnHostSlot) -> bool,
    ) -> (Vec<CancellationToken>, Vec<Arc<OwnServer>>) {
        let mut starting_done = Vec::new();
        let mut running = Vec::new();
        let hosts = lock(&self.own_servers);
        for slot in hosts.values() {
            if !matches(slot) {
                continue;
            }
            match slot {
                OwnHostSlot::Starting { stop, done, .. } => {
                    stop.cancel();
                    starting_done.push(done.clone());
                }
                OwnHostSlot::Running(host) => running.push(host.clone()),
            }
        }
        (starting_done, running)
    }

    fn close_matching_own_servers(&self, ignore_holds: bool, matches: impl FnMut(&OwnHostSlot) -> bool) -> Vec<CancellationToken> {
        let (starting_done, running) = {
            let shared = lock(&self.shared);
            self.collect_matching_own_servers(&shared, matches)
        };
        for host in running {
            if ignore_holds {
                host.close_now();
            } else {
                host.close();
            }
        }
        starting_done
    }

    /// Closes every dedicated server currently starting or running (called on feature off or shutdown).
    /// Returns the `done` tokens of any starts in progress so shutdown can await their cleanup.
    pub(crate) fn close_own_servers(&self, ignore_holds: bool) -> Vec<CancellationToken> {
        self.close_matching_own_servers(ignore_holds, |_| true)
    }

    /// Closes every dedicated server of `preset_id` currently starting or running.
    pub(crate) fn close_preset_own_servers(&self, preset_id: &str) -> Vec<CancellationToken> {
        self.close_matching_own_servers(false, |slot| slot.preset() == preset_id)
    }

    /// Closes every dedicated server of `thread` currently starting or running (called when `thread` is released).
    pub(crate) fn close_thread_own_servers(&self, thread: &ThreadId) {
        drop(self.close_matching_own_servers(false, |slot| slot.thread() == Some(thread)));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use async_trait::async_trait;
    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::common::EventSource;
    use mixdog_core_api::domain::process::ExitStatus;
    use mixdog_core_api::domain::process::OutputStream;
    use mixdog_core_api::domain::process::ProcessError;
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::domain::process::ProcessExit;
    use mixdog_core_api::domain::process::ProcessInfo;
    use mixdog_core_api::domain::process::ProcessManager;
    use mixdog_core_api::domain::process::PtySize;
    use mixdog_core_api::domain::process::SpawnRequest;
    use mixdog_core_api::domain::process::SpawnedProcess;
    use mixdog_protocol::ProcessHandle;
    use mixdog_protocol::ThreadId;
    use serde_json::Value;
    use serde_json::json;
    use tokio::sync::Notify;
    use tokio::sync::mpsc;

    use super::*;
    use crate::agents::AgentsParts;
    use crate::agents::Readiness;
    use crate::agents::Refusals;
    use crate::agents::Windows;
    use crate::connection::Incoming;

    struct NoRefusals;

    #[async_trait]
    impl Refusals for NoRefusals {
        async fn read(&self) -> HashMap<String, String> {
            HashMap::new()
        }
        async fn keep(&self, _: HashMap<String, String>) {}
        async fn read_windows(&self) -> Windows {
            Windows::default()
        }
        async fn keep_windows(&self, _: Windows) {}
    }

    #[derive(Default)]
    struct MemFiles {
        files: Mutex<HashMap<std::path::PathBuf, String>>,
    }

    #[async_trait]
    impl TextFiles for MemFiles {
        async fn read(&self, path: AbsPath) -> Result<String, String> {
            lock(&self.files).get(path.as_path()).cloned().ok_or_else(|| format!("missing {}", path.as_path().display()))
        }
        async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
            Ok(path)
        }
        async fn create(&self, path: AbsPath, text: String) -> Result<(), String> {
            lock(&self.files).insert(path.as_path().to_path_buf(), text);
            Ok(())
        }
        async fn make_folder(&self, _path: AbsPath) -> Result<(), String> {
            Ok(())
        }
        async fn remove_folder(&self, _path: AbsPath) -> Result<(), String> {
            Ok(())
        }
        async fn replace(&self, path: AbsPath, text: String) -> Result<(), String> {
            lock(&self.files).insert(path.as_path().to_path_buf(), text);
            Ok(())
        }
    }

    struct ChannelEvents(mpsc::UnboundedReceiver<ProcessEvent>);

    #[async_trait]
    impl EventSource<ProcessEvent> for ChannelEvents {
        async fn next(&mut self) -> Option<ProcessEvent> {
            self.0.recv().await
        }
    }

    fn test_agents(files: Arc<dyn TextFiles>, processes: Arc<dyn ProcessManager>) -> (Arc<Agents>, AgentPreset, AbsPath) {
        let cwd = std::env::current_dir().expect("cwd");
        let presets = crate::preset::builtin();
        let preset = presets.iter().find(|p| p.id == "antigravity").expect("antigravity preset").clone();
        let agents = Agents::new(AgentsParts {
            presets: presets.clone(),
            processes,
            files,
            fit: crate::mcp::in_process_fit(),
            probe_cwd: cwd.clone(),
            data_dir: cwd.clone(),
            definitions: cwd.clone(),
            refusals: Arc::new(NoRefusals),
            registry: None,
            mcp_bridge: None,
            enabled: Arc::new(|| true),
            changed: Arc::new(|| {}),
            env: Arc::new(|_| None),
        });
        for p in presets {
            let mut slots = lock(&agents.slots);
            let slot = slots.entry(p.id.clone()).or_default();
            slot.readiness = Some(Readiness::Ready { version: "1.5.2".into(), models: crate::session::Models::default() });
            slot.program = Some(Program::at("fake-agent"));
        }
        (agents, preset, AbsPath::new(cwd).expect("abs cwd"))
    }

    /// Sign-in (`adopt_sign_in` -> `retire_preset`) racing an in-flight `Starting` dedicated server tree must cancel it
    /// atomically under `shared`'s lock so the old-account process is never inserted as `Running` and is closed via EOF.
    #[tokio::test]
    async fn adopt_sign_in_retires_starting_own_server_without_leaving_old_account_running() {
        struct GatedSpawnProcesses {
            spawn_entered: Notify,
            spawn_release: Notify,
            stdin_closed: AtomicBool,
            events: Mutex<HashMap<ProcessHandle, mpsc::UnboundedSender<ProcessEvent>>>,
        }

        #[async_trait]
        impl ProcessManager for GatedSpawnProcesses {
            async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
                Ok(SpawnedProcess { handle: request.handle, pid: 100 })
            }
            async fn spawn_subscribed(&self, request: SpawnRequest) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
                self.spawn_entered.notify_waiters();
                self.spawn_release.notified().await;
                let (tx, rx) = mpsc::unbounded_channel();
                lock(&self.events).insert(request.handle.clone(), tx);
                Ok((SpawnedProcess { handle: request.handle, pid: 100 }, Box::new(ChannelEvents(rx))))
            }
            fn subscribe(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
                Err(ProcessError::UnknownHandle)
            }
            fn subscribe_holding(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
                Err(ProcessError::UnknownHandle)
            }
            async fn write_stdin(&self, _: &ProcessHandle, _: Vec<u8>) -> Result<(), ProcessError> {
                Ok(())
            }
            fn close_stdin(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
                self.stdin_closed.store(true, Ordering::SeqCst);
                if let Some(tx) = lock(&self.events).remove(handle) {
                    let _ = tx.send(ProcessEvent::Exited { seq: 0, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
                }
                Ok(())
            }
            fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
                Ok(())
            }
            fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
                if let Some(tx) = lock(&self.events).remove(handle) {
                    let _ = tx.send(ProcessEvent::Exited { seq: 0, exit: ProcessExit { status: ExitStatus::Code(137), killed: None } });
                }
                Ok(())
            }
            fn list(&self) -> Vec<ProcessInfo> {
                Vec::new()
            }
        }

        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = Arc::new(GatedSpawnProcesses {
            spawn_entered: Notify::new(),
            spawn_release: Notify::new(),
            stdin_closed: AtomicBool::new(false),
            events: Mutex::default(),
        });
        let (agents, preset, cwd) = test_agents(files.clone(), processes.clone());
        let staging = AbsPath::new(cwd.as_path().join("staging-sign-in")).expect("staging");
        if let crate::preset::Distribution::Registry { sign_in_files, .. } = &preset.distribution {
            for file in sign_in_files {
                let path = AbsPath::new(staging.as_path().join(file)).expect("sign-in file");
                files.create(path, "new-account".to_owned()).await.unwrap();
            }
        }

        let program = Program::at("fake-agent");
        let thread = ThreadId::from("sess_sign_in_race");
        let entered = processes.spawn_entered.notified();
        tokio::pin!(entered);
        entered.as_mut().enable();

        let agents_open = agents.clone();
        let preset_open = preset.clone();
        let program_open = program.clone();
        let files_open: Arc<dyn TextFiles> = files.clone();
        let cwd_open = cwd.clone();
        let thread_open = thread.clone();
        let open_task = tokio::spawn(async move {
            let open = Open {
                preset: &preset_open,
                program: &program_open,
                cwd: cwd_open,
                definitions: &agents_open.parts.definitions,
                stored: None,
                rules: None,
                held: None,
                grants: Arc::default(),
                handed: None,
                temp: None,
            };
            agents_open
                .open_own_server(&preset_open, &program_open, OwnHostOwner::Thread(thread_open), None, files_open, open, Arc::new(|| {}), Box::new(|| {}))
                .await
        });

        // Wait until the old-account open is inside `Connection::start_in` (slot is `Starting`).
        mixdog_rt::time::timeout(Duration::from_secs(5), entered).await.expect("open reached spawn");

        // Sign-in adopts the new account and calls `retire_preset` once while the old open is still `Starting`.
        agents.adopt_sign_in(&preset, &staging).await.expect("adopt_sign_in succeeds");

        // Now release the old-account spawn: it must see the cancelled start / old epoch and close itself cleanly.
        processes.spawn_release.notify_waiters();
        let outcome = mixdog_rt::time::timeout(Duration::from_secs(5), open_task).await.expect("open task finished").expect("join");
        assert!(outcome.is_err(), "old-account start must be rejected after adopt_sign_in");
        agents.await_preset_stops(&preset.id).await;
        assert!(processes.stdin_closed.load(Ordering::SeqCst), "rejected old-account server must be closed via EOF");
        assert!(!agents.has_own_server_of(&preset.id), "no old-account own_server may remain running after sign-in");
    }

    /// `AgentSession::open_own_server` must preserve strict arrival order for early messages buffered before routing
    /// starts: an early request arriving before a notification must still be delivered ahead of that notification.
    #[tokio::test]
    async fn open_own_server_preserves_arrival_order_of_early_request_before_notification() {
        struct EarlyOrderProcesses {
            seq: AtomicU64,
            tx: Mutex<Option<mpsc::UnboundedSender<ProcessEvent>>>,
            buf: Mutex<String>,
        }

        impl EarlyOrderProcesses {
            fn emit(&self, value: Value) {
                let mut bytes = value.to_string().into_bytes();
                bytes.push(b'\n');
                let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                if let Some(tx) = lock(&self.tx).as_ref() {
                    let _ = tx.send(ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes });
                }
            }
        }

        #[async_trait]
        impl ProcessManager for EarlyOrderProcesses {
            async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
                Ok(SpawnedProcess { handle: request.handle, pid: 101 })
            }
            async fn spawn_subscribed(&self, request: SpawnRequest) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
                let (tx, rx) = mpsc::unbounded_channel();
                *lock(&self.tx) = Some(tx);
                Ok((SpawnedProcess { handle: request.handle, pid: 101 }, Box::new(ChannelEvents(rx))))
            }
            fn subscribe(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
                Err(ProcessError::UnknownHandle)
            }
            fn subscribe_holding(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
                Err(ProcessError::UnknownHandle)
            }
            async fn write_stdin(&self, _: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
                let mut lines = Vec::new();
                {
                    let mut buf = lock(&self.buf);
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(pos) = buf.find('\n') {
                        lines.push(buf.drain(..=pos).collect::<String>());
                    }
                }
                for line in lines {
                    let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else { continue };
                    let id = msg.get("id").cloned().unwrap_or(Value::Null);
                    match msg.get("method").and_then(Value::as_str) {
                        Some("initialize") => {
                            self.emit(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "protocolVersion": 1, "agentCapabilities": {} }
                            }));
                        }
                        Some("session/new") => {
                            // Emit a request FIRST, then a notification SECOND, then the session/new response.
                            // Both land in `incoming` before `open_own_server` finishes and hands `incoming` to `route_own`.
                            self.emit(json!({
                                "jsonrpc": "2.0",
                                "id": 91,
                                "method": "session/request_permission",
                                "params": {
                                    "sessionId": "sess-early-order",
                                    "toolCall": { "toolCallId": "call-1", "title": "early-perm" },
                                    "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
                                }
                            }));
                            self.emit(json!({
                                "jsonrpc": "2.0",
                                "method": "session/update",
                                "params": {
                                    "sessionId": "sess-early-order",
                                    "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "after-request" } }
                                }
                            }));
                            self.emit(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "sessionId": "sess-early-order" }
                            }));
                        }
                        _ => {}
                    }
                }
                Ok(())
            }
            fn close_stdin(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
                if let Some(tx) = lock(&self.tx).take() {
                    let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                    let _ = tx.send(ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
                }
                Ok(())
            }
            fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
                Ok(())
            }
            fn kill(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
                if let Some(tx) = lock(&self.tx).take() {
                    let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                    let _ = tx.send(ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(137), killed: None } });
                }
                Ok(())
            }
            fn list(&self) -> Vec<ProcessInfo> {
                Vec::new()
            }
        }

        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = Arc::new(EarlyOrderProcesses { seq: AtomicU64::new(0), tx: Mutex::default(), buf: Mutex::default() });
        let (agents, mut preset, cwd) = test_agents(files.clone(), processes);
        preset.quirks.replies_without_prompt = true;
        let program = Program::at("fake-agent");
        let open = Open {
            preset: &preset,
            program: &program,
            cwd,
            definitions: &agents.parts.definitions,
            stored: None,
            rules: None,
            held: None,
            grants: Arc::default(),
            handed: None,
            temp: None,
        };
        let owned = agents
            .open_own_server(&preset, &program, OwnHostOwner::Thread(ThreadId::from("sess_early_order")), None, files, open, Arc::new(|| {}), Box::new(|| {}))
            .await
            .expect("open_own_server succeeds");
        let session = owned.session().clone();
        let (mut seen, mut rx) = session.attach(false);
        while seen.len() < 2 {
            let next = mixdog_rt::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("router delivered early message").expect("open stream");
            seen.push(next);
        }
        assert!(
            matches!(&seen[0], Incoming::Request { id, method, .. } if id == &json!(91) && method == "session/request_permission"),
            "early request must arrive first, got: {:?}",
            seen[0]
        );
        assert!(
            matches!(&seen[1], Incoming::Notification { method, params, .. }
                if method == "session/update" && params["update"]["content"]["text"] == "after-request"),
            "later notification must arrive second, got: {:?}",
            seen[1]
        );
        drop(owned);
        agents.shutdown().await;
    }
}
