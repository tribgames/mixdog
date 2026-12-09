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
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::agents::Agents;
use crate::agents::OpeningId;
use crate::agents::lock;
use crate::connection::Connection;
use crate::connection::Fault;
use crate::connection::Incoming;
use crate::connection::TEMP_FOLDER;
use crate::connection::Temp;
use crate::connection::remove_folder;
use crate::files::TextFiles;
use crate::preset::AgentPreset;
use crate::preset::ProcessScope;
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
    /// A prewarmed idle server waiting to be promoted atomically to `Thread(thread)`.
    Standby,
    /// A prewarmed standby reserved for `thread`'s accepted turn before `turn/start` ACKs so draft promotion's
    /// `client/draftRoute { providers: [] }` does not reap it before `claim_standby` runs.
    ReservedStandby { thread: ThreadId, id: u64 },
}

impl OwnHostOwner {
    pub(crate) fn thread(&self) -> Option<&ThreadId> {
        match self {
            Self::Thread(thread) => Some(thread),
            Self::Ephemeral(thread) => thread.as_ref(),
            Self::Logout | Self::Standby | Self::ReservedStandby { .. } => None,
        }
    }

    pub(crate) fn is_ephemeral(&self) -> bool {
        matches!(self, Self::Ephemeral(_))
    }

    /// True only for an idle, unreserved standby server (not reserved for an accepted turn).
    pub(crate) fn is_standby(&self) -> bool {
        matches!(self, Self::Standby)
    }

    /// True for a standby whose `waiter` has not yet been taken by `claim_standby` (idle or reserved).
    pub(crate) fn is_unclaimed_standby(&self) -> bool {
        matches!(self, Self::Standby | Self::ReservedStandby { .. })
    }

    pub(crate) fn is_reserved_for(&self, thread: &ThreadId) -> bool {
        matches!(self, Self::ReservedStandby { thread: owner, .. } if owner == thread)
    }

    pub(crate) fn is_reservation(&self, reservation_id: u64) -> bool {
        matches!(self, Self::ReservedStandby { id, .. } if *id == reservation_id)
    }
}

/// RAII reservation keeping a prewarmed standby bound to an accepted turn's thread across
/// `turn/start` ACK -> draft promotion -> workspace admission -> `claim_standby`.
/// If dropped before `claim_standby` promotes the standby to `Thread`, returns it to idle `Standby`
/// when still demanded by an open draft, or closes it immediately otherwise.
pub struct StandbyReservation {
    agents: Arc<Agents>,
    preset_id: String,
    provider: String,
    thread: ThreadId,
    epoch: u64,
    id: u64,
}

impl Drop for StandbyReservation {
    fn drop(&mut self) {
        {
            let mut epochs = lock(&self.agents.reserved_standby_epochs);
            if epochs.get(&self.thread).is_some_and(|(_, id, _)| *id == self.id) {
                epochs.remove(&self.thread);
            }
        }
        let still_ready = self.agents.standby_preset_ready(&self.preset_id);
        let to_close = {
            let _shared = lock(&self.agents.shared);
            let still_demanded =
                still_ready && self.agents.account_epoch(&self.preset_id) == self.epoch && lock(&self.agents.standby_demand).contains(&self.provider);
            let mut hosts = lock(&self.agents.own_servers);
            let has_other_standby = hosts.values().any(|slot| slot.preset() == self.preset_id && slot.is_standby());
            let keep = still_demanded && !has_other_standby;
            let mut running_to_close = None;
            for slot in hosts.values_mut() {
                if slot.preset() != self.preset_id {
                    continue;
                }
                match slot {
                    OwnHostSlot::Starting { owner, epoch, stop, .. } if owner.is_reservation(self.id) => {
                        *owner = OwnHostOwner::Standby;
                        if !keep || *epoch != self.epoch {
                            stop.cancel();
                        }
                        break;
                    }
                    OwnHostSlot::Running(server) => {
                        let mut state = lock(&server.state);
                        if state.owner.is_reservation(self.id) {
                            state.owner = OwnHostOwner::Standby;
                            if !keep || server.epoch != self.epoch {
                                running_to_close = Some(server.clone());
                            }
                            break;
                        }
                    }
                    _ => {}
                }
            }
            running_to_close
        };
        if let Some(server) = to_close {
            server.close_if_standby();
        }
    }
}

/// A server process stop currently in flight, tracked for app shutdown, sign-out, updates and per-thread replacements.
pub(crate) struct TrackedStop {
    pub(crate) preset: Option<String>,
    pub(crate) owner: Option<OwnHostOwner>,
    pub(crate) done: CancellationToken,
    pub(crate) handle: JoinHandle<()>,
}

type StandbyPrepared = Result<(OpeningHost, mpsc::UnboundedReceiver<Incoming>), Fault>;

pub(crate) struct StartingStandby {
    waiter: Option<oneshot::Receiver<StandbyPrepared>>,
    opening: Arc<Mutex<Option<OpeningId>>>,
}

/// One slot in `Agents::own_servers`: either reserving a spawn before temp/process creation, or a live server tree.
pub(crate) enum OwnHostSlot {
    Starting { preset: String, owner: OwnHostOwner, epoch: u64, stop: CancellationToken, done: CancellationToken, standby: Option<StartingStandby> },
    Running(Arc<OwnServer>),
}

impl OwnHostSlot {
    pub(crate) fn preset(&self) -> &str {
        match self {
            Self::Starting { preset, .. } => preset,
            Self::Running(host) => &host.preset,
        }
    }

    fn is_thread(&self, thread: &ThreadId) -> bool {
        match self {
            Self::Starting { owner, .. } => owner.thread() == Some(thread),
            Self::Running(host) => host.is_thread(thread),
        }
    }

    pub(crate) fn is_standby(&self) -> bool {
        match self {
            Self::Starting { owner, .. } => owner.is_standby(),
            Self::Running(host) => host.is_standby(),
        }
    }

    fn is_reserved_for(&self, thread: &ThreadId) -> bool {
        match self {
            Self::Starting { owner, .. } => owner.is_reserved_for(thread),
            Self::Running(host) => host.is_reserved_for(thread),
        }
    }

    fn is_live_standby_for(&self, preset_id: &str, epoch: u64) -> bool {
        match self {
            Self::Starting { preset, owner, epoch: slot_epoch, stop, .. } => {
                preset == preset_id && owner.is_standby() && *slot_epoch == epoch && !stop.is_cancelled()
            }
            Self::Running(host) => host.preset == preset_id && host.epoch == epoch && host.is_standby() && !host.is_closing(),
        }
    }
}

#[derive(Default)]
enum StandbyState {
    #[default]
    None,
    Initializing {
        waiter: Option<oneshot::Receiver<StandbyPrepared>>,
        opening: Arc<Mutex<Option<OpeningId>>>,
    },
    Ready {
        capabilities: Value,
        incoming: mpsc::UnboundedReceiver<Incoming>,
    },
}

struct State {
    owner: OwnHostOwner,
    /// Holds deferring stdin EOF (such as `sign_out` sending `logout` on a running host).
    holds: usize,
    /// True once `initialize` succeeded and the server can answer protocol requests such as `logout`.
    initialized: bool,
    /// True once the host was asked to close (session ended, open cancelled/failed, or account left).
    close_requested: bool,
    /// True once graceful stop has been spawned and tracked in `Agents::stops`.
    stopping: bool,
    /// Standby delivery payload while unclaimed or still initializing.
    standby: StandbyState,
    /// The agent's session id once `session/new` or `session/resume` succeeds on this host.
    session_id: Option<String>,
}

impl State {
    fn new(owner: OwnHostOwner) -> Self {
        Self { owner, holds: 0, initialized: false, close_requested: false, stopping: false, standby: StandbyState::None, session_id: None }
    }
}

/// One dedicated server process tree owned by a single ACP session.
pub(crate) struct OwnServer {
    id: u64,
    pub(crate) preset: String,
    epoch: u64,
    grace: Option<std::time::Duration>,
    pub(crate) connection: Arc<Connection>,
    agents: Weak<Agents>,
    closing: CancellationToken,
    state: Mutex<State>,
}

impl OwnServer {
    pub(crate) fn owner(&self) -> OwnHostOwner {
        lock(&self.state).owner.clone()
    }

    pub(crate) fn session_id(&self) -> Option<String> {
        lock(&self.state).session_id.clone()
    }

    pub(crate) fn set_session_id(&self, session_id: String) {
        lock(&self.state).session_id = Some(session_id);
    }

    fn is_thread(&self, thread: &ThreadId) -> bool {
        lock(&self.state).owner.thread() == Some(thread)
    }

    fn is_standby(&self) -> bool {
        lock(&self.state).owner.is_standby()
    }

    fn is_reserved_for(&self, thread: &ThreadId) -> bool {
        lock(&self.state).owner.is_reserved_for(thread)
    }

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
        let _ = self.close_inner(false, false);
    }

    /// Requests graceful EOF closure only if this server is still owned as an idle [`OwnHostOwner::Standby`]
    /// (checked atomically under `self.state`). Prevents a racing standby release from killing a freshly claimed host.
    pub(crate) fn close_if_standby(self: &Arc<Self>) -> bool {
        self.close_inner(false, true)
    }

    /// Forces graceful EOF closure immediately, even if a hold is active (used by app shutdown).
    pub(crate) fn close_now(self: &Arc<Self>) {
        let _ = self.close_inner(true, false);
    }

    fn close_inner(self: &Arc<Self>, ignore_holds: bool, only_standby: bool) -> bool {
        let (should_stop, owner) = {
            let mut state = lock(&self.state);
            if only_standby && !state.owner.is_standby() {
                return false;
            }
            state.close_requested = true;
            state.standby = StandbyState::None;
            let owner = state.owner.clone();
            if state.stopping || (!ignore_holds && state.holds > 0) {
                (false, owner)
            } else {
                state.stopping = true;
                (true, owner)
            }
        };
        self.closing.cancel();
        if !should_stop {
            return true;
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
                return true;
            };
            agents.track_stop_entry(TrackedStop { preset: Some(self.preset.clone()), owner: Some(owner), done, handle });
            hosts.remove(&self.id);
        } else if tokio::runtime::Handle::try_current().is_ok() {
            drop(mixdog_rt::spawn("acp.host.stop", TaskClass::Work, stop_task));
        } else {
            self.connection.kill();
        }
        true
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
            lock(&self.own_servers).insert(
                id,
                OwnHostSlot::Starting {
                    preset: preset.id.clone(),
                    owner: OwnHostOwner::Logout,
                    epoch: 0,
                    stop: stop.clone(),
                    done: done.clone(),
                    standby: None,
                },
            );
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
                epoch: 0,
                grace: graceful.then(|| grace(0)),
                connection: connection.clone(),
                agents: Arc::downgrade(&agents),
                closing: CancellationToken::new(),
                state: Mutex::new(State::new(OwnHostOwner::Logout)),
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
        self.open_own_server_in_epoch(preset, program, owner, opening, None, files, open, wake, on_exit).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_own_server_in_epoch(
        self: &Arc<Self>,
        preset: &AgentPreset,
        program: &Program,
        owner: OwnHostOwner,
        opening: Option<OpeningId>,
        expected_epoch: Option<u64>,
        files: Arc<dyn TextFiles>,
        open: Open<'_>,
        wake: Wake,
        on_exit: Box<dyn FnOnce() + Send>,
    ) -> Result<OwnedSession, Fault> {
        self.ensure_shared_storage_lock(preset).await;
        let _open_guard = self.begin_session_open();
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
            if expected_epoch.is_some_and(|expected| expected != epoch) {
                return Err(Fault::Start("its start was ended".to_owned()));
            }
            lock(&self.own_servers).insert(
                id,
                OwnHostSlot::Starting { preset: preset.id.clone(), owner: owner.clone(), epoch, stop: stop.clone(), done: done.clone(), standby: None },
            );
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
                epoch,
                grace: Some(grace(1)),
                connection: connection.clone(),
                agents: Arc::downgrade(&agents),
                closing: CancellationToken::new(),
                state: Mutex::new(State::new(owner_owned.clone())),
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

    /// Prewarms at most one standby dedicated server tree (`OwnServer` + `initialize`) for a
    /// [`ProcessScope::PerSessionServer`] preset. Idempotent while one is already starting or ready; no-op for other
    /// scopes or disabled/unselectable/updating/stopping states.
    pub fn warm_standby(self: &Arc<Self>, preset: &AgentPreset) {
        self.warm_standby_inner(preset, false);
    }

    fn warm_standby_inner(self: &Arc<Self>, preset: &AgentPreset, require_demand: bool) {
        if preset.scope != ProcessScope::PerSessionServer || !self.enabled() || self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let Some(launch_cwd) = AbsPath::new(self.parts.probe_cwd.clone()) else {
            return;
        };
        let Some((program, _starting)) = self.standby_program(preset) else {
            return;
        };
        let id = self.next_check.fetch_add(1, Ordering::Relaxed);
        let stop = CancellationToken::new();
        let done = CancellationToken::new();
        let (mut tell, waiter) = oneshot::channel::<StandbyPrepared>();
        let claimed_opening: Arc<Mutex<Option<OpeningId>>> = Arc::default();
        let (epoch, stale_to_close) = {
            let _shared = lock(&self.shared);
            if self.may_open(preset).is_err() {
                return;
            }
            if require_demand && !lock(&self.standby_demand).contains(&preset.provider) {
                return;
            }
            let epoch = self.account_epoch(&preset.id);
            let mut hosts = lock(&self.own_servers);
            if hosts.values().any(|slot| slot.is_live_standby_for(&preset.id, epoch)) {
                return;
            }
            let mut stale_running = Vec::new();
            for slot in hosts.values() {
                if slot.preset() == preset.id && slot.is_standby() {
                    match slot {
                        OwnHostSlot::Starting { stop, .. } => stop.cancel(),
                        OwnHostSlot::Running(host) => stale_running.push(host.clone()),
                    }
                }
            }
            hosts.insert(
                id,
                OwnHostSlot::Starting {
                    preset: preset.id.clone(),
                    owner: OwnHostOwner::Standby,
                    epoch,
                    stop: stop.clone(),
                    done: done.clone(),
                    standby: Some(StartingStandby { waiter: Some(waiter), opening: claimed_opening.clone() }),
                },
            );
            (epoch, stale_running)
        };
        for host in stale_to_close {
            host.close_if_standby();
        }
        let (agents, preset_owned, program_owned) = (self.clone(), preset.clone(), program);
        drop(mixdog_rt::spawn("acp.standby.start", TaskClass::Work, async move {
            let _cleanup = StartingCleanup { agents: agents.clone(), id, done };
            if !agents.await_prior_standby_stops(&preset_owned.id, id, &stop, &mut tell).await {
                let _ = tell.send(Err(Fault::Start("its start was ended".to_owned())));
                return;
            }
            let pre_spawn_fault = {
                let _shared = lock(&agents.shared);
                let current_owner = match lock(&agents.own_servers).get(&id) {
                    Some(OwnHostSlot::Starting { owner, .. }) => owner.clone(),
                    _ => OwnHostOwner::Standby,
                };
                let opening_ended =
                    matches!(current_owner, OwnHostOwner::Thread(_)) && lock(&claimed_opening).as_ref().is_some_and(|token| !agents.is_opening_current(token));
                let demand_dropped = require_demand && current_owner.is_standby() && !lock(&agents.standby_demand).contains(&preset_owned.provider);
                if stop.is_cancelled() || tell.is_closed() || agents.account_epoch(&preset_owned.id) != epoch || opening_ended || demand_dropped {
                    Some(Fault::Start("its start was ended".to_owned()))
                } else {
                    agents.may_open(&preset_owned).err()
                }
            };
            if let Some(fault) = pre_spawn_fault {
                let _ = tell.send(Err(fault));
                return;
            }
            let folder = match agents.server_temp().await {
                Ok(folder) => folder,
                Err(fault) => {
                    let _ = tell.send(Err(fault));
                    return;
                }
            };
            if stop.is_cancelled() || tell.is_closed() {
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
            let promoted = {
                let _shared = lock(&agents.shared);
                let mut hosts = lock(&agents.own_servers);
                let (current_owner, remaining_waiter) = match hosts.get_mut(&id) {
                    Some(OwnHostSlot::Starting { owner, standby, .. }) => (owner.clone(), standby.as_mut().and_then(|st| st.waiter.take())),
                    _ => (OwnHostOwner::Standby, None),
                };
                let opening_ended =
                    matches!(current_owner, OwnHostOwner::Thread(_)) && lock(&claimed_opening).as_ref().is_some_and(|token| !agents.is_opening_current(token));
                let demand_dropped = require_demand && current_owner.is_standby() && !lock(&agents.standby_demand).contains(&preset_owned.provider);
                let fault = if stop.is_cancelled() || tell.is_closed() || agents.account_epoch(&preset_owned.id) != epoch || opening_ended || demand_dropped {
                    Some(Fault::Start("its start was ended".to_owned()))
                } else {
                    agents.may_open(&preset_owned).err()
                };
                if let Some(fault) = fault {
                    let stop_done = CancellationToken::new();
                    let signal = stop_done.clone();
                    let conn = connection.clone();
                    let handle = mixdog_rt::spawn("acp.standby.rejected", TaskClass::Work, async move {
                        let _signal = signal.drop_guard();
                        conn.close_gracefully(grace(0)).await;
                    });
                    agents.track_stop_entry(TrackedStop { preset: Some(preset_owned.id.clone()), owner: Some(current_owner), done: stop_done, handle });
                    hosts.remove(&id);
                    Err(fault)
                } else {
                    let mut state = State::new(current_owner);
                    if let Some(waiter) = remaining_waiter {
                        state.standby = StandbyState::Initializing { waiter: Some(waiter), opening: claimed_opening.clone() };
                    }
                    let server = Arc::new(OwnServer {
                        id,
                        preset: preset_owned.id.clone(),
                        epoch,
                        grace: Some(grace(1)),
                        connection: connection.clone(),
                        agents: Arc::downgrade(&agents),
                        closing: CancellationToken::new(),
                        state: Mutex::new(state),
                    });
                    hosts.insert(id, OwnHostSlot::Running(server.clone()));
                    Ok(server)
                }
            };
            let server = match promoted {
                Ok(server) => server,
                Err(fault) => {
                    let _ = tell.send(Err(fault));
                    return;
                }
            };
            {
                let (watch_agents, exited) = (Arc::downgrade(&agents), connection.exited().clone());
                drop(mixdog_rt::spawn("acp.host.watch", TaskClass::Work, async move {
                    exited.cancelled().await;
                    if let Some(agents) = watch_agents.upgrade() {
                        lock(&agents.own_servers).remove(&id);
                    }
                }));
            }
            let mut guard = OpeningHost { server: Some(server.clone()), capabilities: Value::Null };
            let initialized = tokio::select! {
                biased;
                () = server.closing().cancelled() => Err(Fault::Start("its start was ended".to_owned())),
                () = tell.closed() => Err(Fault::Start("its start was ended".to_owned())),
                result = initialize_with(&server.connection, preset_owned.quirks.fs_read_text_file) => result,
            };
            let capabilities = match initialized {
                Ok(capabilities) => capabilities,
                Err(fault) => {
                    drop(guard);
                    let _ = tell.send(Err(fault));
                    return;
                }
            };
            let deliver_to_claimer = {
                let _shared = lock(&agents.shared);
                let mut state = lock(&server.state);
                let opening_ended =
                    matches!(state.owner, OwnHostOwner::Thread(_)) && lock(&claimed_opening).as_ref().is_some_and(|token| !agents.is_opening_current(token));
                let demand_dropped = require_demand && state.owner.is_standby() && !lock(&agents.standby_demand).contains(&preset_owned.provider);
                let invalid = server.is_closing()
                    || state.close_requested
                    || state.stopping
                    || agents.account_epoch(&preset_owned.id) != epoch
                    || agents.may_open(&preset_owned).is_err()
                    || opening_ended
                    || demand_dropped;
                if invalid {
                    state.standby = StandbyState::None;
                    Err(Fault::Start("its start was ended".to_owned()))
                } else {
                    state.initialized = true;
                    if state.owner.is_unclaimed_standby() {
                        state.standby = StandbyState::Ready { capabilities, incoming };
                        // Disarm without closing: `own_servers` owns the live standby until claimed or released.
                        let _ = guard.server.take();
                        Ok(None)
                    } else {
                        state.standby = StandbyState::None;
                        guard.capabilities = capabilities;
                        Ok(Some((guard, incoming)))
                    }
                }
            };
            match deliver_to_claimer {
                Ok(Some(prepared)) => {
                    drop(tell.send(Ok(prepared)));
                }
                Ok(None) => {}
                Err(fault) => {
                    // `guard` (if not disarmed above) closes `server` on drop.
                    let _ = tell.send(Err(fault));
                }
            }
        }));
    }

    /// Serializes a new standby's temp-dir and process launch behind any in-flight standby stop or
    /// cancelled earlier standby `Starting` slot (excluding `exclude_id`) for `preset_id`.
    async fn await_prior_standby_stops(&self, preset_id: &str, exclude_id: u64, stop: &CancellationToken, tell: &mut oneshot::Sender<StandbyPrepared>) -> bool {
        loop {
            if stop.is_cancelled() || tell.is_closed() {
                return false;
            }
            let starting_done: Vec<CancellationToken> = lock(&self.own_servers)
                .iter()
                .filter_map(|(slot_id, slot)| match slot {
                    OwnHostSlot::Starting { preset, owner, stop: slot_stop, done, .. }
                        if *slot_id != exclude_id && preset == preset_id && owner.is_standby() && slot_stop.is_cancelled() && !done.is_cancelled() =>
                    {
                        Some(done.clone())
                    }
                    _ => None,
                })
                .collect();
            let held_closing: Vec<CancellationToken> = lock(&self.own_servers)
                .iter()
                .filter_map(|(slot_id, slot)| match slot {
                    OwnHostSlot::Running(host) if *slot_id != exclude_id && host.preset == preset_id && host.is_standby() && host.is_closing() => {
                        Some(host.connection.exited().clone())
                    }
                    _ => None,
                })
                .collect();
            let (pending, finishing): (Vec<CancellationToken>, Vec<JoinHandle<()>>) = {
                let mut stops = lock(&self.stops);
                stops.retain(|s| !s.done.is_cancelled() || !s.handle.is_finished());
                let mut pending = Vec::new();
                let mut finishing = Vec::new();
                let mut idx = 0;
                while idx < stops.len() {
                    let is_target = stops[idx].preset.as_deref() == Some(preset_id) && stops[idx].owner.as_ref().is_some_and(OwnHostOwner::is_standby);
                    if is_target {
                        if stops[idx].done.is_cancelled() {
                            finishing.push(stops.swap_remove(idx).handle);
                            continue;
                        }
                        pending.push(stops[idx].done.clone());
                    }
                    idx += 1;
                }
                (pending, finishing)
            };
            if starting_done.is_empty() && held_closing.is_empty() && pending.is_empty() && finishing.is_empty() {
                return !stop.is_cancelled() && !tell.is_closed();
            }
            let wait = async {
                for done in starting_done {
                    done.cancelled().await;
                }
                for exited in held_closing {
                    exited.cancelled().await;
                }
                for done in pending {
                    done.cancelled().await;
                }
                for handle in finishing {
                    let _ = handle.await;
                }
            };
            tokio::select! {
                biased;
                () = stop.cancelled() => return false,
                () = tell.closed() => return false,
                () = wait => {}
            }
        }
    }

    /// Immediately releases any unclaimed idle standby server (starting or ready) of `preset_id`.
    /// Reserved standbys, already-claimed thread hosts, ephemeral hosts, and logout hosts are untouched.
    pub fn release_standby(&self, preset_id: &str) {
        drop(self.close_standby_own_servers(preset_id));
    }

    /// Reconciles prewarmed standby servers with the active draft `providers`: remembers demanded providers,
    /// warms each demanded [`ProcessScope::PerSessionServer`] preset, and immediately releases every undemanded one.
    pub fn sync_standby(self: &Arc<Self>, providers: &[String]) {
        let normalized: std::collections::HashSet<String> =
            providers.iter().map(|provider| provider.trim()).filter(|provider| !provider.is_empty()).map(str::to_owned).collect();
        let undemanded_running = {
            let shared = lock(&self.shared);
            {
                let mut demand = lock(&self.standby_demand);
                *demand = normalized.clone();
            }
            let (_, running) = self.collect_matching_own_servers(&shared, |slot| {
                slot.is_standby()
                    && self
                        .parts
                        .presets
                        .iter()
                        .find(|preset| preset.id == slot.preset())
                        .is_some_and(|preset| preset.scope == ProcessScope::PerSessionServer && !normalized.contains(&preset.provider))
            });
            running
        };
        for host in undemanded_running {
            host.close_if_standby();
        }
        for preset in &self.parts.presets {
            if preset.scope == ProcessScope::PerSessionServer && normalized.contains(&preset.provider) {
                self.warm_standby_inner(preset, true);
            }
        }
    }

    /// Warms `preset`'s standby if it is a [`ProcessScope::PerSessionServer`] preset currently demanded by an active draft.
    pub(crate) fn warm_demanded_standby(self: &Arc<Self>, preset: &AgentPreset) {
        if preset.scope != ProcessScope::PerSessionServer {
            return;
        }
        if lock(&self.standby_demand).contains(&preset.provider) {
            self.warm_standby_inner(preset, true);
        }
    }

    /// Warms every currently demanded [`ProcessScope::PerSessionServer`] preset that is ready and enabled.
    pub(crate) fn warm_all_demanded_standbys(self: &Arc<Self>) {
        if !self.enabled() || self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let demanded: Vec<String> = lock(&self.standby_demand).iter().cloned().collect();
        if demanded.is_empty() {
            return;
        }
        for preset in &self.parts.presets {
            if preset.scope == ProcessScope::PerSessionServer && demanded.iter().any(|provider| provider == &preset.provider) {
                self.warm_standby_inner(preset, true);
            }
        }
    }

    /// Atomically reserves a live or starting standby of `preset` for `thread`'s accepted turn before `turn/start`
    /// returns its ACK so draft-promotion `client/draftRoute { providers: [] }` does not close it before `claim_standby`,
    /// and pins the preset's current account epoch across workspace admission.
    pub fn reserve_standby(self: &Arc<Self>, preset: &AgentPreset, thread: &ThreadId) -> Option<StandbyReservation> {
        if preset.scope != ProcessScope::PerSessionServer || !self.enabled() || self.stopping.load(Ordering::SeqCst) {
            return None;
        }
        if lock(&self.sessions).get(thread).is_some_and(|session| session.preset.id == preset.id && !session.gone().is_cancelled()) {
            return None;
        }
        let reservation_id = self.next_check.fetch_add(1, Ordering::Relaxed);
        let current_epoch = {
            let _shared = lock(&self.shared);
            if self.may_open(preset).is_err() {
                return None;
            }
            let current_epoch = self.account_epoch(&preset.id);
            let mut hosts = lock(&self.own_servers);
            for slot in hosts.values_mut() {
                if slot.preset() != preset.id {
                    continue;
                }
                match slot {
                    OwnHostSlot::Running(server) => {
                        let mut state = lock(&server.state);
                        if !state.owner.is_standby() {
                            continue;
                        }
                        if server.epoch != current_epoch || server.is_closing() || state.close_requested || state.stopping || state.holds > 0 {
                            continue;
                        }
                        if matches!(state.standby, StandbyState::Ready { .. } | StandbyState::Initializing { waiter: Some(_), .. }) {
                            state.owner = OwnHostOwner::ReservedStandby { thread: thread.clone(), id: reservation_id };
                            break;
                        }
                    }
                    OwnHostSlot::Starting { owner, epoch, stop, standby, .. } => {
                        if !owner.is_standby() || *epoch != current_epoch || stop.is_cancelled() {
                            continue;
                        }
                        if standby.as_ref().is_some_and(|st| st.waiter.is_some()) {
                            *owner = OwnHostOwner::ReservedStandby { thread: thread.clone(), id: reservation_id };
                            break;
                        }
                    }
                }
            }
            lock(&self.reserved_standby_epochs).insert(thread.clone(), (preset.id.clone(), reservation_id, current_epoch));
            current_epoch
        };
        Some(StandbyReservation {
            agents: self.clone(),
            preset_id: preset.id.clone(),
            provider: preset.provider.clone(),
            thread: thread.clone(),
            epoch: current_epoch,
            id: reservation_id,
        })
    }

    /// Atomically claims a standby reserved for `thread` (preferred) or an idle ready/starting standby of `preset` for
    /// `thread` on `expected_epoch`. Never claims ephemeral, logout, or another thread's reserved host.
    fn claim_standby(&self, preset: &AgentPreset, thread: &ThreadId, opening: OpeningId, expected_epoch: u64) -> Option<ClaimedStandby> {
        self.note_session_open_start();
        let mut stale_running = Vec::new();
        let claimed = {
            let _shared = lock(&self.shared);
            if self.may_open(preset).is_err() || !self.is_opening_current(&opening) || self.account_epoch(&preset.id) != expected_epoch {
                return None;
            }
            let mut hosts = lock(&self.own_servers);
            let try_claim = |slot: &mut OwnHostSlot, want_reserved: bool, stale: &mut Vec<Arc<OwnServer>>, opening: &OpeningId| -> Option<ClaimedStandby> {
                if slot.preset() != preset.id {
                    return None;
                }
                match slot {
                    OwnHostSlot::Running(server) => {
                        let mut state = lock(&server.state);
                        let owner_matches = if want_reserved { state.owner.is_reserved_for(thread) } else { state.owner.is_standby() };
                        if !owner_matches {
                            return None;
                        }
                        if server.epoch != expected_epoch || server.is_closing() || state.close_requested || state.stopping {
                            if !want_reserved && !state.close_requested && !state.stopping {
                                stale.push(server.clone());
                            }
                            return None;
                        }
                        if state.holds > 0 {
                            return None;
                        }
                        match std::mem::replace(&mut state.standby, StandbyState::None) {
                            StandbyState::Ready { capabilities, incoming } => {
                                state.owner = OwnHostOwner::Thread(thread.clone());
                                let guard = OpeningHost { server: Some(server.clone()), capabilities };
                                Some(ClaimedStandby::Ready(guard, incoming))
                            }
                            StandbyState::Initializing { waiter: Some(waiter), opening: opening_slot } => {
                                state.owner = OwnHostOwner::Thread(thread.clone());
                                *lock(&opening_slot) = Some(opening.clone());
                                Some(ClaimedStandby::Starting { waiter, stop: None })
                            }
                            other => {
                                state.standby = other;
                                None
                            }
                        }
                    }
                    OwnHostSlot::Starting { owner, epoch, stop, standby, .. } => {
                        let owner_matches = if want_reserved { owner.is_reserved_for(thread) } else { owner.is_standby() };
                        if !owner_matches {
                            return None;
                        }
                        if *epoch != expected_epoch {
                            if !want_reserved {
                                stop.cancel();
                            }
                            return None;
                        }
                        if stop.is_cancelled() {
                            return None;
                        }
                        if let Some(st) = standby.as_mut()
                            && let Some(waiter) = st.waiter.take()
                        {
                            *owner = OwnHostOwner::Thread(thread.clone());
                            *lock(&st.opening) = Some(opening.clone());
                            return Some(ClaimedStandby::Starting { waiter, stop: Some(stop.clone()) });
                        }
                        None
                    }
                }
            };
            let mut result = None;
            for want_reserved in [true, false] {
                for slot in hosts.values_mut() {
                    if let Some(found) = try_claim(slot, want_reserved, &mut stale_running, &opening) {
                        result = Some(found);
                        break;
                    }
                }
                if result.is_some() {
                    break;
                }
            }
            result
        };
        for host in stale_running {
            host.close_if_standby();
        }
        claimed
    }

    /// Opens a [`ProcessScope::PerSessionServer`] thread session by atomically claiming a ready standby or adopting an
    /// in-flight starting standby first, falling back to cold [`Self::open_own_server`] only on transport/start failure
    /// within the same account epoch.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_thread_own_server<'a>(
        self: &Arc<Self>,
        preset: &'a AgentPreset,
        program: &'a Program,
        thread: &ThreadId,
        opening: OpeningId,
        files: Arc<dyn TextFiles>,
        make_open: impl Fn() -> Open<'a>,
        wake: Wake,
        make_on_exit: impl Fn() -> Box<dyn FnOnce() + Send>,
    ) -> Result<OwnedSession, Fault> {
        let start_epoch = lock(&self.reserved_standby_epochs)
            .get(thread)
            .filter(|(preset_id, _, _)| preset_id == &preset.id)
            .map(|(_, _, epoch)| *epoch)
            .unwrap_or_else(|| self.account_epoch(&preset.id));
        if self.account_epoch(&preset.id) != start_epoch {
            return Err(Fault::Start("its start was ended".to_owned()));
        }
        let claimed = self.claim_standby(preset, thread, opening.clone(), start_epoch);
        let had_claim = claimed.is_some();
        let prepared = match claimed {
            Some(ClaimedStandby::Ready(guard, incoming)) => {
                if guard.server().epoch != start_epoch || self.account_epoch(&preset.id) != start_epoch {
                    drop(guard);
                    return Err(Fault::Start("its start was ended".to_owned()));
                }
                Some((guard, incoming))
            }
            Some(ClaimedStandby::Starting { waiter, stop }) => {
                let cancel_on_drop = stop.map(CancellationToken::drop_guard);
                let adopted = waiter.await;
                if let Some(guard) = cancel_on_drop {
                    guard.disarm();
                }
                if self.account_epoch(&preset.id) != start_epoch {
                    if let Ok(Ok((guard, _))) = adopted {
                        drop(guard);
                    }
                    return Err(Fault::Start("its start was ended".to_owned()));
                }
                match adopted {
                    Ok(Ok((guard, incoming))) => {
                        if guard.server().epoch != start_epoch {
                            drop(guard);
                            return Err(Fault::Start("its start was ended".to_owned()));
                        }
                        let valid =
                            self.enabled() && !self.stopping.load(Ordering::SeqCst) && self.is_opening_current(&opening) && !guard.server().is_closing();
                        if valid {
                            Some((guard, incoming))
                        } else {
                            drop(guard);
                            None
                        }
                    }
                    Ok(Err(fault)) if !matches!(fault, Fault::Closed(_) | Fault::Start(_)) => return Err(fault),
                    Ok(Err(_)) | Err(_) => None,
                }
            }
            None => None,
        };
        if let Some((guard, incoming)) = prepared {
            match AgentSession::open_own_server(guard, incoming, files.clone(), make_open(), wake.clone(), make_on_exit()).await {
                Ok(owned) => return Ok(owned),
                Err(Fault::Closed(_) | Fault::Start(_)) => {
                    // Standby exited or closed before opening the session; fall back to cold start if still on the same epoch.
                }
                Err(fault) => return Err(fault),
            }
        }
        if !self.is_opening_current(&opening) || self.stopping.load(Ordering::SeqCst) || !self.enabled() || self.account_epoch(&preset.id) != start_epoch {
            return Err(Fault::Start("its start was ended".to_owned()));
        }
        self.may_open(preset)?;
        if had_claim {
            self.await_thread_stops(thread).await;
            if !self.is_opening_current(&opening) || self.stopping.load(Ordering::SeqCst) || !self.enabled() || self.account_epoch(&preset.id) != start_epoch {
                return Err(Fault::Start("its start was ended".to_owned()));
            }
            self.may_open(preset)?;
        }
        self.open_own_server_in_epoch(
            preset,
            program,
            OwnHostOwner::Thread(thread.clone()),
            Some(opening),
            Some(start_epoch),
            files,
            make_open(),
            wake,
            make_on_exit(),
        )
        .await
    }

    /// Holds one initialized running dedicated server of `preset_id` so `sign_out` can send `logout` on it.
    pub(crate) fn hold_running_own_server(&self, preset_id: &str) -> Option<HostHold> {
        let candidates: Vec<Arc<OwnServer>> = lock(&self.own_servers)
            .values()
            .filter_map(|slot| match slot {
                OwnHostSlot::Running(host) if host.preset == preset_id && !matches!(host.owner(), OwnHostOwner::Logout) => Some(host.clone()),
                _ => None,
            })
            .collect();
        candidates.into_iter().find_map(|host| host.try_hold())
    }

    /// Whether any dedicated server of `preset_id` is currently starting or running.
    pub(crate) fn has_own_server_of(&self, preset_id: &str) -> bool {
        lock(&self.own_servers).values().any(|slot| slot.preset() == preset_id)
    }

    /// Whether any non-standby dedicated server of `preset_id` is currently starting or running.
    pub(crate) fn has_active_own_server_of(&self, preset_id: &str) -> bool {
        lock(&self.own_servers).values().any(|slot| slot.preset() == preset_id && !slot.is_standby())
    }

    /// Awaits every previous server and tracked stop currently in flight for `thread` so replacements never overlap
    /// or accumulate stopping trees, and an abandoned prompt is never reattached while its old host can run it.
    pub(crate) async fn await_thread_stops(&self, thread: &ThreadId) {
        loop {
            let starting_done = self.close_matching_own_servers(false, |slot| slot.is_thread(thread));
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
                    OwnHostSlot::Running(host) if host.is_thread(thread) => Some(host.connection.exited().clone()),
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
                    OwnHostSlot::Starting { preset, owner, stop, done, .. }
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
        drop(self.close_matching_own_servers(false, |slot| slot.is_thread(thread) || slot.is_reserved_for(thread)));
    }

    /// Awaits every start cancellation and tracked stop of `thread`'s dedicated server(s), including `JoinHandle`
    /// completion, so the process tree has exited before its session files are removed.
    pub(crate) async fn await_released_thread_stops(&self, thread: &ThreadId) {
        loop {
            let starting_done = self.close_matching_own_servers(false, |slot| slot.is_thread(thread) || slot.is_reserved_for(thread));
            let (pending, finishing): (Vec<CancellationToken>, Vec<JoinHandle<()>>) = {
                let mut stops = lock(&self.stops);
                stops.retain(|stop| !stop.done.is_cancelled() || !stop.handle.is_finished());
                let mut pending = Vec::new();
                let mut finishing = Vec::new();
                let mut idx = 0;
                while idx < stops.len() {
                    let is_target = stops[idx].owner.as_ref().and_then(OwnHostOwner::thread) == Some(thread);
                    if is_target {
                        if stops[idx].done.is_cancelled() {
                            finishing.push(stops.swap_remove(idx).handle);
                            continue;
                        }
                        pending.push(stops[idx].done.clone());
                    }
                    idx += 1;
                }
                (pending, finishing)
            };
            let held_closing: Vec<CancellationToken> = lock(&self.own_servers)
                .values()
                .filter_map(|slot| match slot {
                    OwnHostSlot::Running(host) if host.is_thread(thread) => Some(host.connection.exited().clone()),
                    _ => None,
                })
                .collect();
            if starting_done.is_empty() && pending.is_empty() && finishing.is_empty() && held_closing.is_empty() {
                return;
            }
            for done in starting_done {
                done.cancelled().await;
            }
            for done in pending {
                done.cancelled().await;
            }
            for handle in finishing {
                let _ = handle.await;
            }
            for exited in held_closing {
                exited.cancelled().await;
            }
        }
    }

    /// Closes every active dedicated server of `thread` superseded by a newer opening, leaving any fresh
    /// `ReservedStandby` for the incoming turn intact.
    pub(crate) fn close_superseded_thread_own_servers(&self, thread: &ThreadId) {
        drop(self.close_matching_own_servers(false, |slot| slot.is_thread(thread)));
    }

    /// Closes every unclaimed idle standby dedicated server of `preset_id` currently starting or running.
    /// Uses atomic [`OwnServer::close_if_standby`] so a concurrent `claim_standby` cannot have its claimed host killed.
    pub(crate) fn close_standby_own_servers(&self, preset_id: &str) -> Vec<CancellationToken> {
        let (starting_done, running) = {
            let shared = lock(&self.shared);
            self.collect_matching_own_servers(&shared, |slot| slot.preset() == preset_id && slot.is_standby())
        };
        for host in running {
            host.close_if_standby();
        }
        starting_done
    }

    /// Awaits every standby start cancellation and tracked standby stop (including actual `JoinHandle` completion)
    /// for `preset_id` so `begin_update` never observes a finished-token-but-unfinished-handle standby stop.
    pub(crate) async fn await_standby_stops(&self, preset_id: &str) {
        loop {
            let starting_done = self.close_standby_own_servers(preset_id);
            let (pending, finishing): (Vec<CancellationToken>, Vec<JoinHandle<()>>) = {
                let mut stops = lock(&self.stops);
                stops.retain(|stop| !stop.done.is_cancelled() || !stop.handle.is_finished());
                let mut pending = Vec::new();
                let mut finishing = Vec::new();
                let mut idx = 0;
                while idx < stops.len() {
                    let is_target = stops[idx].preset.as_deref() == Some(preset_id) && stops[idx].owner.as_ref().is_some_and(OwnHostOwner::is_standby);
                    if is_target {
                        if stops[idx].done.is_cancelled() {
                            finishing.push(stops.swap_remove(idx).handle);
                            continue;
                        }
                        pending.push(stops[idx].done.clone());
                    }
                    idx += 1;
                }
                (pending, finishing)
            };
            let held_closing: Vec<CancellationToken> = lock(&self.own_servers)
                .values()
                .filter_map(|slot| match slot {
                    OwnHostSlot::Running(host) if host.preset == preset_id && host.is_standby() && host.is_closing() => Some(host.connection.exited().clone()),
                    _ => None,
                })
                .collect();
            if starting_done.is_empty() && pending.is_empty() && finishing.is_empty() && held_closing.is_empty() {
                return;
            }
            for done in starting_done {
                done.cancelled().await;
            }
            for done in pending {
                done.cancelled().await;
            }
            for handle in finishing {
                let _ = handle.await;
            }
            for exited in held_closing {
                exited.cancelled().await;
            }
        }
    }
}

enum ClaimedStandby {
    Ready(OpeningHost, mpsc::UnboundedReceiver<Incoming>),
    Starting { waiter: oneshot::Receiver<StandbyPrepared>, stop: Option<CancellationToken> },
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
            temp_dir: cwd.join("tmp"),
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

    /// Account epoch changes (`adopt_sign_in`) and `release_all` must reap any live or starting standby server and
    /// leave no standby behind in `own_servers`.
    #[tokio::test]
    async fn standby_reaped_on_account_epoch_change_and_disable() {
        struct InitProcesses {
            seq: AtomicU64,
            spawns: AtomicU64,
            stdin_closes: AtomicU64,
            events: Mutex<HashMap<ProcessHandle, mpsc::UnboundedSender<ProcessEvent>>>,
            buf: Mutex<HashMap<ProcessHandle, String>>,
        }

        impl InitProcesses {
            fn emit(&self, handle: &ProcessHandle, msg: Value) {
                if let Some(tx) = lock(&self.events).get(handle) {
                    let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                    let _ = tx.send(ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: format!("{msg}\n").into_bytes() });
                }
            }
        }

        #[async_trait]
        impl ProcessManager for InitProcesses {
            async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
                Ok(SpawnedProcess { handle: request.handle, pid: 200 })
            }
            async fn spawn_subscribed(&self, request: SpawnRequest) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
                self.spawns.fetch_add(1, Ordering::SeqCst);
                let (tx, rx) = mpsc::unbounded_channel();
                lock(&self.events).insert(request.handle.clone(), tx);
                Ok((SpawnedProcess { handle: request.handle, pid: 200 }, Box::new(ChannelEvents(rx))))
            }
            fn subscribe(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
                Err(ProcessError::UnknownHandle)
            }
            fn subscribe_holding(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
                Err(ProcessError::UnknownHandle)
            }
            async fn write_stdin(&self, handle: &ProcessHandle, data: Vec<u8>) -> Result<(), ProcessError> {
                let mut lines = Vec::new();
                {
                    let mut map = lock(&self.buf);
                    let entry = map.entry(handle.clone()).or_default();
                    entry.push_str(&String::from_utf8_lossy(&data));
                    while let Some(pos) = entry.find('\n') {
                        let line = entry[..pos].trim().to_owned();
                        entry.drain(..=pos);
                        if !line.is_empty() {
                            lines.push(line);
                        }
                    }
                }
                for line in lines {
                    let msg: Value = serde_json::from_str(&line).expect("jsonrpc");
                    if msg.get("method").and_then(Value::as_str) == Some("initialize") {
                        self.emit(
                            handle,
                            json!({
                                "jsonrpc": "2.0",
                                "id": msg["id"],
                                "result": { "protocolVersion": 1, "agentCapabilities": {} }
                            }),
                        );
                    }
                }
                Ok(())
            }
            fn close_stdin(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
                self.stdin_closes.fetch_add(1, Ordering::SeqCst);
                if let Some(tx) = lock(&self.events).remove(handle) {
                    let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                    let _ = tx.send(ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
                }
                Ok(())
            }
            fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
                Ok(())
            }
            fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
                self.close_stdin(handle)
            }
            fn list(&self) -> Vec<ProcessInfo> {
                Vec::new()
            }
        }

        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = Arc::new(InitProcesses {
            seq: AtomicU64::new(0),
            spawns: AtomicU64::new(0),
            stdin_closes: AtomicU64::new(0),
            events: Mutex::default(),
            buf: Mutex::default(),
        });
        let (agents, preset, cwd) = test_agents(files.clone(), processes.clone());
        let staging = AbsPath::new(cwd.as_path().join("staging-standby-epoch")).expect("staging");
        if let crate::preset::Distribution::Registry { sign_in_files, .. } = &preset.distribution {
            for file in sign_in_files {
                let path = AbsPath::new(staging.as_path().join(file)).expect("sign-in file");
                files.create(path, "new-account".to_owned()).await.unwrap();
            }
        }

        // Prewarm once; repeated calls are idempotent (cap = 1).
        agents.warm_standby(&preset);
        agents.warm_standby(&preset);
        let ready = async {
            loop {
                let is_ready = lock(&agents.own_servers).values().any(|slot| match slot {
                    OwnHostSlot::Running(server) => server.is_standby() && lock(&server.state).initialized,
                    OwnHostSlot::Starting { .. } => false,
                });
                if is_ready {
                    break;
                }
                mixdog_rt::time::sleep(Duration::from_millis(5)).await;
            }
        };
        mixdog_rt::time::timeout(Duration::from_secs(5), ready).await.expect("standby initialized");
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1);

        // Account epoch change (`adopt_sign_in`) bumps epoch and reaps the old standby.
        let epoch_before = agents.account_epoch(&preset.id);
        agents.adopt_sign_in(&preset, &staging).await.expect("adopt_sign_in succeeds");
        assert!(agents.account_epoch(&preset.id) > epoch_before);
        mixdog_rt::time::timeout(Duration::from_secs(5), agents.await_preset_stops(&preset.id)).await.expect("standby reaped on epoch bump");
        assert!(!agents.has_own_server_of(&preset.id));
        assert_eq!(processes.stdin_closes.load(Ordering::SeqCst), 1);

        // Prewarm again after the new epoch, then `release_all` (as on disable) reaps it too.
        agents.warm_standby(&preset);
        let ready_again = async {
            loop {
                let is_ready = lock(&agents.own_servers).values().any(|slot| match slot {
                    OwnHostSlot::Running(server) => server.is_standby() && lock(&server.state).initialized,
                    OwnHostSlot::Starting { .. } => false,
                });
                if is_ready {
                    break;
                }
                mixdog_rt::time::sleep(Duration::from_millis(5)).await;
            }
        };
        mixdog_rt::time::timeout(Duration::from_secs(5), ready_again).await.expect("second standby initialized");
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 2);

        agents.release_all();
        mixdog_rt::time::timeout(Duration::from_secs(5), agents.await_preset_stops(&preset.id)).await.expect("standby reaped on release_all");
        assert!(!agents.has_own_server_of(&preset.id));
        assert_eq!(processes.stdin_closes.load(Ordering::SeqCst), 2);
        agents.shutdown().await;
    }

    /// Reusable fake `ProcessManager` for deterministic standby unit tests: supports held `initialize`,
    /// held `close_stdin` exits, custom `session/new` responses/errors, and live concurrency tracking.
    struct MockStandbyProcesses {
        seq: AtomicU64,
        spawns: AtomicU64,
        stdin_closes: AtomicU64,
        live: AtomicU64,
        max_live: AtomicU64,
        hold_init: AtomicBool,
        init_entered: Notify,
        init_release: Notify,
        hold_exit: AtomicBool,
        exit_entered: Notify,
        session_new_error: Mutex<Option<Value>>,
        events: Mutex<HashMap<ProcessHandle, mpsc::UnboundedSender<ProcessEvent>>>,
        buf: Mutex<HashMap<ProcessHandle, String>>,
    }

    impl MockStandbyProcesses {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                seq: AtomicU64::new(0),
                spawns: AtomicU64::new(0),
                stdin_closes: AtomicU64::new(0),
                live: AtomicU64::new(0),
                max_live: AtomicU64::new(0),
                hold_init: AtomicBool::new(false),
                init_entered: Notify::new(),
                init_release: Notify::new(),
                hold_exit: AtomicBool::new(false),
                exit_entered: Notify::new(),
                session_new_error: Mutex::default(),
                events: Mutex::default(),
                buf: Mutex::default(),
            })
        }

        fn emit(&self, handle: &ProcessHandle, msg: Value) {
            if let Some(tx) = lock(&self.events).get(handle) {
                let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: format!("{msg}\n").into_bytes() });
            }
        }

        fn finish_exit(&self, handle: &ProcessHandle) {
            if let Some(tx) = lock(&self.events).remove(handle) {
                self.live.fetch_sub(1, Ordering::SeqCst);
                let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
            }
        }
    }

    #[async_trait]
    impl ProcessManager for MockStandbyProcesses {
        async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            Ok(SpawnedProcess { handle: request.handle, pid: 300 })
        }
        async fn spawn_subscribed(&self, request: SpawnRequest) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
            let (tx, rx) = mpsc::unbounded_channel();
            if !matches!(&request.command, mixdog_core_api::domain::process::CommandSpec::Argv { program, .. } if program == "fake-agent") {
                let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(1), killed: None } });
                return Ok((SpawnedProcess { handle: request.handle, pid: 300 }, Box::new(ChannelEvents(rx))));
            }
            self.spawns.fetch_add(1, Ordering::SeqCst);
            let now_live = self.live.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_live.fetch_max(now_live, Ordering::SeqCst);
            lock(&self.events).insert(request.handle.clone(), tx);
            Ok((SpawnedProcess { handle: request.handle, pid: 300 }, Box::new(ChannelEvents(rx))))
        }
        fn subscribe(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn subscribe_holding(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        async fn write_stdin(&self, handle: &ProcessHandle, data: Vec<u8>) -> Result<(), ProcessError> {
            let mut lines = Vec::new();
            {
                let mut map = lock(&self.buf);
                let entry = map.entry(handle.clone()).or_default();
                entry.push_str(&String::from_utf8_lossy(&data));
                while let Some(pos) = entry.find('\n') {
                    let line = entry[..pos].trim().to_owned();
                    entry.drain(..=pos);
                    if !line.is_empty() {
                        lines.push(line);
                    }
                }
            }
            for line in lines {
                let msg: Value = serde_json::from_str(&line).expect("jsonrpc");
                match msg.get("method").and_then(Value::as_str) {
                    Some("initialize") => {
                        if self.hold_init.load(Ordering::SeqCst) {
                            self.init_entered.notify_waiters();
                            self.init_release.notified().await;
                        }
                        self.emit(
                            handle,
                            json!({
                                "jsonrpc": "2.0",
                                "id": msg["id"],
                                "result": { "protocolVersion": 1, "agentCapabilities": {} }
                            }),
                        );
                    }
                    Some("session/new") => {
                        if let Some(err) = lock(&self.session_new_error).clone() {
                            self.emit(handle, json!({ "jsonrpc": "2.0", "id": msg["id"], "error": err }));
                        } else {
                            self.emit(handle, json!({ "jsonrpc": "2.0", "id": msg["id"], "result": { "sessionId": "sess-standby-1" } }));
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn close_stdin(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
            self.stdin_closes.fetch_add(1, Ordering::SeqCst);
            if self.hold_exit.load(Ordering::SeqCst) {
                self.exit_entered.notify_waiters();
                let handle = handle.clone();
                // Wait for test signal before emitting process exit.
                // Safety: test drives `finish_all_held_exits` or spawns a waiter.
                let _ = handle;
                return Ok(());
            }
            self.finish_exit(handle);
            Ok(())
        }
        fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
            Ok(())
        }
        fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
            self.finish_exit(handle);
            Ok(())
        }
        fn list(&self) -> Vec<ProcessInfo> {
            Vec::new()
        }
    }

    async fn wait_standby_ready(agents: &Agents) {
        let ready = async {
            loop {
                let is_ready = lock(&agents.own_servers).values().any(|slot| match slot {
                    OwnHostSlot::Running(server) => server.is_standby() && lock(&server.state).initialized,
                    OwnHostSlot::Starting { .. } => false,
                });
                if is_ready {
                    break;
                }
                mixdog_rt::time::sleep(Duration::from_millis(5)).await;
            }
        };
        mixdog_rt::time::timeout(Duration::from_secs(5), ready).await.expect("standby initialized");
    }

    /// Defect 1: reserving a standby before `turn/start` ACKs protects it from draft-promotion
    /// `sync_standby(&[])`, allows `open_thread_own_server` to claim it without a cold spawn, and
    /// releases/reaps it via RAII drop if the turn aborts before claiming.
    #[tokio::test]
    async fn standby_reservation_survives_draft_release_and_drops_cleanly_if_unclaimed() {
        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = MockStandbyProcesses::new();
        let (agents, preset, cwd) = test_agents(files.clone(), processes.clone());
        let program = Program::at("fake-agent");

        // 1. Draft warms standby -> accepted turn reserves it -> draft promotion clears demand -> turn claims it.
        agents.sync_standby(std::slice::from_ref(&preset.provider));
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1);

        let thread_a = ThreadId::from("sess_reserved_claim");
        let reservation = agents.reserve_standby(&preset, &thread_a).expect("standby reserved");
        agents.sync_standby(&[]);
        assert!(agents.has_own_server_of(&preset.id), "draft promotion release must not kill reserved standby");
        assert_eq!(processes.stdin_closes.load(Ordering::SeqCst), 0);

        let opening = agents.begin_opening(thread_a.clone());
        let owned = agents
            .open_thread_own_server(
                &preset,
                &program,
                &thread_a,
                opening.token(),
                files.clone(),
                || Open {
                    preset: &preset,
                    program: &program,
                    cwd: cwd.clone(),
                    definitions: &agents.parts.definitions,
                    stored: None,
                    rules: None,
                    held: None,
                    grants: Arc::default(),
                    handed: None,
                    temp: None,
                },
                Arc::new(|| {}),
                || Box::new(|| {}),
            )
            .await
            .expect("claimed reserved standby");
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1, "must claim reserved standby without cold spawn");
        drop(reservation);
        assert_eq!(processes.stdin_closes.load(Ordering::SeqCst), 0, "dropping reservation after claim must not close thread host");
        drop(owned);
        drop(opening);
        mixdog_rt::time::timeout(Duration::from_secs(5), agents.await_preset_stops(&preset.id)).await.expect("thread A stopped");

        // 2. Unclaimed reservation dropped after draft demand cleared immediately reaps the standby.
        agents.sync_standby(std::slice::from_ref(&preset.provider));
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 2);
        let reservation_b = agents.reserve_standby(&preset, &ThreadId::from("sess_reserved_abort")).expect("standby reserved for B");
        agents.sync_standby(&[]);
        assert!(agents.has_own_server_of(&preset.id));
        drop(reservation_b);
        mixdog_rt::time::timeout(Duration::from_secs(5), agents.await_preset_stops(&preset.id)).await.expect("aborted reservation reaped");
        assert!(!agents.has_own_server_of(&preset.id));

        // 3. Unclaimed reservation dropped while another draft still demands the provider returns it to idle Standby.
        agents.sync_standby(std::slice::from_ref(&preset.provider));
        wait_standby_ready(&agents).await;
        let reservation_c = agents.reserve_standby(&preset, &ThreadId::from("sess_reserved_keep")).expect("standby reserved for C");
        drop(reservation_c);
        assert!(agents.has_own_server_of(&preset.id), "still-demanded standby must return to idle Standby");
        assert!(!agents.has_active_own_server_of(&preset.id), "returned standby must be idle Standby again");
        agents.sync_standby(&[]);
        mixdog_rt::time::timeout(Duration::from_secs(5), agents.await_preset_stops(&preset.id)).await.expect("returned standby reaped");
        agents.shutdown().await;
    }

    /// Defect 2: if the preset's account epoch changes while adopting an in-flight standby, `open_thread_own_server`
    /// must abort with `Fault::Start("its start was ended")` instead of falling through to cold start on the new account.
    #[tokio::test]
    async fn open_thread_own_server_aborts_instead_of_replaying_on_account_epoch_change() {
        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = MockStandbyProcesses::new();
        processes.hold_init.store(true, Ordering::SeqCst);
        let (agents, preset, cwd) = test_agents(files.clone(), processes.clone());
        let staging = AbsPath::new(cwd.as_path().join("staging-epoch-abort")).expect("staging");
        if let crate::preset::Distribution::Registry { sign_in_files, .. } = &preset.distribution {
            for file in sign_in_files {
                files.create(AbsPath::new(staging.as_path().join(file)).expect("file"), "acct-2".to_owned()).await.unwrap();
            }
        }

        let init_entered = processes.init_entered.notified();
        agents.warm_standby(&preset);
        mixdog_rt::time::timeout(Duration::from_secs(5), init_entered).await.expect("standby reached held initialize");
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1);

        let thread = ThreadId::from("sess_epoch_abort");
        let agents_open = agents.clone();
        let preset_open = preset.clone();
        let files_open = files.clone();
        let cwd_open = cwd.clone();
        let open_task = tokio::spawn(async move {
            let program = Program::at("fake-agent");
            let opening = agents_open.begin_opening(thread.clone());
            agents_open
                .open_thread_own_server(
                    &preset_open,
                    &program,
                    &thread,
                    opening.token(),
                    files_open,
                    || Open {
                        preset: &preset_open,
                        program: &program,
                        cwd: cwd_open.clone(),
                        definitions: &agents_open.parts.definitions,
                        stored: None,
                        rules: None,
                        held: None,
                        grants: Arc::default(),
                        handed: None,
                        temp: None,
                    },
                    Arc::new(|| {}),
                    || Box::new(|| {}),
                )
                .await
        });

        // Wait until `claim_standby` promotes the initializing standby to `Thread`.
        mixdog_rt::time::timeout(Duration::from_secs(5), async {
            loop {
                if agents.has_active_own_server_of(&preset.id) {
                    break;
                }
                mixdog_rt::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("standby adopted by thread");

        // Switch account epoch while adopted standby is still initializing, then unblock initialize.
        agents.adopt_sign_in(&preset, &staging).await.expect("adopt_sign_in");
        processes.hold_init.store(false, Ordering::SeqCst);
        processes.init_release.notify_waiters();

        let err = mixdog_rt::time::timeout(Duration::from_secs(5), open_task).await.expect("open finishes").expect("join").err();
        assert!(matches!(err, Some(Fault::Start(ref msg)) if msg == "its start was ended"), "expected epoch abort, got: {err:?}");
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1, "must not cold-spawn on the new account epoch");
        agents.shutdown().await;
    }

    /// Defect 3: `OwnServer::close_if_standby` checks ownership atomically under `server.state`, so a release racing
    /// `claim_standby` never kills an already-claimed thread host.
    #[tokio::test]
    async fn close_if_standby_is_noop_after_host_claimed_for_thread() {
        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = MockStandbyProcesses::new();
        let (agents, preset, _) = test_agents(files, processes.clone());

        agents.warm_standby(&preset);
        wait_standby_ready(&agents).await;

        let server = lock(&agents.own_servers)
            .values()
            .find_map(|slot| match slot {
                OwnHostSlot::Running(server) if server.preset == preset.id => Some(server.clone()),
                _ => None,
            })
            .expect("running standby server");

        let thread = ThreadId::from("sess_claim_race");
        let opening = agents.begin_opening(thread.clone());
        let epoch = agents.account_epoch(&preset.id);
        let claimed = agents.claim_standby(&preset, &thread, opening.token(), epoch).expect("claim succeeds");
        assert!(matches!(claimed, ClaimedStandby::Ready(..)));

        assert!(!server.close_if_standby(), "close_if_standby must refuse to close a claimed thread host");
        assert!(!server.is_closing(), "claimed thread host must remain open");
        assert_eq!(processes.stdin_closes.load(Ordering::SeqCst), 0);

        drop(claimed);
        drop(opening);
        agents.shutdown().await;
    }

    /// Defect 4: `await_standby_stops` awaits actual `TrackedStop::handle` completion so `prepare_update` succeeds
    /// immediately after reaping standby, and `begin_update` holds `slots` across usage checks so `warm_standby`
    /// cannot race `Step::Updating`.
    #[tokio::test]
    async fn prepare_update_reaps_standby_and_succeeds_without_handle_race_or_toctou() {
        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = MockStandbyProcesses::new();
        let (agents, preset, _) = test_agents(files, processes.clone());

        agents.warm_standby(&preset);
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1);

        let (step_tx, _step_rx) = tokio::sync::watch::channel(crate::upkeep::Step::Checking);
        let (done_tx, done_rx) = tokio::sync::watch::channel(false);
        lock(&agents.slots).get_mut(&preset.id).expect("slot").running = Some(crate::upkeep::Running::for_test(step_tx, CancellationToken::new(), done_rx));

        // While a `Starting` program guard is held, `begin_update` must refuse.
        let held = agents.hold_program(&preset);
        assert!(!agents.begin_update(&preset, 1), "begin_update must refuse while slot.starting > 0");
        drop(held);

        // `prepare_update` reaps the idle standby, awaits its actual `JoinHandle`, and enters `Step::Updating`.
        assert!(agents.prepare_update(&preset, 1).await, "prepare_update must succeed once standby stop handle completes");
        assert_eq!(lock(&agents.slots).get(&preset.id).and_then(crate::upkeep::Slot::running_step), Some(crate::upkeep::Step::Updating));
        assert!(!agents.has_own_server_of(&preset.id));

        // While `Step::Updating` is active, `warm_standby` must not spawn a server underneath the update.
        agents.warm_standby(&preset);
        assert!(!agents.has_own_server_of(&preset.id));
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1);
        // The stand-in check ends as a cancelled one does: shutdown waits each running check out.
        drop(done_tx);
        agents.shutdown().await;
    }

    /// Defect 5: rapid standby toggle off -> on -> off -> on serializes the replacement spawn behind the prior
    /// standby's teardown so concurrent live standby trees never exceed 1.
    #[tokio::test]
    async fn rapid_standby_toggle_serializes_behind_prior_stop_and_keeps_cap_one() {
        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = MockStandbyProcesses::new();
        processes.hold_exit.store(true, Ordering::SeqCst);
        let (agents, preset, _) = test_agents(files, processes.clone());

        agents.sync_standby(std::slice::from_ref(&preset.provider));
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1);
        assert_eq!(processes.max_live.load(Ordering::SeqCst), 1);

        // Toggle OFF: close_stdin fires, process exit is held in `self.stops`.
        let exit_entered = processes.exit_entered.notified();
        agents.sync_standby(&[]);
        mixdog_rt::time::timeout(Duration::from_secs(5), exit_entered).await.expect("first standby closing");

        // Rapidly toggle ON -> OFF -> ON while the first standby is still stopping.
        agents.sync_standby(std::slice::from_ref(&preset.provider));
        agents.sync_standby(&[]);
        agents.sync_standby(std::slice::from_ref(&preset.provider));
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1, "replacement standby must wait for prior standby stop before spawning");
        assert_eq!(processes.max_live.load(Ordering::SeqCst), 1);

        // Now let the first standby exit; the queued replacement spawns and initializes without overlapping.
        processes.hold_exit.store(false, Ordering::SeqCst);
        let held_handles: Vec<ProcessHandle> = lock(&processes.events).keys().cloned().collect();
        for handle in held_handles {
            processes.finish_exit(&handle);
        }
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 2);
        assert_eq!(processes.max_live.load(Ordering::SeqCst), 1, "concurrent live standby trees must never exceed 1");
        agents.shutdown().await;
    }

    /// Defect 6: an RPC refusal on `session/new` (such as `AUTH_REQUIRED` or invalid params) must be returned
    /// directly without falling back to a cold `open_own_server` retry even though `OpeningHost::drop` closes the server.
    #[tokio::test]
    async fn open_thread_own_server_does_not_retry_rpc_refusal_as_cold_start() {
        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = MockStandbyProcesses::new();
        *lock(&processes.session_new_error) = Some(json!({ "code": crate::agents::AUTH_REQUIRED, "message": "sign in required" }));
        let (agents, preset, cwd) = test_agents(files.clone(), processes.clone());
        let program = Program::at("fake-agent");

        agents.warm_standby(&preset);
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1);

        let thread = ThreadId::from("sess_rpc_refusal");
        let opening = agents.begin_opening(thread.clone());
        let result = agents
            .open_thread_own_server(
                &preset,
                &program,
                &thread,
                opening.token(),
                files,
                || Open {
                    preset: &preset,
                    program: &program,
                    cwd: cwd.clone(),
                    definitions: &agents.parts.definitions,
                    stored: None,
                    rules: None,
                    held: None,
                    grants: Arc::default(),
                    handed: None,
                    temp: None,
                },
                Arc::new(|| {}),
                || Box::new(|| {}),
            )
            .await;

        let err = result.err();
        assert!(matches!(err, Some(Fault::Rpc(ref rpc)) if rpc.code == crate::agents::AUTH_REQUIRED), "expected Fault::Rpc, got: {err:?}");
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1, "RPC refusal must not trigger a cold retry spawn");
        drop(opening);
        agents.shutdown().await;
    }

    /// Defect 7: `Agents` remembers demanded draft providers and automatically warms `PerSessionServer` standbys
    /// when ACP is enabled (`status`), when readiness reaches `Ready`, and after sign-in (`adopt_sign_in`).
    #[tokio::test]
    async fn demanded_standby_warms_on_ready_enable_and_sign_in() {
        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = MockStandbyProcesses::new();
        let enabled = Arc::new(AtomicBool::new(false));
        let cwd = std::env::current_dir().expect("cwd");
        let presets = crate::preset::builtin();
        let preset = presets.iter().find(|p| p.id == "antigravity").expect("antigravity preset").clone();
        let agents = Agents::new(AgentsParts {
            presets,
            processes: processes.clone(),
            files: files.clone(),
            fit: crate::mcp::in_process_fit(),
            probe_cwd: cwd.clone(),
            data_dir: cwd.clone(),
            temp_dir: cwd.join("tmp"),
            definitions: cwd.clone(),
            refusals: Arc::new(NoRefusals),
            registry: None,
            mcp_bridge: None,
            enabled: {
                let enabled = enabled.clone();
                Arc::new(move || enabled.load(Ordering::SeqCst))
            },
            changed: Arc::new(|| {}),
            env: Arc::new(|_| None),
        });
        let staging = AbsPath::new(cwd.join("staging-demand-rewarm")).expect("staging");
        if let crate::preset::Distribution::Registry { sign_in_files, .. } = &preset.distribution {
            for file in sign_in_files {
                files.create(AbsPath::new(staging.as_path().join(file)).expect("file"), "acct-new".to_owned()).await.unwrap();
            }
        }

        // Demand recorded while disabled and not ready -> no spawn yet.
        agents.sync_standby(std::slice::from_ref(&preset.provider));
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 0);

        // Once enabled and Ready, `status()` automatically warms the remembered demanded standby.
        {
            let mut slots = lock(&agents.slots);
            let slot = slots.entry(preset.id.clone()).or_default();
            slot.readiness = Some(Readiness::Ready { version: "1.5.2".into(), models: crate::session::Models::default() });
            slot.program = Some(Program::at("fake-agent"));
        }
        enabled.store(true, Ordering::SeqCst);
        let _ = agents.status();
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1, "enabling ACP must warm demanded standby");

        // After `adopt_sign_in`, the old-epoch standby is reaped and a fresh new-epoch standby warms automatically.
        let epoch_before = agents.account_epoch(&preset.id);
        agents.adopt_sign_in(&preset, &staging).await.expect("adopt_sign_in");
        assert!(agents.account_epoch(&preset.id) > epoch_before);
        mixdog_rt::time::timeout(Duration::from_secs(5), async {
            loop {
                let new_epoch_ready = lock(&agents.own_servers).values().any(|slot| match slot {
                    OwnHostSlot::Running(server) => {
                        server.preset == preset.id && server.is_standby() && server.epoch > epoch_before && lock(&server.state).initialized
                    }
                    OwnHostSlot::Starting { .. } => false,
                });
                if new_epoch_ready {
                    break;
                }
                mixdog_rt::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("new-epoch standby warmed after adopt_sign_in");
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 2);
        agents.shutdown().await;
    }

    #[tokio::test]
    async fn admission_epoch_switch_aborts_and_account_left_or_refused_releases_standby() {
        let _ = mixdog_rt::testing::tokens();
        let files = Arc::new(MemFiles::default());
        let processes = MockStandbyProcesses::new();
        let (agents, preset, cwd) = test_agents(files.clone(), processes.clone());
        let staging = AbsPath::new(cwd.as_path().join("staging-admission-epoch")).expect("staging");
        if let crate::preset::Distribution::Registry { sign_in_files, .. } = &preset.distribution {
            for file in sign_in_files {
                files.create(AbsPath::new(staging.as_path().join(file)).expect("file"), "acct-switched".to_owned()).await.unwrap();
            }
        }
        let program = Program::at("fake-agent");

        // 1. Account switch during workspace admission (after reserve_standby, before open_thread_own_server)
        //    must abort without cold-starting a server on the new account.
        agents.sync_standby(std::slice::from_ref(&preset.provider));
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1);

        let thread = ThreadId::from("sess_admission_epoch");
        let reservation = agents.reserve_standby(&preset, &thread).expect("standby reserved");
        agents.sync_standby(&[]);
        agents.adopt_sign_in(&preset, &staging).await.expect("adopt_sign_in");
        mixdog_rt::time::timeout(Duration::from_secs(5), agents.await_preset_stops(&preset.id)).await.expect("retired reserved standby stopped");

        let opening = agents.begin_opening(thread.clone());
        let err = agents
            .open_thread_own_server(
                &preset,
                &program,
                &thread,
                opening.token(),
                files.clone(),
                || Open {
                    preset: &preset,
                    program: &program,
                    cwd: cwd.clone(),
                    definitions: &agents.parts.definitions,
                    stored: None,
                    rules: None,
                    held: None,
                    grants: Arc::default(),
                    handed: None,
                    temp: None,
                },
                Arc::new(|| {}),
                || Box::new(|| {}),
            )
            .await
            .err();
        assert!(matches!(err, Some(Fault::Start(_))), "admission-window epoch change must abort instead of cold-starting: {err:?}");
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 1, "must not spawn on the switched account");
        drop(opening);
        drop(reservation);

        // 2. AccountEvent::Left immediately releases a warm standby even while draft demand remains.
        agents.sync_standby(std::slice::from_ref(&preset.provider));
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 2);
        agents.account_left(&preset.id, crate::agents::AccountEvent::Left);
        mixdog_rt::time::timeout(Duration::from_secs(5), agents.await_preset_stops(&preset.id)).await.expect("standby released on AccountEvent::Left");
        assert!(!agents.has_own_server_of(&preset.id));

        // 3. Account refusal (`refused`) immediately releases a warm standby.
        agents.sync_standby(std::slice::from_ref(&preset.provider));
        wait_standby_ready(&agents).await;
        assert_eq!(processes.spawns.load(Ordering::SeqCst), 3);
        agents.refused(&preset, "account refused").await;
        mixdog_rt::time::timeout(Duration::from_secs(5), agents.await_preset_stops(&preset.id)).await.expect("standby released on refused");
        assert!(!agents.has_own_server_of(&preset.id));

        agents.shutdown().await;
    }
}
