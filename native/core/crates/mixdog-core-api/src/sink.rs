//! Connection writer API (P §6.5): implemented by `mixdog-app-server-transport`, used by the
//! server (control lane) and by every feed (subscription lanes).
//!
//! The connection's `queueBytes` is split into the control reserve (responses, errors, server
//! requests, `serverRequest/resolved`; never dropped) and one event budget shared by all
//! droppable lanes, with no per-lane minimum. Ordered lanes' frames (never dropped either) hold
//! their own room, `orderedQueueBytes`, which admits one frame of any size while empty. One writer task per
//! connection writes pings first and every text frame in the order it was queued on the
//! connection: nothing overtakes a frame queued earlier, except that
//! a lane's frames wait for the response that opens it and a lagged lane's recovery snapshot may
//! land after frames queued meanwhile. Bytes return to the budget when a frame is handed to the
//! socket. No method here waits: producers never wait on a socket; a full budget is answered
//! by lag (droppable feeds) or close (the ordered class).
//!
//! Ordering contract per lane: a lane opens gated; the writer drains none of its frames until
//! the response that carries its [`LaneRelease`] has been written on the control lane
//! ([`ConnectionSink::send_control_release`]). Inside a lane, the writer never sends past an
//! unfilled [`SnapshotSlot`]. So the wire order is always: response → replay frames or the
//! snapshot → live frames.

use std::sync::Arc;

use bytes::Bytes;

use crate::ids::ConnectionId;
use crate::ids::SubscriptionId;

/// The connection is closed; the frame was not queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SinkClosed;

/// The connection's event budget lacks the requested bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetFull;

/// One connection's writer, as seen by the server and the feeds. Closing a connection is the
/// transport's own API (close codes are wire types); feeds never close connections.
pub trait ConnectionSink: Send + Sync {
    fn id(&self) -> ConnectionId;

    /// Queues a connection-scoped frame on the control lane. Exhausting the control reserve
    /// closes the connection with 4000 `slowConsumer` and answers [`SinkClosed`].
    fn send_control(&self, frame: Bytes) -> Result<(), SinkClosed>;

    /// [`Self::send_control`] for the answer of a request served off the reader's turn: it is queued once the control
    /// reserve has the room, however long the frames ahead of it take to reach the socket, and [`SinkClosed`] only when
    /// the connection ends meanwhile. A client that asks for several large answers at once (a list page and a transcript
    /// read) gets them one behind the other; one that reads nothing is ended by its heartbeat, not by its own answers.
    /// A sink without a reserve queues at once.
    fn send_answer(&self, frame: Bytes) -> std::pin::Pin<Box<dyn Future<Output = Result<(), SinkClosed>> + Send>> {
        Box::pin(std::future::ready(self.send_control(frame)))
    }

    /// [`Self::send_control`] for the response that opens a subscription: once `frame` is
    /// written, the lane named by `release` is ungated. Consuming the release is the only way
    /// to ungate a lane, so no lane frame can precede its response.
    fn send_control_release(&self, frame: Bytes, release: LaneRelease) -> Result<(), SinkClosed>;

    /// Opens a gated, empty lane for `sub` ([`crate::feed::subscribe`] is the only caller).
    /// `recovery` is called by the writer when this lane is the oldest lagged lane and the free
    /// event budget reaches `maxSnapshotBytes`.
    fn open_lane(&self, sub: SubscriptionId, recovery: Arc<dyn LaneRecovery>) -> Result<(Arc<dyn Lane>, LaneRelease), SinkClosed>;

    /// [`Self::open_lane`] for a feed whose events are never dropped (the ordered class): its
    /// frames hold the ordered event room (`orderedQueueBytes`), and once anything of it was
    /// written a failed reservation closes the connection with 4000 `slowConsumer` instead of lagging. A sink
    /// without the class opens a plain lane.
    fn open_ordered_lane(&self, sub: SubscriptionId, recovery: Arc<dyn LaneRecovery>) -> Result<(Arc<dyn Lane>, LaneRelease), SinkClosed> {
        self.open_lane(sub, recovery)
    }

    /// The peer announced `feedRanges` at initialize: it folds a frame that stands for a run of feed positions (`feed.from`), so
    /// the writer may coalesce a thread's consecutive text appends for it. A sink that does not coalesce ignores it.
    fn coalesce_appends(&self) {}

    /// The peer announced `sectionPatches` at initialize: its lanes take a section frame in its patch form
    /// ([`Lane::folds_patches`]). A sink that ignores it is sent every value whole.
    fn patch_sections(&self) {}

    /// The peer announced `toolOutput` at initialize: the notification frames written to it carry each tool output cut to `chars`
    /// characters and `lines` lines. A sink that does not cut ignores it.
    fn cut_tool_output(&self, _chars: usize, _lines: usize) {}

    /// The peer announced `host.media` at initialize: the binary frames it sends from here on (X17, the pictures of a browser
    /// view) are handed to `media`. A connection that was not given one is closed by its first binary frame. A sink that reads
    /// no binary frame ignores it.
    fn accept_host_media(&self, _media: Arc<dyn crate::HostMediaSink>) {}
}

/// One subscription's ordered lane inside a connection.
pub trait Lane: Send + Sync {
    fn sub(&self) -> SubscriptionId;

    /// The connection the lane writes to; `None` for a lane that names none.
    fn connection(&self) -> Option<ConnectionId> {
        None
    }

    /// Whether the peer folds a section's patch on the value it holds ([`ConnectionSink::patch_sections`]).
    fn folds_patches(&self) -> bool {
        false
    }

    /// Whether a returning client on this lane is sent a snapshot once that is fewer bytes than what it missed (a phone's lane:
    /// its link pays for every frame). Any other lane is replayed whatever the feed still holds.
    fn prefers_snapshot(&self) -> bool {
        false
    }

    /// The bytes of the last snapshot of the lane's window, told by a feed whose lanes may be held while the peer is away: what
    /// the lane compares the frames the peer misses with.
    fn snapshot_is(&self, _bytes: usize) {}

    /// Reserves bytes for frames: from the connection's shared event budget, or for an ordered
    /// lane from the ordered event room.
    fn try_reserve(&self, bytes: usize) -> Result<Reservation, BudgetFull>;

    /// Reserves bytes for a snapshot slot, always from the event budget.
    fn try_reserve_snapshot(&self, bytes: usize) -> Result<Reservation, BudgetFull> {
        self.try_reserve(bytes)
    }

    /// Appends `frame`, holding `reservation` (≥ `frame.len()`) until the frame is written.
    /// On a lagged or closed lane the frame is discarded and the bytes return at once.
    fn push(&self, reservation: Reservation, frame: Bytes);

    /// Appends a placeholder filled later, in order; the writer stops at it until it is
    /// filled. On a lagged lane this ends the lag (the recovery snapshot).
    fn push_slot(&self, reservation: Reservation) -> SnapshotSlot;

    /// Enters `Lagged`: releases every unwritten frame of this lane, including any snapshot
    /// slot, and queues the lane for writer-driven recovery (oldest lag first, one at a time
    /// per connection). Returns the released bytes. Other lanes keep their frames.
    fn lag(&self) -> usize;

    fn is_lagged(&self) -> bool;

    /// Removes the lane and releases its unwritten frames (unsubscribe, detach).
    fn close(&self);
}

/// Writer-driven lag recovery (SPEC §4.2, P §6.5 step 3), supplied by
/// [`crate::feed::subscribe`]: it re-enters the feed's attach with
/// [`crate::feed::AttachStart::Recover`]. Called on the writer task; never waits.
pub trait LaneRecovery: Send + Sync {
    /// `reservation` holds `maxSnapshotBytes` for the recovery snapshot.
    fn recover(&self, sub: SubscriptionId, reservation: Reservation);
}

/// Returns reserved bytes to a connection's event budget.
pub trait ByteBudget: Send + Sync {
    fn release(&self, bytes: usize);
}

/// Bytes taken from an event budget; dropping it returns the bytes.
#[must_use]
pub struct Reservation {
    bytes: usize,
    budget: Arc<dyn ByteBudget>,
}

impl Reservation {
    /// Created by the transport after taking `bytes` from `budget`.
    pub fn new(bytes: usize, budget: Arc<dyn ByteBudget>) -> Self {
        Self { bytes, budget }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Splits off `bytes` into a new reservation; `None` if fewer are held.
    pub fn split(&mut self, bytes: usize) -> Option<Reservation> {
        if bytes > self.bytes {
            return None;
        }
        self.bytes -= bytes;
        Some(Reservation { bytes, budget: Arc::clone(&self.budget) })
    }

    /// Returns everything above `bytes` to the budget.
    pub fn shrink_to(&mut self, bytes: usize) {
        if bytes < self.bytes {
            self.budget.release(self.bytes - bytes);
            self.bytes = bytes;
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.bytes > 0 {
            self.budget.release(self.bytes);
        }
    }
}

impl std::fmt::Debug for Reservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reservation").field("bytes", &self.bytes).finish()
    }
}

/// Transport side of a snapshot slot.
pub trait SlotFill: Send {
    /// Fills the slot and releases the reservation's excess. A frame larger than the slot's
    /// reservation lags the lane. Dropping an unfilled `SlotFill` lags the lane too.
    fn fill(self: Box<Self>, frame: Bytes);
}

/// A placeholder in a lane, filled with the encoded snapshot once it exists.
#[must_use]
pub struct SnapshotSlot {
    fill: Box<dyn SlotFill>,
}

impl SnapshotSlot {
    pub fn new(fill: Box<dyn SlotFill>) -> Self {
        Self { fill }
    }

    pub fn fill(self, frame: Bytes) {
        self.fill.fill(frame)
    }
}

/// Ungates one lane when the response carrying it is written. Created by
/// [`ConnectionSink::open_lane`], consumed by [`ConnectionSink::send_control_release`].
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct LaneRelease {
    connection: ConnectionId,
    sub: SubscriptionId,
}

impl LaneRelease {
    pub fn new(connection: ConnectionId, sub: SubscriptionId) -> Self {
        Self { connection, sub }
    }

    pub fn connection(&self) -> ConnectionId {
        self.connection
    }

    pub fn sub(&self) -> &SubscriptionId {
        &self.sub
    }
}
