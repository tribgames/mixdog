//! Prewarmed standby servers of a [`ProcessScope::PerSessionServer`] preset: warmed for an open draft, reserved for an
//! accepted turn, claimed (or adopted mid-start) by the thread's session open, and released when no longer demanded.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_protocol::ThreadId;
use mixdog_rt::TaskClass;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::OpeningHost;
use super::OwnHostOwner;
use super::OwnHostSlot;
use super::OwnServer;
use super::StandbyPrepared;
use super::StandbyState;
use super::StartingCleanup;
use super::State;
use super::close_connection;
use super::forget_on_exit;
use super::is_standby_stop_of;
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

pub(crate) struct StartingStandby {
    waiter: Option<oneshot::Receiver<StandbyPrepared>>,
    opening: Arc<Mutex<Option<OpeningId>>>,
}

impl Agents {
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
                let abandoned = agents.standby_abandoned(&current_owner, &claimed_opening, require_demand, &preset_owned.provider);
                if stop.is_cancelled() || tell.is_closed() || agents.account_epoch(&preset_owned.id) != epoch || abandoned {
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
                let abandoned = agents.standby_abandoned(&current_owner, &claimed_opening, require_demand, &preset_owned.provider);
                let fault = if stop.is_cancelled() || tell.is_closed() || agents.account_epoch(&preset_owned.id) != epoch || abandoned {
                    Some(Fault::Start("its start was ended".to_owned()))
                } else {
                    agents.may_open(&preset_owned).err()
                };
                if let Some(fault) = fault {
                    agents.track_owned_stop(
                        preset_owned.id.clone(),
                        current_owner,
                        "acp.standby.rejected",
                        close_connection(connection.clone(), Some(agents.server_grace(0))),
                    );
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
                        grace: Some(agents.server_grace(1)),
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
            forget_on_exit(&agents, id, &connection);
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
                let abandoned = agents.standby_abandoned(&state.owner, &claimed_opening, require_demand, &preset_owned.provider);
                let invalid = server.is_closing()
                    || state.close_requested
                    || state.stopping
                    || agents.account_epoch(&preset_owned.id) != epoch
                    || agents.may_open(&preset_owned).is_err()
                    || abandoned;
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
            let (pending, finishing) = self.take_stops(|stop| is_standby_stop_of(stop, preset_id));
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
    pub(super) fn claim_standby(&self, preset: &AgentPreset, thread: &ThreadId, opening: OpeningId, expected_epoch: u64) -> Option<ClaimedStandby> {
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

    /// Whether a standby's start lost its reason: the opening that claimed it ended, or an idle standby warmed for a
    /// draft (`require_demand`) is no longer demanded.
    fn standby_abandoned(&self, owner: &OwnHostOwner, opening: &Mutex<Option<OpeningId>>, require_demand: bool, provider: &str) -> bool {
        let opening_ended = matches!(owner, OwnHostOwner::Thread(_)) && lock(opening).as_ref().is_some_and(|token| !self.is_opening_current(token));
        let demand_dropped = require_demand && owner.is_standby() && !lock(&self.standby_demand).contains(provider);
        opening_ended || demand_dropped
    }
}

pub(super) enum ClaimedStandby {
    Ready(OpeningHost, mpsc::UnboundedReceiver<Incoming>),
    Starting { waiter: oneshot::Receiver<StandbyPrepared>, stop: Option<CancellationToken> },
}
