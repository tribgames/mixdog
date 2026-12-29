//! The core's feed (P §6, SPEC §4.2 R4, RL §5.1): one [`CoreFeed`] per thread, the app feed
//! and every scoped feed.
//!
//! A feed holds its byte-bounded ring, its current view, its subscriber lanes and its snapshot
//! flights under one `std::sync::Mutex` that belongs to that feed alone, so nothing one feed
//! does (a slow or lagged consumer, a snapshot encode, a replay) can delay another feed's
//! publish or attach. The snapshot encode runs after the lock is released,
//! on cpu-interactive, single-flighted per
//! `(S, window)` ([`snapshot`]). Lanes never wait: a full connection budget lags the lane
//! (P §6.5) and the writer later recovers it through the same [`FeedSource::attach`].
//!
//! The attach algorithm is the one of `mixdog_core_api::feed` (open and recovery share it):
//! under the lock read `(view, S, ring)`; replay `(resumeFrom.seq, S]` when P §6.3 conditions
//! 1–4 hold (and, for a phone's lane, the frames are no more bytes than the window's last snapshot), else push a snapshot slot holding the recovery reservation or `maxSnapshotBytes`
//! reserved now, or lag the lane when the budget lacks it; register the lane at `S`. So the
//! wire order per lane is response → replay frames or snapshot at `S` → frames from `S + 1`.

mod ring;
mod scoped;
mod snapshot;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;

use bytes::Bytes;

use mixdog_core_api::error::CoreError;
use mixdog_core_api::feed::AttachDecision;
use mixdog_core_api::feed::AttachMode;
use mixdog_core_api::feed::AttachRequest;
use mixdog_core_api::feed::AttachStart;
use mixdog_core_api::feed::Feed;
use mixdog_core_api::feed::FeedFrame;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::FeedSource;
use mixdog_core_api::feed::FeedView;
use mixdog_core_api::feed::Grant;
use mixdog_core_api::feed::GrantAsk;
use mixdog_core_api::feed::GrantFence;
use mixdog_core_api::feed::Held;
use mixdog_core_api::feed::PublishError;
use mixdog_core_api::feed::ResumeFrom;
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::FeedEpoch;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::sink::Lane;
use mixdog_core_api::sink::SlotFill;
use mixdog_core_api::sink::SnapshotSlot;
use mixdog_rt::CancellationToken;
use mixdog_rt::CpuInteractive;
use mixdog_rt::LaneToken;

pub use self::scoped::CoreScopedFeeds;

use self::ring::DeliveredEntry;
use self::ring::PositionedEntry;
use self::ring::Ring;
use self::snapshot::Flight;
use self::snapshot::Lead;
use self::snapshot::SnapshotCache;

/// Most recently detached positioned grants retained per feed for short-drop replay.
const MAX_DETACHED_GRANTS: usize = 16;

/// The per-feed limits of SPEC §3.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedLimits {
    /// `ringBytes`: 4 MiB per thread feed, 1 MiB for the app feed.
    pub ring_bytes: usize,
    /// `maxSnapshotBytes`: the reservation of every snapshot slot and the per-feed
    /// budget for cached completed encodings.
    pub max_snapshot_bytes: usize,
}

/// A feed: ring, view and subscriber lanes under one per-feed lock.
pub struct CoreFeed {
    shared: Arc<Shared>,
}

struct Shared {
    id: FeedId,
    epoch: FeedEpoch,
    /// The ordered class ([`FeedSource::ordered`]).
    ordered: bool,
    max_snapshot_bytes: usize,
    cpu: CpuInteractive,
    on_last_detach: Option<Arc<dyn Fn() + Send + Sync>>,
    state: Mutex<State>,
}

struct State {
    seq: u64,
    view: Arc<dyn FeedView>,
    /// The seq the view describes: `seq` unless the latest frames were published deferred ([`Feed::publish_deferred`]).
    view_seq: u64,
    ring: Ring,
    /// A client has attached in this epoch, so one may hold a position of it to resume from. Until then the frames the view
    /// already describes have no reader (an attach is served the view and the frames after it), and the ring keeps none of
    /// them: a session nobody watches, a delegated agent's, would otherwise hold a full ring for as long as it is loaded.
    watched: bool,
    /// The connections whose subscription that was not positioned ended, but for those that hold a positioned one since (a
    /// new thread's subscription gives way to the window's): their clients may come back to resume from a frame's plain form.
    plain_left: HashSet<Option<ConnectionId>>,
    /// Monotonic id assigned to each recorded unit delivery (starts at 1).
    next_deliver_id: u64,
    subs: HashMap<SubscriptionId, Subscriber>,
    /// Recently detached positioned subscriptions, kept so a reconnecting phone can replay from its prior grant.
    detached: VecDeque<(SubscriptionId, PositionedGrant)>,
    snapshots: SnapshotCache,
    /// Set by [`CoreFeed::close`]: the answer to every later attach.
    closed: Option<CoreError>,
}

impl State {
    /// Lets go of what the ring holds of the frames the view describes and no client can resume from.
    fn release_described(&mut self) {
        if !self.watched {
            self.ring.drop_through(self.view_seq);
        } else if self.plain_left.is_empty() && self.subs.values().all(|subscriber| subscriber.positioned.is_some()) {
            self.ring.drop_plain(self.view_seq);
        }
    }
}

#[derive(Clone)]
struct PositionedGrant {
    grant: Grant,
    /// Deliveries with `id < floor_deliver_id` were already accounted for when `grant.version` was installed or rested.
    floor_deliver_id: u64,
    /// Grant state immediately before the first `extend_tail` at each `seq` under `grant.version`.
    history: VecDeque<(u64, Grant)>,
}

impl PositionedGrant {
    fn fresh(grant: Grant, floor_deliver_id: u64) -> Self {
        Self { grant, floor_deliver_id, history: VecDeque::new() }
    }

    fn reset(&mut self, grant: Grant, floor_deliver_id: u64) {
        self.grant = grant;
        self.floor_deliver_id = floor_deliver_id;
        self.history.clear();
    }

    fn record_before_extend(&mut self, seq: u64, min_retained_seq: u64) {
        while self.history.front().is_some_and(|(s, _)| *s < min_retained_seq) {
            self.history.pop_front();
        }
        if self.history.back().is_none_or(|(s, _)| *s < seq) {
            self.history.push_back((seq, self.grant.clone()));
        }
    }

    fn grant_before(&self, seq: u64) -> Grant {
        self.history.iter().find(|(s, _)| *s >= seq).map_or_else(|| self.grant.clone(), |(_, g)| g.clone())
    }
}

struct Subscriber {
    lane: Arc<dyn Lane>,
    window: Window,
    /// The position its lane was attached at: what the lane carries is the replay or the snapshot of that attach, and
    /// every frame after this seq.
    since: u64,
    /// What a positioned subscription holds: each transcript frame is delivered in the form this decides.
    positioned: Option<PositionedGrant>,
}

/// A snapshot slot to hand to its flight once the feed lock is released.
struct PendingSnapshot {
    slot: SnapshotSlot,
    flight: Arc<Flight>,
    /// Present when this attach leads the flight and must submit the encode.
    encode: Option<Encode>,
}

/// A snapshot slot that hands its lane the view's delivery-time form of the frame ([FeedView::at_delivery]):
/// what depends on delivery time is set on the copy each lane gets, not on the shared encoding.
struct Delivered {
    slot: SnapshotSlot,
    /// The lane, when it is told the snapshot's size ([`Lane::snapshot_is`]).
    lane: Option<Arc<dyn Lane>>,
    view: Arc<dyn FeedView>,
    /// The version the grant this snapshot installs took, for a positioned subscription.
    version: Option<u64>,
}

impl SlotFill for Delivered {
    fn fill(self: Box<Self>, frame: Bytes) {
        let Delivered { slot, lane, view, version } = *self;
        let frame = view.at_delivery(frame);
        let frame = match version {
            Some(version) => view.at_window_version(frame, version),
            None => frame,
        };
        if let Some(lane) = lane {
            lane.snapshot_is(frame.len());
        }
        slot.fill(frame);
    }
}

struct Encode {
    view: Arc<dyn FeedView>,
    at: FeedPosition,
    window: Window,
}

impl CoreFeed {
    /// An empty feed (seq 0) of producer instance `epoch`, whose read model is `view`.
    /// `cpu` runs its snapshot encodes.
    pub fn new(id: FeedId, epoch: FeedEpoch, view: Arc<dyn FeedView>, limits: FeedLimits, cpu: CpuInteractive) -> Self {
        Self::with_options(id, epoch, view, limits, cpu, false, None)
    }

    /// [`Self::new`] with `on_last_detach` invoked once the last attached subscriber detaches.
    pub fn new_watching_detach(
        id: FeedId,
        epoch: FeedEpoch,
        view: Arc<dyn FeedView>,
        limits: FeedLimits,
        cpu: CpuInteractive,
        on_last_detach: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self::with_options(id, epoch, view, limits, cpu, false, Some(on_last_detach))
    }

    /// [`Self::new`] for a feed of the ordered class: its subscribers' lanes never drop an event.
    pub fn new_ordered(id: FeedId, epoch: FeedEpoch, view: Arc<dyn FeedView>, limits: FeedLimits, cpu: CpuInteractive) -> Self {
        Self::with_options(id, epoch, view, limits, cpu, true, None)
    }

    fn with_options(
        id: FeedId,
        epoch: FeedEpoch,
        view: Arc<dyn FeedView>,
        limits: FeedLimits,
        cpu: CpuInteractive,
        ordered: bool,
        on_last_detach: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                id,
                epoch,
                ordered,
                max_snapshot_bytes: limits.max_snapshot_bytes,
                cpu,
                on_last_detach,
                state: Mutex::new(State {
                    seq: 0,
                    view,
                    view_seq: 0,
                    ring: Ring::new(limits.ring_bytes),
                    watched: false,
                    plain_left: HashSet::new(),
                    next_deliver_id: 1,
                    subs: HashMap::new(),
                    detached: VecDeque::new(),
                    snapshots: SnapshotCache::new(limits.max_snapshot_bytes),
                    closed: None,
                }),
            }),
        }
    }

    pub fn subscribers(&self) -> usize {
        self.shared.lock().subs.len()
    }

    /// Ends the feed with its owner (thread unload or close): every later attach answers
    /// `reason`, and every subscription is removed and its lane closed.
    pub fn close(&self, reason: CoreError) {
        let subs = {
            let mut state = self.shared.lock();
            state.closed = Some(reason);
            state.detached.clear();
            state.snapshots.clear();
            let seq = state.seq;
            state.ring.rest(seq);
            std::mem::take(&mut state.subs)
        };
        for subscriber in subs.into_values() {
            subscriber.lane.close();
        }
    }

    #[cfg(test)]
    fn ring_held(&self) -> usize {
        self.shared.lock().ring.held()
    }

    #[cfg(test)]
    fn snapshots_held(&self) -> usize {
        self.shared.lock().snapshots.held()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Replays `(resume.seq, S]` into `lane` when P §6.3 conditions 1–3 hold and the frames'
    /// bytes fit the connection's free event budget (condition 4).
    fn replay(&self, state: &State, lane: &dyn Lane, resume: &ResumeFrom, window: &Window) -> bool {
        if resume.position.epoch != self.epoch || resume.window != *window || matches!(window, Window::Positioned(_)) {
            return false;
        }
        let Some(replay) = state.ring.after(resume.position.seq, state.seq) else {
            return false;
        };
        if outgrown(state, lane, window, replay.bytes) {
            return false;
        }
        let Ok(mut reservation) = lane.try_reserve(replay.bytes) else {
            return false;
        };
        for frame in replay {
            let bytes = frame.for_lane(lane, None);
            let part = reservation.split(bytes.len()).expect("the reservation holds the replay's byte sum");
            lane.push(part, bytes.clone());
        }
        true
    }

    /// Replays missed positioned frames `(resume.seq, S]` and unit deliveries `[resume.seq, S]`
    /// into `lane`, continuing the prior subscription's grant when it and the ring still cover the gap.
    fn replay_positioned(&self, state: &State, lane: &dyn Lane, resume: &ResumeFrom, window: &Window) -> Option<(PositionedGrant, usize)> {
        if resume.position.epoch != self.epoch || resume.window != *window || !matches!(window, Window::Positioned(_)) {
            return None;
        }
        let positioned = resume.positioned.as_ref()?;
        let retained = state
            .subs
            .get(&positioned.subscription_id)
            .and_then(|sub| sub.positioned.as_ref())
            .or_else(|| state.detached.iter().rev().find(|(id, _)| *id == positioned.subscription_id).map(|(_, g)| g))?;
        if retained.grant.version != positioned.window_version {
            return None;
        }
        let after = resume.position.seq;
        let entries = state.ring.positioned_after(after, state.seq, retained.floor_deliver_id)?;
        let mut grant = retained.grant_before(after);
        let mut new_history = VecDeque::new();
        let mut frames = Vec::new();
        let mut tail = 0;
        for entry in entries {
            match entry {
                PositionedEntry::Frame(frame) => {
                    frames.push(frame.for_grant(Some(&grant)).clone());
                    tail = 0;
                }
                PositionedEntry::Deliver(delivered) if delivered.id >= retained.floor_deliver_id => {
                    let Some(held) = grant.held(delivered.lineage, delivered.ordinal) else { continue };
                    let bytes = match held {
                        Held::Tail => {
                            let bytes = delivered.insert.as_ref()?.clone();
                            if new_history.back().is_none_or(|(s, _)| *s < delivered.seq) {
                                new_history.push_back((delivered.seq, grant.clone()));
                            }
                            grant.extend_tail(delivered.ordinal, &delivered.position, delivered.after.as_deref());
                            bytes
                        }
                        Held::Range => delivered.replace.as_ref()?.clone(),
                    };
                    frames.push(bytes);
                    tail += 1;
                }
                PositionedEntry::Deliver(_) => {}
            }
        }
        if outgrown(state, lane, window, frames.iter().map(Bytes::len).sum()) || !push_all(lane, frames) {
            return None;
        }
        Some((PositionedGrant { grant, floor_deliver_id: retained.floor_deliver_id, history: new_history }, tail))
    }

    /// Submits the leader's encode to cpu-interactive. The job owns the flight's [`Lead`]:
    /// a job that never runs fails the flight, lagging its parked lanes for recovery.
    fn encode(self: &Arc<Self>, flight: Arc<Flight>, job: Encode) {
        let lead = Lead::new(flight);
        let shared = Arc::downgrade(self);
        let _ = self.cpu.submit(&CancellationToken::new(), move |lane| {
            let frame = job.view.encode_snapshot(lane, job.at, &job.window);
            let waiting = {
                let shared = shared.upgrade();
                let mut state = shared.as_ref().map(|shared| shared.lock());
                // Account for the ready flight before another attach can find it.
                let (flight, waiting) = lead.finish(frame.clone());
                if let Some(state) = &mut state {
                    state.snapshots.retain_completed(&job.window, &flight, frame.len());
                }
                waiting
            };
            for slot in waiting {
                slot.fill(frame.clone());
            }
        });
    }
}

impl FeedSource for CoreFeed {
    fn feed_id(&self) -> FeedId {
        self.shared.id.clone()
    }

    fn position(&self) -> FeedPosition {
        let seq = self.shared.lock().seq;
        FeedPosition { epoch: self.shared.epoch.clone(), seq }
    }

    fn attach(&self, req: AttachRequest) -> Result<AttachDecision, CoreError> {
        let shared = &self.shared;
        let mut state = shared.lock();
        let seq = state.seq;
        let mut decision = AttachDecision { mode: AttachMode::Snapshot, epoch: shared.epoch.clone(), start_seq: seq + 1, live_seq: seq + 1, replay_tail: None };
        let mut replayed_positioned = None;
        let (lane, window, reservation) = match req.start {
            AttachStart::Open { lane, window, resume_from } => {
                if let Some(reason) = &state.closed {
                    return Err(reason.clone());
                }
                if let Some(resume) = &resume_from {
                    if matches!(window, Window::Positioned(_)) {
                        if let Some((positioned, tail)) = shared.replay_positioned(&state, lane.as_ref(), resume, &window) {
                            decision.mode = AttachMode::Replay;
                            decision.start_seq = resume.position.seq + 1;
                            decision.replay_tail = Some(tail);
                            replayed_positioned = Some(positioned);
                        }
                    } else if shared.replay(&state, lane.as_ref(), resume, &window) {
                        decision.mode = AttachMode::Replay;
                        decision.start_seq = resume.position.seq + 1;
                    }
                }
                (lane, window, None)
            }
            AttachStart::Recover { reservation } => {
                let Some(subscriber) = state.subs.get(&req.sub) else {
                    return Err(CoreError::ConnectionClosed);
                };
                (subscriber.lane.clone(), subscriber.window.clone(), Some(reservation))
            }
        };
        let mut pending = None;
        // On snapshot (first attach, fallback, or lag recovery), install the view's first grant at a never-repeated
        // version. On positioned replay, keep the continued grant from `replay_positioned`.
        let positioned = if let Some(replayed) = replayed_positioned {
            Some(replayed)
        } else {
            matches!(window, Window::Positioned(_)).then(|| {
                let ask = state.view.first_grant(&window).unwrap_or(GrantAsk { lineage: 0, ranges: Vec::new(), tail_from: None });
                // A subscription's window version never repeats: a lane recovered at a seq its grant already took a
                // version of takes the next one, and no demand made of an earlier grant names it.
                let version = match state.subs.get(&req.sub).and_then(|held| held.positioned.as_ref()) {
                    Some(held) => state.view_seq.max(held.grant.version + 1),
                    None => state.view_seq,
                };
                PositionedGrant::fresh(ask.granted(version), state.next_deliver_id)
            })
        };
        let version = positioned.as_ref().map(|p| p.grant.version);
        let positioned_on = positioned.as_ref().and_then(|_| lane.connection());
        if decision.mode == AttachMode::Replay
            && let Some(size) = state.snapshots.size(&window)
        {
            lane.snapshot_is(size);
        }
        if decision.mode == AttachMode::Snapshot {
            decision.replay_tail = version.map(|_| 0);
            // The view may lag the frames (`publish_deferred`): the snapshot is the view's, at its seq, and the frames after it
            // follow from the ring. A ring that no longer holds them cannot serve the attach now; the lane lags and recovers once
            // the producer swaps a current view in.
            let at = state.view_seq;
            let catch_up = if at < seq { state.ring.after(at, seq) } else { None };
            decision.start_seq = at + 1;
            let reservation =
                if at < seq && catch_up.is_none() { None } else { reservation.or_else(|| lane.try_reserve_snapshot(shared.max_snapshot_bytes).ok()) };
            match reservation {
                Some(reservation) => {
                    let told = (window != Window::Fixed).then(|| lane.clone());
                    let slot = SnapshotSlot::new(Box::new(Delivered { slot: lane.push_slot(reservation), lane: told, view: state.view.clone(), version }));
                    if let Some(frames) = catch_up {
                        let grant = positioned.as_ref().map(|p| &p.grant);
                        if !push_all(lane.as_ref(), frames.map(|frame| frame.for_lane(lane.as_ref(), grant).clone()).collect()) {
                            lane.lag();
                        }
                    }
                    let (flight, leads) = state.snapshots.flight(at, &window);
                    let encode =
                        leads.then(|| Encode { view: state.view.clone(), at: FeedPosition { epoch: shared.epoch.clone(), seq: at }, window: window.clone() });
                    pending = Some(PendingSnapshot { slot, flight, encode });
                }
                None => {
                    lane.lag();
                }
            }
        }
        state.subs.insert(req.sub, Subscriber { lane, window, since: decision.start_seq - 1, positioned });
        state.watched = true;
        if let Some(connection) = positioned_on {
            state.plain_left.remove(&Some(connection));
        }
        drop(state);

        if let Some(PendingSnapshot { slot, flight, encode }) = pending {
            flight.join(slot);
            if let Some(job) = encode {
                shared.encode(flight, job);
            }
        }
        Ok(decision)
    }

    fn carries(&self, sub: &SubscriptionId, window: &Window, resume: &ResumeFrom) -> Option<AttachDecision> {
        let shared = &self.shared;
        let state = shared.lock();
        let held = state.subs.get(sub)?;
        // A lagged lane carries on too: its recovery snapshot is what the connection is owed next.
        (held.window == *window && resume.window == *window && resume.position.epoch == shared.epoch && (held.since..=state.seq).contains(&resume.position.seq))
            .then(|| AttachDecision::carried(FeedPosition { epoch: shared.epoch.clone(), seq: state.seq }, resume))
    }

    fn detach(&self, sub: SubscriptionId) {
        let (removed, last_detached) = {
            let mut state = self.shared.lock();
            let removed = state.subs.remove(&sub);
            if state.closed.is_none()
                && let Some(subscriber) = &removed
            {
                if let Some(positioned) = &subscriber.positioned {
                    state.detached.retain(|(id, _)| *id != sub);
                    state.detached.push_back((sub, positioned.clone()));
                    while state.detached.len() > MAX_DETACHED_GRANTS {
                        state.detached.pop_front();
                    }
                } else {
                    let connection = subscriber.lane.connection();
                    if connection.is_none() || !state.subs.values().any(|other| other.positioned.is_some() && other.lane.connection() == connection) {
                        state.plain_left.insert(connection);
                    }
                }
            }
            let last_detached = removed.is_some() && state.subs.is_empty() && state.closed.is_none();
            (removed, last_detached)
        };
        if let Some(subscriber) = removed {
            subscriber.lane.close();
        }
        if last_detached && let Some(on_last_detach) = &self.shared.on_last_detach {
            on_last_detach();
        }
    }

    fn ordered(&self) -> bool {
        self.shared.ordered
    }

    fn grant(&self, sub: &SubscriptionId) -> Option<Grant> {
        self.shared.lock().subs.get(sub)?.positioned.as_ref().map(|p| p.grant.clone())
    }

    fn regrant(&self, sub: &SubscriptionId, base_version: u64, ask: GrantAsk) -> Result<GrantFence, CoreError> {
        let shared = &self.shared;
        let mut guard = shared.lock();
        let seq = guard.seq;
        let floor_deliver_id = guard.next_deliver_id;
        let subscriber = guard.subs.get_mut(sub).ok_or(CoreError::ConnectionClosed)?;
        let Some(positioned) = &mut subscriber.positioned else {
            return Err(CoreError::InvalidParams { path: "subscriptionId".into(), expected: "a positioned subscription".into() });
        };
        let other = |actual: String| CoreError::PreconditionFailed {
            precondition: mixdog_core_api::error::Precondition::Revision { expected: base_version.to_string().into(), actual: actual.into() },
        };
        if positioned.grant.version != base_version {
            return Err(other(positioned.grant.version.to_string()));
        }
        let lane = &subscriber.lane;
        // A lane being recovered is owed a snapshot, which installs its own grant: nothing is changed under it.
        if lane.is_lagged() {
            return Err(other("recovering".into()));
        }
        let Ok(reservation) = lane.try_reserve_snapshot(shared.max_snapshot_bytes) else {
            lane.lag();
            return Err(other("recovering".into()));
        };
        let slot = lane.push_slot(reservation);
        let version = (positioned.grant.version + 1).max(seq);
        positioned.reset(ask.granted(version), floor_deliver_id);
        Ok(GrantFence { at: FeedPosition { epoch: shared.epoch.clone(), seq }, version, slot })
    }

    fn owner(&self, sub: &SubscriptionId) -> Option<mixdog_core_api::ids::ConnectionId> {
        self.shared.lock().subs.get(sub)?.lane.connection()
    }

    fn frame_budget(&self) -> usize {
        self.shared.max_snapshot_bytes
    }
}

impl Feed for CoreFeed {
    fn publish(&self, frames: &[FeedFrame], view: Option<Arc<dyn FeedView>>) -> Result<(), PublishError> {
        // A no-op publish does not make a deferred view current.
        if frames.is_empty() && view.is_none() {
            return Ok(());
        }
        let mut guard = self.shared.lock();
        let state = &mut *guard;
        Shared::append(state, frames)?;
        // A view swapped with no frame is a new state at the same seq: no snapshot cached of the old view may serve it.
        state.snapshots.clear();
        if let Some(view) = view {
            state.view = view;
        }
        state.view_seq = state.seq;
        state.release_described();
        Ok(())
    }

    fn defers(&self) -> bool {
        true
    }

    fn followed(&self) -> bool {
        !self.shared.lock().subs.is_empty()
    }

    fn publish_deferred(&self, frames: &[FeedFrame]) -> Result<(), PublishError> {
        let mut guard = self.shared.lock();
        // The view and its cached snapshots stay those of `view_seq`: an attach serves them and replays these frames.
        Shared::append(&mut guard, frames)
    }

    fn rest(&self) {
        let mut guard = self.shared.lock();
        let state = &mut *guard;
        let view_seq = state.view_seq;
        state.detached.clear();
        // Do not advance `floor_deliver_id`: a delivery at `view_seq` dropped by `ring.rest` may never have
        // reached a dead connection, so reconnecting at `view_seq` must see `evicted_deliver` and fall back.
        for subscriber in state.subs.values_mut() {
            if let Some(positioned) = &mut subscriber.positioned {
                positioned.history.retain(|(s, _)| *s > view_seq);
            }
        }
        state.ring.rest(view_seq);
        // An attach after the rest encodes the view again: a resting thread holds no snapshot of it.
        state.snapshots.clear();
    }

    fn rebase(&self, rebase: &mut mixdog_core_api::feed::Rebase<'_>) {
        let shared = &self.shared;
        let mut guard = shared.lock();
        let at = FeedPosition { epoch: shared.epoch.clone(), seq: guard.seq };
        let floor = guard.next_deliver_id;
        guard.detached.clear();
        for (sub, subscriber) in &mut guard.subs {
            let Some(positioned) = &mut subscriber.positioned else { continue };
            let version = (positioned.grant.version + 1).max(at.seq);
            let Some((ask, frame)) = rebase(sub, &positioned.grant, version, &at) else { continue };
            positioned.reset(ask.granted(version), floor);
            offer(subscriber.lane.as_ref(), frame);
        }
    }

    fn deliver(
        &self,
        lineage: u64,
        ordinal: u64,
        position: &str,
        after: Option<&str>,
        view: Option<Arc<dyn FeedView>>,
        frame: &mut dyn FnMut(Held, &FeedPosition) -> Bytes,
    ) {
        let shared = &self.shared;
        let mut guard = shared.lock();
        let state = &mut *guard;
        let seq = state.seq;
        let at = FeedPosition { epoch: shared.epoch.clone(), seq };
        let min_seq = state.ring.min_retained_deliver_seq(seq);
        // Encode only forms that a live or detached positioned grant holds.
        let mut forms: [Option<Bytes>; 2] = [None, None];
        for subscriber in state.subs.values_mut() {
            let Some(positioned) = &mut subscriber.positioned else { continue };
            let Some(held) = positioned.grant.held(lineage, ordinal) else { continue };
            // What the subscription holds is what it was sent: the record joins the tail's range whether or not its
            // lane takes the frame, and a lane that does not is recovered by a snapshot, which holds it.
            if held == Held::Tail {
                positioned.record_before_extend(seq, min_seq);
                positioned.grant.extend_tail(ordinal, position, after);
            }
            let bytes = forms[usize::from(held == Held::Tail)].get_or_insert_with(|| frame(held, &at)).clone();
            offer(subscriber.lane.as_ref(), bytes);
        }
        for (_, positioned) in &mut state.detached {
            let Some(held) = positioned.grant.held(lineage, ordinal) else { continue };
            if held == Held::Tail {
                positioned.record_before_extend(seq, min_seq);
                positioned.grant.extend_tail(ordinal, position, after);
            }
            forms[usize::from(held == Held::Tail)].get_or_insert_with(|| frame(held, &at));
        }
        if forms[0].is_some() || forms[1].is_some() {
            let id = state.next_deliver_id;
            state.next_deliver_id += 1;
            let [replace, insert] = forms;
            state.ring.push_delivered(DeliveredEntry {
                id,
                seq,
                lineage,
                ordinal,
                position: Arc::from(position),
                after: after.map(Arc::from),
                insert,
                replace,
            });
        }
        if let Some(view) = view {
            state.snapshots.clear();
            state.view = view;
            state.view_seq = state.seq;
            state.release_described();
        }
    }

    fn held(&self, lineage: u64) -> Vec<mixdog_core_api::feed::GrantRange> {
        let state = self.shared.lock();
        state
            .subs
            .values()
            .filter_map(|subscriber| subscriber.positioned.as_ref().map(|p| &p.grant))
            .chain(state.detached.iter().map(|(_, p)| &p.grant))
            .filter(|grant| grant.lineage == lineage)
            .flat_map(|grant| grant.ranges.clone())
            .collect()
    }
}

impl Shared {
    /// The frames into the ring and to every live subscriber, after their seqs are checked.
    fn append(state: &mut State, frames: &[FeedFrame]) -> Result<(), PublishError> {
        for (offset, frame) in frames.iter().enumerate() {
            let expected = state.seq + 1 + offset as u64;
            if frame.seq != expected {
                return Err(PublishError::SeqGap { expected, got: frame.seq });
            }
        }
        for frame in frames {
            state.ring.push(frame.clone());
            state.seq = frame.seq;
            for subscriber in state.subs.values() {
                let lane = subscriber.lane.as_ref();
                offer(lane, frame.for_lane(lane, subscriber.positioned.as_ref().map(|p| &p.grant)).clone());
            }
        }
        Ok(())
    }
}

/// Whether `missed` bytes are more than the last snapshot of `window`, on a lane that is then sent a snapshot.
fn outgrown(state: &State, lane: &dyn Lane, window: &Window, missed: usize) -> bool {
    lane.prefers_snapshot() && state.snapshots.size(window).is_some_and(|snapshot| missed > snapshot)
}

/// Pushes `bytes` to `lane`; a lagged lane is told by its recovery's snapshot, and one whose budget lacks them lags.
fn offer(lane: &dyn Lane, bytes: Bytes) {
    if lane.is_lagged() {
        return;
    }
    match lane.try_reserve(bytes.len()) {
        Ok(reservation) => lane.push(reservation, bytes),
        Err(_) => {
            lane.lag();
        }
    }
}

/// Pushes `frames` to `lane` under one reservation of their byte sum; `false`, pushing nothing, when the budget lacks it.
fn push_all(lane: &dyn Lane, frames: Vec<Bytes>) -> bool {
    let Ok(mut reservation) = lane.try_reserve(frames.iter().map(Bytes::len).sum()) else {
        return false;
    };
    for frame in frames {
        let part = reservation.split(frame.len()).expect("the reservation holds the frames' byte sum");
        lane.push(part, frame);
    }
    true
}
