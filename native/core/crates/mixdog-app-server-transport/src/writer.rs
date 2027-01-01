//! The byte-budgeted connection writer (P §6.5, `mixdog_core_api::sink`).
//!
//! One `Shared` per connection holds the queues under one short `std::sync::Mutex` that only
//! this connection's producers and its writer task touch, so connections never contend with
//! each other. No method of [`ConnectionWriter`] or [`WriterLane`] waits: a full budget is
//! answered by lag, a full control reserve by closing. The writer task ([`write_loop`]) is the
//! only place that awaits a socket.
//!
//! **Write order** (Lead decision 2026-11-11, Node `b6f10295a`: one ordered outbound queue per
//! phone, `remote-relay-delivery.ts:81-155`, `coordinator.ts:1083-1172`). Every text frame takes
//! a connection-wide number when it is queued, and no text frame is written before a frame
//! queued earlier on the connection. Three things are not held to that: a ping (and the close
//! frame), which go first as Node's control domain does; the frames of a lane still waiting for
//! the response that opens it, which follow that response; and a lagged lane's recovery
//! snapshot, which is merged latest-wins state and may land after frames queued while it was
//! being taken.
//!
//! **Ordered class.** Answers, server requests and the frames of ordered lanes (feeds whose
//! events Node's phone path never drops, `remote-relay-push-lanes.ts:103-176`) are never dropped
//! or merged. Answers and server requests hold the control reserve (`controlReserveBytes`), so
//! they and pings (which hold nothing) still queue while events fill their own room; an empty
//! reserve admits one answer of any size, as the event room does (Node answered a whole catalog or
//! transcript in one frame, and its relay cut a leg only for what was queued behind a frame). Ordered
//! lanes' frames hold the ordered event room (`orderedQueueBytes`, 8 MiB): an empty room admits
//! one frame of any size (no single event closes a connection; `lsp:` and `fs:` frames have no
//! size bound in the core, nor in Node), and behind it frames queue while the held bytes stay
//! within the room. This is Node's admission for a phone's leg (`admitFrame`,
//! `relay-transport.mjs:301-314`: `queued > 0 && queued + size > budget` cuts the leg, budget
//! 8 MiB, `:198`, `remote-transport.ts:90`). A frame that finds the room passed means the peer has
//! not taken 8 MiB of events: the connection closes with 4000 `slowConsumer`, as Node ends the phone's
//! session rather than drop one (`coordinator.ts:1181`, `remote-relay-delivery.ts:208`). An
//! ordered lane may lag only before anything of it was written (its first snapshot is then taken
//! again); after that a lag closes the connection.
//!
//! **An absent peer.** A phone that leaves keeps its session for its return ([`ConnectionWriter::set_away`]), and what is written
//! meanwhile waits there, to be replayed frame by frame. So two kinds of lanes wait here instead, while everything else is written on:
//! - the lanes whose feed told the size of their snapshot ([`Lane::snapshot_is`]: the threads). Such a lane holds what the phone
//!   misses until that is more bytes than its last snapshot (at once, when it held more as the phone left); from there it lags. On the
//!   phone's return a lane that still holds its frames writes them all, in order, and a lagged one recovers by one snapshot: whichever
//!   is fewer bytes;
//! - the app feed's, for a peer that announced `feedRanges`. Of a conversation's row and of a section's value only the last frame is
//!   kept ([`crate::latest_wins`]), so what the phone is written at its return grows with what changed and not with how often. An
//!   answer or a server request queued meanwhile takes the frames before it along, so it keeps its place behind them.
//!
//! The app feed's frames that wait for the response of their attach (a replay) are cut down to the last ones the same way. Only then
//! is a frame read, and only one of the app feed: for a peer that is there it is queued as it came, and one still queued as the peer
//! leaves is written on, not left out.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use mixdog_app_protocol::limits::CloseCode;
use mixdog_app_protocol::limits::Limits;
use mixdog_core_api::HostMediaSink;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::sink::BudgetFull;
use mixdog_core_api::sink::ByteBudget;
use mixdog_core_api::sink::ConnectionSink;
use mixdog_core_api::sink::Lane;
use mixdog_core_api::sink::LaneRecovery;
use mixdog_core_api::sink::LaneRelease;
use mixdog_core_api::sink::Reservation;
use mixdog_core_api::sink::SinkClosed;
use mixdog_core_api::sink::SlotFill;
use mixdog_core_api::sink::SnapshotSlot;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::append_batch::Appends;
use crate::append_batch::Out;
use crate::connection::ConnectionOrigin;
use crate::hub::LineSink;
use crate::latest_wins::Told;
use crate::latest_wins::covering;
use crate::latest_wins::told;
use crate::socket::SocketWrite;

/// Sizes the writer enforces, from `initialize.limits`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WriterLimits {
    control_reserve: usize,
    event_budget: usize,
    ordered_queue: usize,
    max_snapshot: usize,
    pub(crate) max_inbound: usize,
    pub(crate) max_media: u64,
}

impl WriterLimits {
    pub(crate) fn new(limits: &Limits) -> Self {
        Self {
            control_reserve: limits.control_reserve_bytes as usize,
            event_budget: limits.event_budget_bytes as usize,
            ordered_queue: limits.ordered_queue_bytes as usize,
            max_snapshot: limits.max_snapshot_bytes as usize,
            max_inbound: limits.max_inbound_frame_bytes as usize,
            max_media: limits.max_media_frame_bytes,
        }
    }
}

/// The shared event budget of a connection. Releasing bytes wakes the writer while a lagged
/// lane waits for room, so recovery never depends on another event arriving.
///
/// Fairness is structural (see [`Shared::take_for`]): every lane is guaranteed its fair share
/// `total / lanes`; room beyond it is borrowed from what other lanes leave unused and is
/// revoked (the borrowing lane lags) the moment a lane within its share needs it.
///
/// **Bound.** Charged bytes (`used`) never exceed `total + slack` (`slack` = `maxSnapshotBytes`,
/// the largest frame the writer can have in flight), at every moment and for any number of
/// lanes and producer-held reservations, because
/// 1. every charge is made through a lane under the state lock and, apart from the guaranteed
///    case, only if it fits in `total`;
/// 2. lagging, revoking or removing a lane *voids* its [`LaneBudget`]: everything the lane
///    holds, queued or in a producer's hands, is returned at once, and reservations of the
///    voided generation return nothing when dropped and are refused when pushed;
/// 3. after a revocation every other lane holds at most its share, so the lane's guaranteed
///    request fits unless the writer's single in-flight frame (charged to the connection,
///    not to a lane, from the moment it is dequeued until the socket took it) is in the way.
struct EventBudget {
    total: usize,
    slack: usize,
    /// Charged bytes. Every transition of the budget (take, release, void, recharge) runs under
    /// this one lock and updates the parent charge and the lane's holding in the same step, so
    /// no observer or concurrent taker can see (or act on) a half-applied transition.
    used: Mutex<usize>,
    wake: Notify,
    lag_waiting: AtomicBool,
}

impl EventBudget {
    fn ledger(&self) -> MutexGuard<'_, usize> {
        self.used.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn free(&self) -> usize {
        self.total.saturating_sub(*self.ledger())
    }

    /// Wakes the writer after bytes returned, while a lagged lane waits for room.
    fn returned(&self) {
        if self.lag_waiting.load(Ordering::Acquire) {
            self.wake.notify_one();
        }
    }

    fn try_take(&self, bytes: usize) -> bool {
        let mut used = self.ledger();
        let fits = *used + bytes <= self.total;
        if fits {
            *used += bytes;
        }
        fits
    }

    /// Takes room owed to a request within a guarantee, even above `total`: the only bytes that
    /// can be in the way are those a revoked lane's socket write still holds, which return on
    /// their own.
    fn force_take(&self, bytes: usize) {
        let mut used = self.ledger();
        *used += bytes;
        self.check_bound(*used);
    }

    fn check_bound(&self, used: usize) {
        debug_assert!(used <= self.total + self.slack, "charged bytes exceed the event budget plus one in-flight frame");
    }
}

thread_local! {
    /// Set by a voided [`LaneBudget`] when a reservation of it is released on this thread, which
    /// is how a push learns its reservation was revoked (`Reservation` hides its budget).
    static REVOKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// Runs inside a release, after the lane's holding changed and before the parent charge
    /// does, with the ledger lock held: lets a test pause a release midway.
    static MIDWAY: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

/// Set in `held` once the generation is voided; the rest of the word is the byte count.
const VOID: usize = 1 << (usize::BITS - 1);

/// One generation of a lane's holdings: how many bytes the lane holds, so the writer can tell
/// which lanes are borrowing. A lane gets a fresh generation whenever the old one is voided.
struct LaneBudget {
    parent: Arc<EventBudget>,
    /// Bytes held, or [`VOID`] once revoked. Written only with the parent's ledger lock held.
    held: AtomicUsize,
}

impl LaneBudget {
    fn new(parent: Arc<EventBudget>) -> Arc<Self> {
        Arc::new(Self { parent, held: AtomicUsize::new(0) })
    }

    fn held(&self) -> usize {
        let _ledger = self.parent.ledger();
        self.held.load(Ordering::Acquire) & !VOID
    }

    /// The one admission rule for every charge to this lane (a fresh reservation and the
    /// re-charge of a pushed frame): the bytes are admitted if they fit in `total`, or, when
    /// `share` is given, if they keep the lane within its guaranteed share (then even above
    /// `total`, up to the in-flight allowance). A voided generation admits nothing.
    fn take(&self, bytes: usize, share: Option<usize>) -> bool {
        let mut used = self.parent.ledger();
        let held = self.held.load(Ordering::Acquire);
        if held & VOID != 0 {
            return false;
        }
        let fits = *used + bytes <= self.parent.total;
        if !fits && !share.is_some_and(|share| held + bytes <= share) {
            return false;
        }
        *used += bytes;
        self.held.store(held + bytes, Ordering::Release);
        self.parent.check_bound(*used);
        true
    }

    /// Returns everything this generation holds to the parent now. Later releases of its
    /// reservations return nothing.
    fn void(&self) {
        {
            let mut used = self.parent.ledger();
            let held = self.held.swap(VOID, Ordering::AcqRel);
            if held & VOID == 0 {
                *used -= held;
            }
        }
        self.parent.returned();
    }
}

impl ByteBudget for LaneBudget {
    fn release(&self, bytes: usize) {
        let live = {
            let mut used = self.parent.ledger();
            let held = self.held.load(Ordering::Acquire);
            if held & VOID == 0 {
                self.held.store(held - bytes, Ordering::Release);
                #[cfg(test)]
                MIDWAY.with(|hook| {
                    if let Some(hook) = hook.borrow().as_ref() {
                        hook();
                    }
                });
                *used -= bytes;
                true
            } else {
                false
            }
        };
        if live {
            self.parent.returned();
        } else {
            REVOKED.with(|revoked| revoked.set(true));
        }
    }
}

/// Re-charges a pushed frame to `budget`, the lane's current generation, by the same admission
/// rule as [`Shared::take_for`] (`share` is the lane's guaranteed share). `None` if the
/// reservation belongs to a voided generation (revoked: the frame is refused and the lane
/// lags). A live reservation is returned and retaken under the state lock, which every other
/// charge also needs, so only returns can interleave and the retake of at most the same bytes
/// is always admitted.
fn recharge(budget: &Arc<LaneBudget>, mut reservation: Reservation, bytes: usize, share: usize) -> Option<Reservation> {
    REVOKED.with(|revoked| revoked.set(false));
    reservation.shrink_to(0);
    drop(reservation);
    if REVOKED.with(|revoked| revoked.replace(false)) || !budget.take(bytes, Some(share)) {
        return None;
    }
    let budget: Arc<dyn ByteBudget> = budget.clone();
    Some(Reservation::new(bytes, budget))
}

impl ByteBudget for EventBudget {
    fn release(&self, bytes: usize) {
        *self.ledger() -= bytes;
        self.returned();
    }
}
/// How a connection ends. The writer sends the close frame for `Send` and none for `Peer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Closing {
    Send(CloseCode),
    /// The peer closed or the socket failed: nothing to send.
    Peer,
}

/// A byte room of the ordered class, held by a frame from queueing until the socket has taken
/// it: the control reserve (`controlReserveBytes`: answers, errors, server requests) or the
/// ordered event room (`orderedQueueBytes`: ordered lanes' frames). Each also admits one frame of
/// any size while it holds nothing. An atomic, so a reservation dropped under the state lock
/// never waits on it.
struct OrderedReserve {
    total: usize,
    /// While nothing is held, one frame of any size is admitted (module docs).
    admits_any_head: bool,
    used: AtomicUsize,
    /// Bytes came back: an answer waiting for the room tries again ([`Shared::queue_answer`]).
    returned: Notify,
}

impl OrderedReserve {
    fn new(total: usize, admits_any_head: bool) -> Arc<Self> {
        Arc::new(Self { total, admits_any_head, used: AtomicUsize::new(0), returned: Notify::new() })
    }

    fn try_take(self: &Arc<Self>, bytes: usize) -> Option<Reservation> {
        self.try_take_within(self.total, bytes)
    }

    /// [`Self::try_take`] that leaves what is above `total` to others.
    fn try_take_within(self: &Arc<Self>, total: usize, bytes: usize) -> Option<Reservation> {
        let any_head = self.admits_any_head;
        self.used.try_update(Ordering::AcqRel, Ordering::Acquire, |used| (used + bytes <= total || (any_head && used == 0)).then_some(used + bytes)).ok()?;
        let budget: Arc<dyn ByteBudget> = self.clone();
        Some(Reservation::new(bytes, budget))
    }
}

impl ByteBudget for OrderedReserve {
    fn release(&self, bytes: usize) {
        self.used.fetch_sub(bytes, Ordering::AcqRel);
        self.returned.notify_waiters();
    }
}

/// What a frame is, for the line that explains a slow consumer: its method, `response` for an answer or an error.
fn kind_of(frame: &[u8]) -> String {
    crate::append_batch::method_of(frame).map_or_else(|| "response".to_owned(), |method| String::from_utf8_lossy(method).into_owned())
}

/// Frames held in one queue, by kind: count and bytes.
#[derive(Default)]
struct Held {
    bytes: usize,
    frames: usize,
    kinds: BTreeMap<String, (usize, usize)>,
}

impl Held {
    fn add(&mut self, kind: String, bytes: usize) {
        self.bytes += bytes;
        self.frames += 1;
        let held = self.kinds.entry(kind).or_default();
        held.0 += 1;
        held.1 += bytes;
    }

    /// `frames=N bytes=B kinds=[kind xN=B, …]`, the five heaviest kinds.
    fn render(&self) -> String {
        let mut kinds: Vec<(&String, &(usize, usize))> = self.kinds.iter().collect();
        kinds.sort_by_key(|kind| std::cmp::Reverse(kind.1.1));
        let kinds: Vec<String> = kinds.into_iter().take(5).map(|(kind, (count, bytes))| format!("{kind} x{count}={bytes}")).collect();
        format!("frames={} bytes={} kinds=[{}]", self.frames, self.bytes, kinds.join(", "))
    }
}

/// A queued control frame (an answer, error, server request or connection notification).
struct Queued {
    number: u64,
    frame: Bytes,
    release: Option<SubscriptionId>,
    hold: Reservation,
}

struct LaneQueue {
    sub: SubscriptionId,
    released: bool,
    lagged: bool,
    /// An ordered lane (module docs): its frames hold the ordered reserve.
    ordered: bool,
    /// Something of this lane reached the writer; an ordered lane may no longer lag.
    written: bool,
    /// The bytes of its last snapshot, for a lane that waits while the peer is away (module docs).
    snapshot: Option<usize>,
    queue: VecDeque<Entry>,
    recovery: Arc<dyn LaneRecovery>,
    budget: Arc<LaneBudget>,
}

impl LaneQueue {
    /// It holds more bytes than its last snapshot.
    fn outgrown(&self) -> bool {
        self.snapshot.is_some_and(|snapshot| self.budget.held() > snapshot)
    }

    /// Leaves out the queued frames that `told`, the next one, replaces; the frame after each stands for its position, and what is
    /// answered is the first position the next one stands for, when that is not its own. A frame queued before a control frame
    /// (`after_control`) stays: that one relies on its place behind it.
    fn leave_out(&mut self, told: &Told, after_control: u64) -> Option<u64> {
        if !told.whole() {
            return None;
        }
        let mut left_out = None;
        self.queue.retain_mut(|entry| match entry {
            Entry::Frame { number, told: Some(held), from, .. } if *number >= after_control && told.replaces(held) => {
                left_out = left_out.or(*from).or(Some(held.seq()));
                false
            }
            Entry::Frame { from, .. } => {
                *from = left_out.take().or(*from);
                true
            }
            // A snapshot starts the positions anew.
            Entry::Slot { .. } => {
                left_out = None;
                true
            }
        });
        left_out
    }
}

/// What a frame holds until the socket has taken it, and the first position it stands for when frames before it were left out.
type Hold = (Reservation, Option<u64>);
enum Entry {
    Frame {
        number: u64,
        frame: Bytes,
        reservation: Reservation,
        /// Read of an app feed frame while frames are left out (module docs).
        told: Option<Told>,
        /// The first position it stands for when frames before it were left out.
        from: Option<u64>,
    },
    Slot {
        id: u64,
        number: u64,
        /// Pushed to end a lag: merged state that need not keep its place (module docs).
        recovery: bool,
        frame: Option<Bytes>,
        reservation: Reservation,
    },
}

impl Entry {
    fn number(&self) -> u64 {
        match self {
            Entry::Frame { number, .. } | Entry::Slot { number, .. } => *number,
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Entry::Frame { reservation, .. } | Entry::Slot { reservation, .. } => reservation.bytes(),
        }
    }
}

/// What the writer writes next, in queue order.
enum Pick {
    Control,
    Lane(u64),
}

/// The entries a drained queue keeps room for, so a steady trickle does not allocate per frame.
const RETAINED: usize = 16;

/// Frees a drained queue's capacity; a queue still holding entries is in use and keeps it.
fn drained<T>(queue: &mut VecDeque<T>) {
    if queue.is_empty() && queue.capacity() > RETAINED {
        queue.shrink_to_fit();
    }
}

#[derive(Default)]
struct State {
    closing: Option<Closing>,
    control: VecDeque<Queued>,
    /// Pings waiting to be written; they go before every text frame.
    pings: usize,
    /// The number the next queued text frame takes.
    next_number: u64,
    /// The number after the last control frame queued.
    after_control: u64,
    /// Lanes in open order.
    lanes: BTreeMap<u64, LaneQueue>,
    by_sub: HashMap<SubscriptionId, u64>,
    next_serial: u64,
    /// Lagged lanes, oldest lag first.
    lagged: VecDeque<u64>,
    recovering: Option<u64>,
    /// The peer is away, its session kept for its return (module docs): [`Shared::away`], set under this lock.
    away: Arc<AtomicBool>,
    next_slot: u64,
    /// A `feedRanges` peer's text appends being coalesced ([`crate::append_batch`]).
    appends: Appends<Hold>,
    /// Frames out of the coalescing, in write order, ahead of anything picked after them.
    ready: VecDeque<Out<Hold>>,
}

impl State {
    fn lag(&mut self, serial: u64) -> usize {
        self.appends.drop_lane(serial);
        let Some(lane) = self.lanes.get_mut(&serial) else {
            return 0;
        };
        let released = lane.queue.drain(..).map(|entry| entry.bytes()).sum();
        // Producer-held reservations are revoked too: their bytes return now and their push
        // is refused, so a lane's charge never outlives its lag.
        lane.budget.void();
        lane.budget = LaneBudget::new(Arc::clone(&lane.budget.parent));
        lane.lagged = true;
        if !self.lagged.contains(&serial) {
            self.lagged.push_back(serial);
        }
        if self.recovering == Some(serial) {
            self.recovering = None;
        }
        released
    }

    /// Removes a lane and every trace of it; the lane (and its reservations) is returned so
    /// the caller drops it outside the lock.
    fn remove_lane(&mut self, serial: u64) -> Option<LaneQueue> {
        self.appends.drop_lane(serial);
        let lane = self.lanes.remove(&serial)?;
        lane.budget.void();
        if self.by_sub.get(&lane.sub) == Some(&serial) {
            self.by_sub.remove(&lane.sub);
        }
        self.lagged.retain(|s| *s != serial);
        if self.recovering == Some(serial) {
            self.recovering = None;
        }
        Some(lane)
    }

    /// Gives back what the connection's queues held at their peak once they have drained.
    fn give_back(&mut self) {
        drained(&mut self.control);
        drained(&mut self.lagged);
        drained(&mut self.ready);
        if self.by_sub.capacity() > RETAINED && self.by_sub.capacity() > self.by_sub.len().saturating_mul(4) {
            self.by_sub.shrink_to(self.by_sub.len() * 2);
        }
    }

    fn number(&mut self) -> u64 {
        let number = self.next_number;
        self.next_number += 1;
        number
    }

    /// The lowest-numbered text frame that can be written now, unless a frame queued before it
    /// cannot be written yet (an unfilled snapshot): then nothing. Lanes waiting for their
    /// response, lagged lanes and lanes that wait for the peer take no part; a lagged lane's
    /// recovery snapshot holds nothing back, the frames behind it do.
    fn next_in_order(&self) -> Option<Pick> {
        let mut best = self.control.front().map(|queued| (queued.number, Pick::Control));
        let mut barrier = u64::MAX;
        for (serial, lane) in &self.lanes {
            if !lane.released || lane.lagged || self.waits(lane) {
                continue;
            }
            let mut entries = lane.queue.iter();
            match entries.next() {
                Some(head) if self.keeps(head) => {}
                Some(Entry::Frame { number, .. } | Entry::Slot { number, frame: Some(_), .. }) => {
                    if best.as_ref().is_none_or(|(lowest, _)| number < lowest) {
                        best = Some((*number, Pick::Lane(*serial)));
                    }
                }
                Some(Entry::Slot { number, recovery: false, frame: None, .. }) => barrier = barrier.min(*number),
                Some(Entry::Slot { recovery: true, frame: None, .. }) => {
                    if let Some(next) = entries.next() {
                        barrier = barrier.min(next.number());
                    }
                }
                None => {}
            }
        }
        best.filter(|(number, _)| *number < barrier).map(|(_, pick)| pick)
    }

    /// The lane waits for the peer's return (module docs).
    fn waits(&self, lane: &LaneQueue) -> bool {
        lane.snapshot.is_some() && self.away.load(Ordering::Acquire)
    }

    /// The frame waits for the peer's return (module docs), and with it what is queued behind it on its lane.
    fn keeps(&self, entry: &Entry) -> bool {
        matches!(entry, Entry::Frame { number, told: Some(_), .. } if *number >= self.after_control) && self.away.load(Ordering::Acquire)
    }

    /// The oldest lagged lane that may recover now, one at a time. A lane that waits for the peer neither takes the turn nor keeps it:
    /// its snapshot is written only at the return.
    fn recoverable(&self) -> Option<u64> {
        let waits = |serial: &u64| self.lanes.get(serial).is_some_and(|lane| self.waits(lane));
        if self.recovering.is_some_and(|serial| !waits(&serial)) {
            return None;
        }
        self.lagged.iter().copied().find(|serial| !waits(serial))
    }
}

/// Per-connection state shared by the sink, its lanes, the socket tasks and the heartbeat.
pub(crate) struct Shared {
    id: ConnectionId,
    origin: ConnectionOrigin,
    /// A lower-rights origin the peer asked for during its upgrade (a bridged phone on the SSH
    /// listener). Set at most once, before the connection starts, so it only ever narrows.
    narrowed: OnceLock<ConnectionOrigin>,
    pub(crate) limits: WriterLimits,
    budget: Arc<EventBudget>,
    /// The control reserve: answers, errors and server requests.
    reserve: Arc<OrderedReserve>,
    /// The bytes of the answers that wait for the control reserve ([`Shared::queue_answer`]), bounded by `queueBytes`.
    answers_waiting: Arc<OrderedReserve>,
    /// The ordered event room: frames of ordered lanes.
    ordered_room: Arc<OrderedReserve>,
    state: Mutex<State>,
    /// [`State::away`], read without the lock.
    away: Arc<AtomicBool>,
    clock: Arc<AtomicU64>,
    last_rx: AtomicU64,
    /// Tick of the outstanding ping, 0 when none.
    ping_since: AtomicU64,
    /// Tick at which closing began, 0 while open.
    closing_since: AtomicU64,
    upgraded: AtomicBool,
    /// Cancelled when closing begins, whatever the cause.
    gone: CancellationToken,
    /// Cancelled to stop the socket tasks without waiting for the peer.
    pub(crate) abort: CancellationToken,
    media: OnceLock<Arc<dyn HostMediaSink>>,
    /// The peer announced `feedRanges`: text appends are coalesced ([`crate::append_batch`]).
    appends_on: AtomicBool,
    /// The peer announced `sectionPatches`: its lanes take section frames in their patch form.
    patches_on: AtomicBool,
    /// The peer announced `toolOutput`: the size its notification frames' tool outputs are cut to ([crate::tool_output_cut]).
    tool_output: OnceLock<crate::tool_output_cut::Display>,
    /// The daemon log's line sink (the hub's, set once after connections may exist): where the close of a slow consumer says
    /// what the connection held. `tracing` goes to the process's stderr, which the ready daemon does not keep.
    log: Arc<OnceLock<LineSink>>,
}

enum Work {
    /// A text frame and the bytes it holds until the socket has taken it.
    Text(Bytes, Reservation),
    /// A frame out of the coalescing (one append, or the appends of a window joined) and what its frames held.
    Batch(Bytes, Vec<Hold>),
    /// The picked frame was held by the coalescing: pick again.
    Held,
    Ping,
    Recover {
        recovery: Arc<dyn LaneRecovery>,
        sub: SubscriptionId,
        serial: u64,
        reservation: Reservation,
    },
    Close(Closing),
    Idle,
}

/// Runs a socket write unless the connection is abandoned; `false` on failure or abandon.
async fn guarded<F>(shared: &Shared, write: F) -> bool
where
    F: std::future::Future<Output = Result<(), crate::socket::SocketClosed>>,
{
    tokio::select! {
        result = write => result.is_ok(),
        () = shared.abort.cancelled() => false,
    }
}

/// A connection's writer as the server and the feeds see it: the frozen [`ConnectionSink`]
/// plus the transport-owned operations (close, host role, liveness).
#[derive(Clone)]
pub struct ConnectionWriter {
    pub(crate) shared: Arc<Shared>,
}

impl ConnectionWriter {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    pub fn origin(&self) -> &ConnectionOrigin {
        &self.shared.origin
    }

    /// Closes the connection with `code`: control frames queued so far are still written, then
    /// the close frame. New frames are refused with [`SinkClosed`]; lanes are released at once.
    /// Closing twice keeps the first code.
    pub fn close(&self, code: CloseCode) {
        self.shared.begin_close(Closing::Send(code), true);
    }

    /// The code this side closed with, or `None` while open or when the peer closed first.
    pub fn close_code(&self) -> Option<CloseCode> {
        match self.shared.closing() {
            Some(Closing::Send(code)) => Some(code),
            Some(Closing::Peer) | None => None,
        }
    }

    /// Bytes of the event budget not held by any lane or reservation.
    pub fn event_budget_free(&self) -> usize {
        self.shared.budget.free()
    }

    pub fn is_closed(&self) -> bool {
        self.shared.is_closing()
    }

    /// Cancelled as soon as the connection starts closing, for any reason. In-flight work of
    /// the connection ends on it (P §4.4).
    pub fn closed(&self) -> CancellationToken {
        self.shared.gone.clone()
    }

    /// Grants the host media role (X17, `capabilities.host.media`): binary frames of this
    /// connection are validated and handed to `sink`. Without it any binary frame closes the
    /// connection with 1003. Set once; `false` if a role was already set.
    pub fn grant_host_media(&self, sink: Arc<dyn HostMediaSink>) -> bool {
        self.shared.media.set(sink).is_ok()
    }

    /// The peer went away, its session kept for its return, or came back (module docs).
    pub fn set_away(&self, away: bool) {
        {
            let mut state = self.shared.lock();
            state.away.store(away, Ordering::Release);
            let outgrown: Vec<u64> = state.lanes.iter().filter(|(_, lane)| state.waits(lane) && lane.outgrown()).map(|(serial, _)| *serial).collect();
            for serial in outgrown {
                state.lag(serial);
            }
            self.shared.sync_lag_flag(&state);
        }
        self.shared.wake();
    }

    /// The bytes held back for the return of a peer that is away (module docs).
    pub fn waiting_bytes(&self) -> usize {
        let state = self.shared.lock();
        let kept = |lane: &LaneQueue| lane.queue.iter().skip_while(|entry| !state.keeps(entry)).map(Entry::bytes).sum();
        state.lanes.values().map(|lane| if state.waits(lane) { lane.budget.held() } else { kept(lane) }).sum()
    }
}

impl ConnectionSink for ConnectionWriter {
    fn id(&self) -> ConnectionId {
        self.shared.id
    }

    fn send_control(&self, frame: Bytes) -> Result<(), SinkClosed> {
        self.shared.queue_control(frame, None)
    }

    fn send_answer(&self, frame: Bytes) -> std::pin::Pin<Box<dyn Future<Output = Result<(), SinkClosed>> + Send>> {
        Box::pin(Arc::clone(&self.shared).queue_answer(frame))
    }

    fn accept_host_media(&self, media: Arc<dyn HostMediaSink>) {
        self.grant_host_media(media);
    }

    fn coalesce_appends(&self) {
        self.shared.appends_on.store(true, Ordering::Release);
    }

    fn patch_sections(&self) {
        self.shared.patches_on.store(true, Ordering::Release);
    }

    fn cut_tool_output(&self, chars: usize, lines: usize) {
        let _ = self.shared.tool_output.set(crate::tool_output_cut::Display { chars: chars.max(1), lines: lines.max(1) });
    }

    fn send_control_release(&self, frame: Bytes, release: LaneRelease) -> Result<(), SinkClosed> {
        debug_assert_eq!(release.connection(), self.shared.id, "lane release of another connection");
        self.shared.queue_control(frame, Some(release.sub().clone()))
    }

    fn open_lane(&self, sub: SubscriptionId, recovery: Arc<dyn LaneRecovery>) -> Result<(Arc<dyn Lane>, LaneRelease), SinkClosed> {
        self.open(sub, recovery, false)
    }

    fn open_ordered_lane(&self, sub: SubscriptionId, recovery: Arc<dyn LaneRecovery>) -> Result<(Arc<dyn Lane>, LaneRelease), SinkClosed> {
        self.open(sub, recovery, true)
    }
}

impl ConnectionWriter {
    fn open(&self, sub: SubscriptionId, recovery: Arc<dyn LaneRecovery>, ordered: bool) -> Result<(Arc<dyn Lane>, LaneRelease), SinkClosed> {
        let shared = &self.shared;
        let (replaced, lane) = {
            let mut state = shared.lock();
            if state.closing.is_some() {
                return Err(SinkClosed);
            }
            let replaced = state.by_sub.get(&sub).copied().and_then(|serial| state.remove_lane(serial));
            let serial = state.next_serial;
            state.next_serial += 1;
            state.by_sub.insert(sub.clone(), serial);
            state.lanes.insert(
                serial,
                LaneQueue {
                    sub: sub.clone(),
                    released: false,
                    lagged: false,
                    ordered,
                    written: false,
                    snapshot: None,
                    queue: VecDeque::new(),
                    recovery,
                    budget: LaneBudget::new(Arc::clone(&shared.budget)),
                },
            );
            shared.shrink_shares(&mut state);
            let lane = WriterLane { shared: Arc::clone(shared), sub: sub.clone(), serial, ordered };
            (replaced, lane)
        };
        drop(replaced);
        shared.wake();
        Ok((Arc::new(lane), LaneRelease::new(shared.id, sub)))
    }
}

/// One subscription's ordered lane inside the connection.
pub struct WriterLane {
    shared: Arc<Shared>,
    sub: SubscriptionId,
    serial: u64,
    /// An ordered lane (module docs).
    ordered: bool,
}

impl WriterLane {
    /// Frames of this lane are left out for later ones now (module docs): the peer is away, or the attach is not answered yet.
    fn leaves_out(&self) -> bool {
        self.shared.appends_on.load(Ordering::Acquire)
            && (self.shared.away.load(Ordering::Acquire) || self.shared.lock().lanes.get(&self.serial).is_some_and(|lane| !lane.released))
    }

    /// Queues a frame of an ordered lane, holding the ordered reserve.
    fn push_ordered(&self, mut reservation: Reservation, frame: Bytes) {
        reservation.shrink_to(frame.len());
        // Read before the lock is taken.
        let told = if self.leaves_out() { told(&frame) } else { None };
        let writable = {
            let mut guard = self.shared.lock();
            let state = &mut *guard;
            let number = state.next_number;
            let (away, after_control) = (state.away.load(Ordering::Acquire), state.after_control);
            match state.lanes.get_mut(&self.serial) {
                Some(lane) if !lane.lagged => {
                    let from = told.as_ref().filter(|_| away || !lane.released).and_then(|told| lane.leave_out(told, after_control));
                    lane.queue.push_back(Entry::Frame { number, frame, reservation, told, from });
                    state.next_number += 1;
                }
                // A lane lagged before anything of it was written: its next snapshot holds this.
                _ => return,
            }
            state.lanes.get(&self.serial).is_some_and(|lane| lane.released && lane.queue.front().is_some_and(|head| !state.keeps(head)))
        };
        if writable {
            self.shared.wake();
        }
    }
}
impl Lane for WriterLane {
    fn sub(&self) -> SubscriptionId {
        self.sub.clone()
    }

    fn connection(&self) -> Option<ConnectionId> {
        Some(self.shared.id)
    }

    fn folds_patches(&self) -> bool {
        // A value told whole replaces the ones kept before it for an absent peer; a patch would be kept beside them.
        let kept_whole = self.ordered && self.shared.appends_on.load(Ordering::Acquire) && self.shared.away.load(Ordering::Acquire);
        self.shared.patches_on.load(Ordering::Acquire) && !kept_whole
    }

    fn prefers_snapshot(&self) -> bool {
        matches!(self.shared.origin(), ConnectionOrigin::Relay { .. })
    }

    fn snapshot_is(&self, bytes: usize) {
        // An ordered lane never lags once written, so it cannot wait for a snapshot.
        if !self.ordered
            && let Some(lane) = self.shared.lock().lanes.get_mut(&self.serial)
        {
            lane.snapshot = Some(bytes);
        }
    }

    /// Takes from the connection's event budget (see [`Shared::take_for`] for what is owed), or
    /// for an ordered lane from the ordered event room.
    fn try_reserve(&self, bytes: usize) -> Result<Reservation, BudgetFull> {
        if self.ordered {
            return self.shared.ordered_room.try_take(bytes).ok_or(BudgetFull);
        }
        self.try_reserve_snapshot(bytes)
    }

    /// Snapshots of every lane, ordered ones included, are merged state on the event budget.
    fn try_reserve_snapshot(&self, bytes: usize) -> Result<Reservation, BudgetFull> {
        let reservation = {
            let mut state = self.shared.lock();
            self.shared.take_for(&mut state, self.serial, bytes)
        };
        // Lanes lagged to make room are waiting for recovery.
        self.shared.wake();
        reservation.ok_or(BudgetFull)
    }

    fn push(&self, reservation: Reservation, frame: Bytes) {
        assert!(frame.len() <= reservation.bytes(), "frame exceeds its reservation");
        if self.ordered {
            self.push_ordered(reservation, frame);
            return;
        }
        let wake = {
            let mut guard = self.shared.lock();
            let state = &mut *guard;
            let mut revoked = false;
            let mut outgrown = false;
            let share = self.shared.share(state);
            let number = state.next_number;
            let away = state.away.load(Ordering::Acquire);
            let wake = match state.lanes.get_mut(&self.serial) {
                Some(lane) if !lane.lagged => {
                    let len = frame.len();
                    match recharge(&lane.budget, reservation, len, share) {
                        Some(reservation) => {
                            lane.queue.push_back(Entry::Frame { number, frame, reservation, told: None, from: None });
                            state.next_number += 1;
                            let waits = away && lane.snapshot.is_some();
                            outgrown = waits && lane.outgrown();
                            lane.released && !waits
                        }
                        None => {
                            revoked = true;
                            false
                        }
                    }
                }
                // Lagged or closed lane: the frame is discarded and the bytes return at once.
                _ => false,
            };
            if revoked || outgrown {
                // The frame is lost, or what the peer misses is more than a snapshot: the lane recovers through one.
                state.lag(self.serial);
                self.shared.sync_lag_flag(state);
            }
            wake || revoked
        };
        if wake {
            self.shared.wake();
        }
    }

    fn push_slot(&self, reservation: Reservation) -> SnapshotSlot {
        let id = {
            let mut guard = self.shared.lock();
            let state = &mut *guard;
            let id = state.next_slot;
            state.next_slot += 1;
            let serial = self.serial;
            let share = self.shared.share(state);
            let mut revoked = false;
            if let Some(lane) = state.lanes.get_mut(&serial) {
                let bytes = reservation.bytes();
                match recharge(&lane.budget, reservation, bytes, share) {
                    Some(reservation) => {
                        let recovery = lane.lagged;
                        lane.lagged = false;
                        lane.queue.push_back(Entry::Slot { id, number: state.next_number, recovery, frame: None, reservation });
                        state.next_number += 1;
                        state.lagged.retain(|s| *s != serial);
                    }
                    // Revoked while the snapshot was prepared: the lane stays lagged and takes
                    // another recovery turn; the slot returned below is inert.
                    None => revoked = true,
                }
            }
            if revoked {
                state.lag(serial);
            }
            self.shared.sync_lag_flag(state);
            id
        };
        SnapshotSlot::new(Box::new(WriterSlot { shared: Arc::downgrade(&self.shared), serial: self.serial, id, filled: false }))
    }

    /// An ordered lane that has written something closes the connection instead (module docs).
    fn lag(&self) -> usize {
        let released = {
            let mut state = self.shared.lock();
            let live_ordered = state.lanes.get(&self.serial).is_some_and(|lane| lane.ordered && lane.written);
            if live_ordered {
                None
            } else {
                let released = state.lag(self.serial);
                self.shared.sync_lag_flag(&state);
                Some(released)
            }
        };
        let Some(released) = released else {
            self.shared.slow_consumer(&format!("cause=orderedLaneBehind lane_sub={:?} lane_serial={}", self.sub, self.serial));
            return 0;
        };
        self.shared.wake();
        released
    }

    fn is_lagged(&self) -> bool {
        self.shared.lock().lanes.get(&self.serial).is_some_and(|lane| lane.lagged)
    }

    fn close(&self) {
        let removed = {
            let mut state = self.shared.lock();
            let removed = state.remove_lane(self.serial);
            self.shared.sync_lag_flag(&state);
            removed
        };
        drop(removed);
        self.shared.wake();
    }
}

struct WriterSlot {
    shared: Weak<Shared>,
    serial: u64,
    id: u64,
    filled: bool,
}

impl WriterSlot {
    /// Runs `f` on the slot's entry if it is still queued. The entry is taken out so `f` may
    /// lag the lane, and put back unless `f` answers `false`.
    fn with_entry(&self, f: impl FnOnce(&mut State, &mut Option<Bytes>, &mut Reservation) -> bool) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        {
            let mut state = shared.lock();
            let Some(lane) = state.lanes.get_mut(&self.serial) else {
                return;
            };
            let Some(index) = lane.queue.iter().position(|entry| matches!(entry, Entry::Slot { id, .. } if *id == self.id)) else {
                return;
            };
            let Some(Entry::Slot { id, number, recovery, mut frame, mut reservation }) = lane.queue.remove(index) else {
                unreachable!("position matched a slot");
            };
            if f(&mut state, &mut frame, &mut reservation)
                && let Some(lane) = state.lanes.get_mut(&self.serial)
            {
                lane.queue.insert(index, Entry::Slot { id, number, recovery, frame, reservation });
            }
            shared.sync_lag_flag(&state);
        }
        shared.wake();
    }
}

impl SlotFill for WriterSlot {
    fn fill(mut self: Box<Self>, bytes: Bytes) {
        self.filled = true;
        let serial = self.serial;
        self.with_entry(|state, frame, reservation| {
            if bytes.len() > reservation.bytes() {
                state.lag(serial);
                return false;
            }
            reservation.shrink_to(bytes.len());
            *frame = Some(bytes);
            true
        });
    }
}

impl Drop for WriterSlot {
    fn drop(&mut self) {
        if !self.filled {
            let serial = self.serial;
            self.with_entry(|state, _, _| {
                state.lag(serial);
                false
            });
        }
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn budget(total: usize, slack: usize) -> Arc<EventBudget> {
        Arc::new(EventBudget { total, slack, used: Mutex::new(0), wake: Notify::new(), lag_waiting: AtomicBool::new(false) })
    }

    /// A release paused between the lane's holding and the parent charge cannot be overtaken:
    /// a concurrent charge waits for the whole transition, so the bound holds at every moment.
    #[test]
    fn a_release_paused_midway_cannot_be_overtaken_by_a_charge() {
        let parent = budget(100, 50);
        let lane = LaneBudget::new(Arc::clone(&parent));
        assert!(lane.take(100, None));

        let (paused_tx, paused_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let releaser = {
            let lane = Arc::clone(&lane);
            std::thread::spawn(move || {
                MIDWAY.with(|hook| {
                    *hook.borrow_mut() = Some(Box::new(move || {
                        paused_tx.send(()).unwrap();
                        go_rx.recv().unwrap();
                    }));
                });
                lane.release(100);
            })
        };
        paused_rx.recv().unwrap();

        // Another lane is owed 50 bytes above the total (its guarantee). Were the release
        // not atomic it would be admitted now, on top of the not yet returned 100: 150.
        let other = LaneBudget::new(Arc::clone(&parent));
        let (done_tx, done_rx) = mpsc::channel();
        let taker = {
            let other = Arc::clone(&other);
            std::thread::spawn(move || {
                let taken = other.take(50, Some(50));
                done_tx.send(taken).unwrap();
            })
        };
        assert!(done_rx.recv_timeout(Duration::from_millis(200)).is_err(), "a charge must wait for the paused release");

        go_tx.send(()).unwrap();
        releaser.join().unwrap();
        assert!(done_rx.recv().unwrap());
        taker.join().unwrap();
        assert_eq!(*parent.ledger(), 50, "the release returned its 100, the charge took 50");
        assert_eq!(lane.held(), 0);
        assert_eq!(other.held(), 50);
    }
}

impl Shared {
    pub(crate) fn new(id: ConnectionId, origin: ConnectionOrigin, limits: WriterLimits, clock: Arc<AtomicU64>, log: Arc<OnceLock<LineSink>>) -> Self {
        let now = clock.load(Ordering::Relaxed);
        let state = State::default();
        Self {
            id,
            origin,
            narrowed: OnceLock::new(),
            limits,
            budget: Arc::new(EventBudget {
                total: limits.event_budget,
                slack: limits.max_snapshot,
                used: Mutex::new(0),
                wake: Notify::new(),
                lag_waiting: AtomicBool::new(false),
            }),
            reserve: OrderedReserve::new(limits.control_reserve, true),
            answers_waiting: OrderedReserve::new(limits.control_reserve + limits.event_budget, true),
            ordered_room: OrderedReserve::new(limits.ordered_queue, true),
            away: Arc::clone(&state.away),
            state: Mutex::new(state),
            clock,
            last_rx: AtomicU64::new(now),
            ping_since: AtomicU64::new(0),
            closing_since: AtomicU64::new(0),
            upgraded: AtomicBool::new(false),
            gone: CancellationToken::new(),
            abort: CancellationToken::new(),
            media: OnceLock::new(),
            appends_on: AtomicBool::new(false),
            patches_on: AtomicBool::new(false),
            tool_output: OnceLock::new(),
            log,
        }
    }

    /// `frame` (of lane `lane`, none for a control frame) is next in write order: through the coalescing for a `feedRanges` peer.
    fn through(&self, state: &mut State, lane: Option<u64>, frame: Bytes, hold: Hold) -> Work {
        if !self.appends_on.load(Ordering::Acquire) {
            return Work::Text(frame, hold.0);
        }
        let out = state.appends.admit(lane, frame, hold, tokio::time::Instant::now());
        state.ready.extend(out);
        match state.ready.pop_front() {
            Some((frame, holds)) => Work::Batch(frame, holds),
            None => Work::Held,
        }
    }

    /// `frame` as this peer is shown it: its tool outputs cut, when it announced `toolOutput`.
    fn shown(&self, frame: Bytes) -> Bytes {
        match self.tool_output.get() {
            Some(display) => crate::tool_output_cut::cut_frame(frame, display),
            None => frame,
        }
    }

    /// When what the coalescing holds leaves, if it holds anything.
    fn appends_due(&self) -> Option<tokio::time::Instant> {
        self.lock().appends.due()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wake(&self) {
        self.budget.wake.notify_one();
    }

    /// Takes `bytes` for lane `serial`, under the state lock.
    ///
    /// Invariant: a request that keeps the lane within its fair share `total / lanes` always
    /// succeeds, whatever the other lanes hold. Only the part of a lane above its share is
    /// borrowed, so the guarantees of all lanes sum to at most `total`; borrowers are lagged
    /// (queue dropped, bytes returned at once) before a lane within its share is refused, and
    /// a lane whose share shrank because a lane opened is lagged by [`Shared::shrink_shares`].
    /// A request above the share may still borrow free room, or revoke borrowers, up to a
    /// snapshot, which a lane must be able to hold to recover.
    fn take_for(&self, state: &mut State, serial: u64, bytes: usize) -> Option<Reservation> {
        let lane_budget = Arc::clone(&state.lanes.get(&serial)?.budget);
        let share = self.share(state);
        let target = lane_budget.held() + bytes;
        let guaranteed = target <= share;
        if !lane_budget.take(bytes, None) {
            if !guaranteed && target > share.max(self.limits.max_snapshot) {
                return None;
            }
            self.revoke_borrowers(state, serial, share);
            if !lane_budget.take(bytes, guaranteed.then_some(share)) {
                return None;
            }
        }
        Some(Reservation::new(bytes, lane_budget))
    }

    fn share(&self, state: &State) -> usize {
        self.limits.event_budget / state.lanes.len().max(1)
    }

    /// Lags every lane other than `except` that holds more than `share`.
    fn revoke_borrowers(&self, state: &mut State, except: u64, share: usize) {
        let over: Vec<u64> = state.lanes.iter().filter(|(serial, lane)| **serial != except && lane.budget.held() > share).map(|(serial, _)| *serial).collect();
        for serial in over {
            state.lag(serial);
        }
        self.sync_lag_flag(state);
    }

    /// A lane opened, so every share shrank: lanes above their new share lag at once.
    fn shrink_shares(&self, state: &mut State) {
        let share = self.share(state);
        self.revoke_borrowers(state, u64::MAX, share);
    }

    fn sync_lag_flag(&self, state: &State) {
        self.budget.lag_waiting.store(state.recoverable().is_some(), Ordering::Release);
    }

    pub(crate) fn mark_upgraded(&self) {
        self.upgraded.store(true, Ordering::Release);
    }

    pub(crate) fn is_upgraded(&self) -> bool {
        self.upgraded.load(Ordering::Acquire)
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing_since.load(Ordering::Acquire) != 0
    }

    pub(crate) fn closing(&self) -> Option<Closing> {
        self.lock().closing
    }

    pub(crate) fn media(&self) -> Option<&Arc<dyn HostMediaSink>> {
        self.media.get()
    }

    pub(crate) fn id(&self) -> ConnectionId {
        self.id
    }

    pub(crate) fn origin(&self) -> &ConnectionOrigin {
        self.narrowed.get().unwrap_or(&self.origin)
    }

    /// Takes `origin` instead of the listener's. False when one was taken already.
    pub(crate) fn narrow(&self, origin: ConnectionOrigin) -> bool {
        self.narrowed.set(origin).is_ok()
    }

    /// Any received frame: the peer is alive.
    pub(crate) fn note_rx(&self) {
        self.last_rx.store(self.clock.load(Ordering::Relaxed), Ordering::Release);
        self.ping_since.store(0, Ordering::Release);
    }

    /// Starts closing once. With `drain`, control frames already queued are still written
    /// before the close frame; otherwise they are discarded. Lanes are always released.
    pub(crate) fn begin_close(&self, closing: Closing, drain: bool) -> bool {
        let lanes = {
            let mut state = self.lock();
            if state.closing.is_some() {
                return false;
            }
            state.closing = Some(closing);
            if !drain {
                state.control.clear();
                state.pings = 0;
            }
            state.lagged.clear();
            state.recovering = None;
            state.by_sub.clear();
            // Clear on disconnect: no held append or coalesced frame outlives the connection.
            state.appends.clear();
            state.ready.clear();
            let lanes = std::mem::take(&mut state.lanes);
            self.sync_lag_flag(&state);
            lanes
        };
        for lane in lanes.values() {
            lane.budget.void();
        }
        let now = self.clock.load(Ordering::Relaxed);
        self.closing_since.store(now, Ordering::Release);
        self.gone.cancel();
        drop(lanes);
        self.wake();
        true
    }

    /// Queues `frame` when the control reserve takes it within `room`; `None` when it has no room for it now.
    fn try_queue_control(&self, frame: &Bytes, release: Option<SubscriptionId>, room: usize) -> Option<Result<(), SinkClosed>> {
        let mut state = self.lock();
        if state.closing.is_some() {
            return Some(Err(SinkClosed));
        }
        let hold = self.reserve.try_take_within(room, frame.len())?;
        let number = state.number();
        state.control.push_back(Queued { number, frame: frame.clone(), release, hold });
        state.after_control = number + 1;
        drop(state);
        self.wake();
        Some(Ok(()))
    }

    fn queue_control(&self, frame: Bytes, release: Option<SubscriptionId>) -> Result<(), SinkClosed> {
        if let Some(queued) = self.try_queue_control(&frame, release, self.reserve.total) {
            return queued;
        }
        self.slow_consumer(&format!(
            "cause=controlReserve frame_bytes={} frame_kind={} held_bytes={}",
            frame.len(),
            kind_of(&frame),
            self.reserve.used.load(Ordering::Acquire)
        ));
        Err(SinkClosed)
    }

    /// [`Self::queue_control`] that waits for the reserve's room instead of closing; ends with the connection. The answers
    /// waiting hold at most `queueBytes` between them: a peer that keeps asking and reads nothing is a slow consumer once
    /// they would hold more, whatever it sends meanwhile.
    ///
    /// A server request sent this way is one of those that waited for the client to connect: they follow each other within half
    /// of the reserve (one that is larger, alone), so the answers to what the client asks as it connects, which may not wait,
    /// find room beside them.
    async fn queue_answer(self: Arc<Self>, frame: Bytes) -> Result<(), SinkClosed> {
        let room = if crate::append_batch::method_of(&frame).is_some() { self.reserve.total / 2 } else { self.reserve.total };
        if let Some(queued) = self.try_queue_control(&frame, None, room) {
            return queued;
        }
        let Some(_waiting) = self.answers_waiting.try_take(frame.len()) else {
            self.slow_consumer(&format!(
                "cause=answersWaiting frame_bytes={} waiting_bytes={} held_bytes={}",
                frame.len(),
                self.answers_waiting.used.load(Ordering::Acquire),
                self.reserve.used.load(Ordering::Acquire)
            ));
            return Err(SinkClosed);
        };
        loop {
            // Armed before the attempt, so room returned between the attempt and the wait is not missed.
            let returned = self.reserve.returned.notified();
            tokio::pin!(returned);
            returned.as_mut().enable();
            if let Some(queued) = self.try_queue_control(&frame, None, room) {
                return queued;
            }
            tokio::select! {
                () = &mut returned => {}
                () = self.gone.cancelled() => return Err(SinkClosed),
            }
        }
    }

    /// The peer reads nothing, not even the ordered class: close, dropping what is queued. The close frame says only
    /// `slowConsumer`; what was owed when it came (`cause`, and every queue's frames by kind) is known here alone, so it is
    /// written to the daemon log as one line, taken before the queues are dropped.
    fn slow_consumer(&self, cause: &str) {
        let held = self.held_report();
        if self.begin_close(Closing::Send(CloseCode::SlowConsumer), false) {
            let line = format!(
                "connection slowConsumer id={} {cause} ordered_room_bytes={} event_budget_bytes={} {held}",
                self.id.0,
                self.ordered_room.used.load(Ordering::Acquire),
                *self.budget.ledger()
            );
            tracing::warn!("{line}");
            if let Some(log) = self.log.get() {
                log(&line);
            }
        }
    }

    /// What every queue holds, by frame kind (`method`; `response` for an answer), the biggest holders first: the control
    /// queue and the eight heaviest lanes.
    fn held_report(&self) -> String {
        let state = self.lock();
        let mut control = Held::default();
        for queued in &state.control {
            control.add(kind_of(&queued.frame), queued.frame.len());
        }
        let mut lanes: Vec<(usize, String)> = state
            .lanes
            .values()
            .map(|lane| {
                let mut held = Held::default();
                for entry in &lane.queue {
                    match entry {
                        Entry::Frame { frame, .. } => held.add(kind_of(frame), entry.bytes()),
                        Entry::Slot { frame, .. } => held.add("snapshot".to_owned(), entry.bytes().max(frame.as_ref().map_or(0, Bytes::len))),
                    }
                }
                let line = format!("lane sub={:?} ordered={} written={} lagged={} {}", lane.sub, lane.ordered, lane.written, lane.lagged, held.render());
                (held.bytes, line)
            })
            .collect();
        lanes.sort_by_key(|lane| std::cmp::Reverse(lane.0));
        let total = lanes.len();
        let shown: Vec<String> = lanes.into_iter().take(8).map(|(_, line)| line).collect();
        format!("control {} lanes={total} [{}]", control.render(), shown.join("; "))
    }

    fn queue_ping(&self) -> bool {
        let mut state = self.lock();
        if state.closing.is_some() {
            return false;
        }
        state.pings += 1;
        drop(state);
        self.wake();
        true
    }

    /// One heartbeat tick `t` for this connection (P §4.7).
    pub(crate) fn on_tick(&self, t: u64) {
        let closing_since = self.closing_since.load(Ordering::Acquire);
        if closing_since != 0 {
            // A close that the peer does not complete within a tick is abandoned.
            if closing_since + 1 < t {
                self.abort.cancel();
            }
            return;
        }
        let last_rx = self.last_rx.load(Ordering::Acquire);
        if !self.is_upgraded() {
            if last_rx + 1 < t {
                self.begin_close(Closing::Peer, false);
                self.abort.cancel();
            }
            return;
        }
        let ping = self.ping_since.load(Ordering::Acquire);
        if ping != 0 {
            if ping + 2 <= t {
                self.begin_close(Closing::Send(CloseCode::PeerUnresponsive), false);
            }
        } else if last_rx + 1 < t && self.queue_ping() {
            self.ping_since.store(t, Ordering::Release);
        }
    }

    /// The next thing the writer task does. Pings first; once closing, the control frames still
    /// queued and then the close frame; else recovery of the oldest lagged lane once the budget
    /// holds a snapshot, then the next text frame in queue order ([`State::next_in_order`]).
    fn next_work(&self) -> Work {
        let mut state = self.lock();
        let work = self.next_work_in(&mut state);
        state.give_back();
        work
    }

    fn next_work_in(&self, state: &mut State) -> Work {
        if state.pings > 0 {
            state.pings -= 1;
            return Work::Ping;
        }
        if let Some(closing) = state.closing {
            return match state.control.pop_front() {
                Some(queued) => Work::Text(queued.frame, queued.hold),
                None => Work::Close(closing),
            };
        }
        // What the coalescing let go goes before anything picked after it; a window that ended lets its appends go.
        if self.appends_on.load(Ordering::Acquire) {
            let out = state.appends.fire(tokio::time::Instant::now());
            state.ready.extend(out);
            if let Some((frame, holds)) = state.ready.pop_front() {
                return Work::Batch(frame, holds);
            }
        }
        if let Some(serial) = state.recoverable()
            && let Some(reservation) = self.take_for(state, serial, self.limits.max_snapshot)
        {
            state.lagged.retain(|lagged| *lagged != serial);
            state.recovering = Some(serial);
            self.sync_lag_flag(state);
            if let Some(lane) = state.lanes.get(&serial) {
                return Work::Recover { recovery: lane.recovery.clone(), sub: lane.sub.clone(), serial, reservation };
            }
        }
        let serial = match state.next_in_order() {
            None => return Work::Idle,
            Some(Pick::Control) => {
                let queued = state.control.pop_front().expect("the pick is the control head");
                if let Some(serial) = queued.release.and_then(|sub| state.by_sub.get(&sub).copied())
                    && let Some(lane) = state.lanes.get_mut(&serial)
                {
                    lane.released = true;
                }
                // The reserve stays charged until the socket has taken the frame.
                return self.through(state, None, queued.frame, (queued.hold, None));
            }
            Some(Pick::Lane(serial)) => serial,
        };
        let lane = state.lanes.get_mut(&serial).expect("the picked lane exists");
        lane.written = true;
        let ordered = lane.ordered;
        let (frame, reservation, from, was_slot) = match lane.queue.pop_front() {
            Some(Entry::Frame { frame, reservation, from, .. }) => (frame, reservation, from, false),
            Some(Entry::Slot { frame: Some(frame), reservation, .. }) => (frame, reservation, None, true),
            _ => unreachable!("next_in_order checked the head"),
        };
        drained(&mut lane.queue);
        if was_slot && state.recovering == Some(serial) {
            state.recovering = None;
            self.sync_lag_flag(state);
        }
        if ordered && !was_slot {
            // An ordered frame holds the ordered reserve, which no lag can void.
            return self.through(state, Some(serial), frame, (reservation, from));
        }
        // From here the frame belongs to the writer, not to the lane: a lag cannot take it
        // back, and it stays charged until the socket has taken it.
        let bytes = reservation.bytes();
        drop(reservation);
        if !self.budget.try_take(bytes) {
            self.budget.force_take(bytes);
        }
        let budget: Arc<dyn ByteBudget> = self.budget.clone();
        self.through(state, Some(serial), frame, (Reservation::new(bytes, budget), None))
    }

    /// After a recovery attach returned: a lane that is still lagged and still the recovering
    /// one got neither a snapshot slot nor a new lag, so the feed refused it; it is removed so
    /// one dead lane cannot hold the connection's single recovery turn.
    fn recovery_returned(&self, serial: u64) {
        let dead = {
            let mut state = self.lock();
            let failed = state.recovering == Some(serial) && state.lanes.get(&serial).is_some_and(|lane| lane.lagged);
            let dead = failed.then(|| state.remove_lane(serial)).flatten();
            self.sync_lag_flag(&state);
            dead
        };
        drop(dead);
    }
}
/// The writer task: the only code that awaits the socket for outbound frames.
pub(crate) async fn write_loop<W: SocketWrite>(shared: Arc<Shared>, mut socket: W) {
    loop {
        let step = match shared.next_work() {
            Work::Text(frame, hold) => {
                let sent = write_text(&shared, &mut socket, shared.shown(frame)).await;
                // The bytes return to the budget when the socket has taken the frame.
                drop(hold);
                sent
            }
            Work::Batch(frame, holds) => {
                // Written anew here, with no lock held.
                let frame = match holds.iter().find_map(|(_, from)| *from) {
                    Some(first) => covering(&frame, first),
                    None => frame,
                };
                let sent = write_text(&shared, &mut socket, shared.shown(frame)).await;
                drop(holds);
                sent
            }
            Work::Held => true,
            Work::Ping => guarded(&shared, socket.ping()).await,
            Work::Recover { recovery, sub, serial, reservation } => {
                recovery.recover(sub, reservation);
                shared.recovery_returned(serial);
                true
            }
            Work::Close(Closing::Send(code)) => {
                guarded(&shared, socket.close(code)).await;
                return;
            }
            Work::Close(Closing::Peer) => return,
            Work::Idle => match shared.appends_due() {
                // A coalescing window ends on the clock, not on a new frame.
                Some(due) => tokio::select! {
                    () = shared.budget.wake.notified() => true,
                    () = mixdog_rt::time::sleep_until(due) => true,
                    () = shared.abort.cancelled() => false,
                },
                None => tokio::select! {
                    () = shared.budget.wake.notified() => true,
                    () = shared.abort.cancelled() => false,
                },
            },
        };
        if !step {
            // The socket failed or was abandoned: nothing more can be written.
            shared.begin_close(Closing::Peer, false);
            shared.abort.cancel();
            return;
        }
    }
}

async fn write_text<W: SocketWrite>(shared: &Shared, socket: &mut W, frame: Bytes) -> bool {
    let frame = if matches!(shared.origin(), ConnectionOrigin::Relay { .. }) {
        // All subscription delivery (including replay and resnapshots) passes this boundary,
        // even on an SSH listener narrowed to a relay origin. Fail closed on malformed frames.
        let Ok(frame) = relay_frame(frame) else { return false };
        frame
    } else {
        frame
    };
    guarded(shared, socket.text(frame)).await
}

fn relay_frame(frame: Bytes) -> serde_json::Result<Bytes> {
    use serde_json::{Value, from_slice, from_str, json, to_vec, value::RawValue};

    // Read only the envelope on the usual path; leave unrelated frames byte-for-byte intact.
    let envelope: BTreeMap<&str, &RawValue> = from_slice(&frame)?;
    let method: Option<String> = envelope.get("method").map(|raw| from_str(raw.get())).transpose()?;
    let remote = mixdog_protocol::SectionName::Remote;
    match method.as_deref() {
        Some("app/snapshot") => {
            let mut snapshot: Value = from_slice(&frame)?;
            if let Some(sections) = snapshot["params"]["sections"].as_array_mut() {
                sections.retain(|section| section["section"] != remote.wire());
            }
            to_vec(&snapshot).map(Bytes::from)
        }
        Some(method) if method == remote.notification_method() => {
            let mut update: Value = from_slice(&frame)?;
            let params = &update["params"];
            // Keep the feed position contiguous and clear any previously held value.
            update["params"] = json!({ "section": remote.wire(), "key": params["key"], "revision": params["revision"], "removed": true });
            to_vec(&update).map(Bytes::from)
        }
        _ => Ok(frame),
    }
}

#[cfg(test)]
mod absent_peer_tests {
    use futures::FutureExt;

    use super::*;
    use crate::latest_wins::reads;

    struct NoRecovery;

    impl LaneRecovery for NoRecovery {
        fn recover(&self, _: SubscriptionId, _: Reservation) {}
    }

    /// A phone's connection whose socket is the test: it takes a frame only when asked to.
    struct Phone {
        shared: Arc<Shared>,
        sink: ConnectionWriter,
        seq: u64,
    }

    impl Phone {
        fn new() -> Self {
            let origin = ConnectionOrigin::Relay { peer_id: "p1".into() };
            let shared = Arc::new(Shared::new(ConnectionId(1), origin, WriterLimits::new(&Limits::default()), Arc::new(AtomicU64::new(1)), Arc::default()));
            let sink = ConnectionWriter::new(Arc::clone(&shared));
            sink.coalesce_appends();
            sink.patch_sections();
            Self { shared, sink, seq: 0 }
        }

        /// An ordered lane whose response is written.
        fn lane(&self, name: &str) -> Arc<dyn Lane> {
            let (lane, release) = self.sink.open_ordered_lane(SubscriptionId::from(name), Arc::new(NoRecovery)).unwrap();
            self.sink.send_control_release(Bytes::from_static(b"{}"), release).unwrap();
            assert_eq!(self.take().unwrap().0, "{}");
            lane
        }

        /// The next frame of `feed` on `lane`: conversation `thread`'s row.
        fn row(&mut self, lane: &Arc<dyn Lane>, feed: &str, thread: &str) {
            self.seq += 1;
            let frame = Bytes::from(format!(
                r#"{{"method":"thread/summary/updated","params":{{"thread":{{"id":"{thread}"}}}},"feed":{{"id":"{feed}","epoch":"e","seq":{}}}}}"#,
                self.seq
            ));
            lane.push(lane.try_reserve(frame.len()).unwrap(), frame);
        }

        /// The next frame the socket takes, as the writer hands it over, and the first position it is to stand for.
        fn take(&self) -> Option<(String, Option<u64>)> {
            match self.shared.next_work() {
                Work::Batch(frame, holds) => Some((String::from_utf8(frame.to_vec()).unwrap(), holds[0].1)),
                Work::Idle => None,
                _ => unreachable!("only frames are queued"),
            }
        }

        /// Every app row the socket takes now: its conversation and the positions it stands for.
        fn rows(&self) -> Vec<(String, u64, u64)> {
            std::iter::from_fn(|| self.take())
                .map(|(frame, from)| {
                    let frame: serde_json::Value = serde_json::from_str(&frame).unwrap();
                    assert!(frame["feed"].get("from").is_none(), "the frame is written anew by the write loop, not under the lock");
                    let seq = frame["feed"]["seq"].as_u64().unwrap();
                    (frame["params"]["thread"]["id"].as_str().unwrap().to_owned(), from.unwrap_or(seq), seq)
                })
                .collect()
        }

        /// Whether the writer was woken since this was last asked.
        fn woken(&self) -> bool {
            self.shared.budget.wake.notified().now_or_never().is_some()
        }
    }

    fn row(thread: &str, from: u64, seq: u64) -> (String, u64, u64) {
        (thread.to_owned(), from, seq)
    }

    /// A phone that is there costs a publisher no reading, however far behind its socket is, and a feed that is not the app's none
    /// at any time.
    #[test]
    fn only_an_app_frame_for_an_absent_phone_is_read() {
        let mut phone = Phone::new();
        let feeds = ["app", "fs:C:/repo", "lsp:C:/repo"];
        let lanes = feeds.map(|feed| phone.lane(feed));
        let before = reads();
        for away in [false, true, false] {
            phone.sink.set_away(away);
            for (feed, lane) in feeds.iter().zip(&lanes) {
                let at = reads();
                for _ in 0..3 {
                    phone.row(lane, feed, "a");
                }
                assert_eq!(reads() - at, if away && *feed == "app" { 3 } else { 0 }, "{feed}, away: {away}");
            }
        }
        assert_eq!(reads() - before, 3);
    }

    /// Frames the socket had not taken as the phone left were not read: they are written on, and what follows them is still cut down
    /// to the last, every position covered once and in order.
    #[test]
    fn frames_still_queued_as_the_phone_leaves_are_written_and_the_later_ones_cut_down_behind_them() {
        let mut phone = Phone::new();
        let app = phone.lane("app");
        for thread in ["a", "b"] {
            phone.row(&app, "app", thread);
        }
        phone.sink.set_away(true);
        for thread in ["a", "c", "a"] {
            phone.row(&app, "app", thread);
        }
        assert_eq!(phone.rows(), [row("a", 1, 1), row("b", 2, 2)]);
        // Back, and gone again before its socket took anything: a frame of the time it was there lies between.
        phone.sink.set_away(false);
        phone.row(&app, "app", "d");
        phone.sink.set_away(true);
        phone.row(&app, "app", "a");
        assert_eq!(phone.rows(), Vec::new(), "it lies behind a frame that waits");
        let held: usize = phone.shared.lock().lanes.values().flat_map(|lane| &lane.queue).map(Entry::bytes).sum();
        assert_eq!(phone.sink.waiting_bytes(), held, "and is counted with it");
        phone.sink.set_away(false);
        assert_eq!(phone.rows(), [row("c", 3, 4), row("d", 5, 6), row("a", 7, 7)], "a frame that was not read stands for the one left out before it");
    }

    /// Publishing for an absent phone wakes the writer only for a frame it can write.
    #[test]
    fn a_frame_that_waits_for_the_return_wakes_nothing() {
        let mut phone = Phone::new();
        let (app, files) = (phone.lane("app"), phone.lane("fs:C:/repo"));
        phone.sink.set_away(true);
        phone.woken();
        phone.row(&app, "app", "a");
        assert!(!phone.woken());
        phone.row(&files, "fs:C:/repo", "a");
        assert!(phone.woken());
        phone.sink.set_away(false);
        assert!(phone.woken());
        phone.row(&app, "app", "a");
        assert!(phone.woken());
    }
}

#[cfg(test)]
mod give_back_tests {
    use super::*;

    #[test]
    fn a_drained_queue_gives_back_its_peak_capacity_and_a_used_one_keeps_it() {
        let mut state = State::default();
        state.lagged.extend(0..1000u64);
        state.give_back();
        assert!(state.lagged.capacity() >= 1000, "a queue in use keeps its capacity");
        state.lagged.clear();
        state.give_back();
        assert!(state.lagged.capacity() <= RETAINED);
        for serial in 0..1000u64 {
            state.by_sub.insert(SubscriptionId::from(format!("sub-{serial}")), serial);
        }
        state.by_sub.clear();
        state.give_back();
        assert!(state.by_sub.capacity() <= RETAINED, "the subscription map gives back its lanes' capacity");
    }
}
