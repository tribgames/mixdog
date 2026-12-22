//! The relay bridge (LR §9): per `client-open`, one connection to the current target core — an
//! in-process relay connection for this PC's own core ([`local`]), or a WebSocket to the SSH
//! tunnel endpoint of a server core ([`ws`]) — carrying the peer id.
//! Decrypted frames cross byte for byte in both directions without being parsed; `client-close`,
//! a revoke, or the loss of the relay leg or the target closes the bridged socket; a core's close
//! code (1001 draining, 4002 version) is forwarded to the phone as the close.
//!
//! Each peer is two tasks: a pump that forwards the phone's frames to the core and reads the core's frames into the peer's
//! phone-bound queue, and a writer that delivers that queue in order. A reply waiting for the phone's stream holds only the
//! writer, so the phone's requests, cancels and input keep reaching the core; a stalled phone stops only its own tasks (DS-REM-5).
//! While the phone is away (its session kept for its return) the core connection is read on, so the core never waits on that
//! phone: what it sends is held by the kept session, counted against what kept sessions hold together ([`Bridge::set_away`]). The
//! connection is told too ([`Upstream::away_core`]), so that its core holds the threads back until the phone returns.

pub mod local;
pub mod ws;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use mixdog_app_protocol::limits::Limits;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

/// The header the core's SSH listener reads to set `ConnectionOrigin::Relay { peer_id }`.
pub use mixdog_app_server_transport::websocket::RELAY_PEER_HEADER;
/// Frames queued per peer before `from_phone` refuses (Node's `REMOTE_CLIENT_PENDING_FRAMES`).
const PEER_QUEUE: usize = 256;
/// Frames of all phones the core has not taken at once (Node's `MAX_PENDING_REMOTE_TOTAL_FRAMES`, `remote-relay-clients.ts:24`).
pub const MAX_TOTAL_FRAMES: usize = 512;
/// Bytes of the core's frames one peer holds that the phone's stream has not taken yet: read from the core and waiting in the
/// peer's queue, or handed to the sink and not yet in the stream. A frame counts as at least [`TO_PHONE_FRAME_MIN`] and at most
/// the whole room, so a frame larger than the room is held alone. With the room full the pump stops reading the core's socket
/// (it still forwards the phone's frames, keeps the socket alive: [`Upstream::keep_alive`], and watches its end:
/// [`Upstream::end_signal`]), and the core's connection writer holds what follows under its own budget.
pub const TO_PHONE_BYTES: u32 = 8 << 20;
/// What each held frame counts as at least: a peer holds at most 256 of the core's frames.
const TO_PHONE_FRAME_MIN: u32 = TO_PHONE_BYTES / 256;
/// Normal closure, sent upstream for `client-close`.
pub const CLOSE_NORMAL: u16 = 1000;
/// The target could not be reached.
pub const CLOSE_TRY_AGAIN_LATER: u16 = 1013;
pub const CLOSE_GOING_AWAY: u16 = 1001;
pub const CLOSE_VERSION: u16 = 4002;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Debug)]
pub enum UpEvent {
    Frame(Frame),
    Closed { code: u16, reason: String },
}

#[derive(Debug, thiserror::Error)]
#[error("the target core could not be reached")]
pub struct DialError;

/// The core's end of a connection whose phone may be away.
pub trait AwayCore: Send + Sync {
    /// Its phone is away, or back.
    fn set_away(&self, away: bool);
    /// The bytes it holds back for the phone's return; none while the phone is here.
    fn waiting_bytes(&self) -> u64;
}

/// One bridged socket to a core.
#[async_trait]
pub trait Upstream: Send {
    async fn send(&mut self, frame: Frame) -> Result<(), DialError>;
    /// `None` when the socket ended without a close frame.
    async fn recv(&mut self) -> Option<UpEvent>;
    async fn close(&mut self, code: u16);
    /// Tells the core this end is alive without reading anything. The core's heartbeat (P §4.7) closes a socket that is silent
    /// for two ticks after a ping, and a ping is answered only by reading ([`recv`](Self::recv)); while the bridge holds a frame
    /// for a phone that is not taking frames it reads nothing, so it says this once a tick instead. `Err` once the socket is gone.
    /// A core without a heartbeat needs nothing.
    async fn keep_alive(&mut self) -> Result<(), DialError> {
        Ok(())
    }

    /// The connection's end apart from what it delivers: cancelled once it has begun to end, whatever is still unread. `None` for a
    /// socket whose end arrives only behind its frames (a WebSocket: its TCP stream has no other signal, and a write that succeeds
    /// proves nothing); while the bridge reads nothing of such a socket its end cannot be seen ([`Bridge::core_live`]).
    fn end_signal(&self) -> Option<CancellationToken> {
        None
    }

    /// The core's end, to be told that the phone is away or back ([`Bridge::set_away`]). `None` for a socket that cannot say so (a
    /// WebSocket): its core sends on, and the kept session holds all of it.
    fn away_core(&self) -> Option<Arc<dyn AwayCore>> {
        None
    }
}

/// Opens a socket to the current target core for one peer.
#[async_trait]
pub trait Dialer: Send + Sync {
    async fn dial(&self, peer_id: &str) -> Result<Box<dyn Upstream>, DialError>;
    /// [`dial`](Self::dial) for the open `generation` of the peer: a dialer that registers the connection it makes names the open it
    /// was made for (`DeviceRegistry::connect_relay_in`), so the connection never resolves to a replacement's record.
    async fn dial_open(&self, peer_id: &str, _generation: u64) -> Result<Box<dyn Upstream>, DialError> {
        self.dial(peer_id).await
    }
}

/// What goes back to a phone: a frame to seal and send, or the end of its channel.
#[derive(Debug, PartialEq, Eq)]
pub enum ToPhone {
    /// `generation`: the bridge open the frame came from; a sink drops it unless that is still the peer's.
    Frame { peer_id: String, generation: u64, frame: Frame },
    /// `generation` is the bridge open (`client_open`) this close belongs to: a sink acts on it only while that open is still the peer's
    /// ([`Bridge::is_current`]), so a replaced socket's late failure never closes the client that replaced it.
    Close { peer_id: String, generation: u64, code: u16, reason: String },
}

/// What is left of a delivery once its message has its place in the phone's stream: the wait until the stream has taken it.
pub type Settling = BoxFuture<'static, ()>;

/// Where the bridge delivers. An implementation applies the per-client queue and byte budget; a
/// slow phone makes only that peer's writer wait.
#[async_trait]
pub trait PhoneSink: Send + Sync {
    async fn deliver(&self, message: ToPhone);

    /// Puts `message` in its place in the phone's stream, behind everything handed over before it, and returns what is left of
    /// its delivery; the bridge hands the next message over without waiting for that. A sink with no stream of its own delivers
    /// the message whole.
    async fn hand_over(&self, message: ToPhone) -> Option<Settling> {
        self.deliver(message).await;
        None
    }

    /// [`hand_over`](Self::hand_over) of a message the bridge counts as queued for its peer until `counted` is dropped
    /// ([`Bridge::queued_bytes`]). A sink that counts what it holds itself drops it in the step that counts the message, under the
    /// lock its own readers take, so the message is never out of both counts nor in both; this one drops it once the message has its
    /// place.
    async fn hand_over_counted(&self, message: ToPhone, counted: Counted) -> Option<Settling> {
        let rest = self.hand_over(message).await;
        drop(counted);
        rest
    }

    /// Waits until the phone itself has everything handed over for its open `generation`: what is in its stream is discarded by the
    /// stream's end. A sink with no stream of its own has delivered it.
    async fn delivered(&self, _peer_id: &str, _generation: u64) {}

    /// The core connection of the peer's open `generation` stopped counting as live ([`Bridge::core_live`]), told at once: it ended
    /// (the close that says so to the phone waits in the peer's queue behind the frames before it, which a phone that is away does
    /// not take), its bridge was stopped apart from its client (a new target), or it is no longer read and has no end signal of its
    /// own. Told again each time it stops counting.
    fn core_not_live(&self, _peer_id: &str, _generation: u64) {}
}

/// A message's bytes in its peer's count of what the bridge read and has not handed over ([`Bridge::queued_bytes`]), taken out of it
/// when this is dropped.
pub struct Counted {
    held: Option<Arc<AtomicU64>>,
    bytes: u64,
}

impl Counted {
    /// A message the bridge does not count.
    pub fn none() -> Self {
        Self { held: None, bytes: 0 }
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        if let Some(held) = &self.held {
            held.fetch_sub(self.bytes, Ordering::SeqCst);
        }
    }
}

/// Frames and bytes handed to the core's socket queue and not yet taken (Node's `pendingFrames`, `pendingBytes`).
#[derive(Default)]
struct Pending {
    frames: AtomicUsize,
    bytes: AtomicU64,
}

/// One admitted frame's place in the budgets of its peer and of all peers; it ends when the frame has been handed to the core
/// (Node's `releaseFrame`).
struct Charge {
    peer: Arc<Pending>,
    total: Arc<Pending>,
    bytes: u64,
}

impl Drop for Charge {
    fn drop(&mut self) {
        for held in [&self.peer, &self.total] {
            held.frames.fetch_sub(1, Ordering::SeqCst);
            held.bytes.fetch_sub(self.bytes, Ordering::SeqCst);
        }
    }
}

struct Peer {
    /// Tells a replaced peer's finishing task from the current one.
    generation: u64,
    frames: mpsc::Sender<(Frame, Charge)>,
    pending: Arc<Pending>,
    stop: CancellationToken,
    core: Arc<CoreLink>,
    /// Bytes of the core's frames read and not yet handed to the phone's stream.
    queued: Arc<AtomicU64>,
}

/// What the bridge knows of one peer's core connection, read apart from its pump ([`Bridge::core_live`]).
#[derive(Default)]
struct CoreLink {
    /// The connection's own end signal ([`Upstream::end_signal`]), set before it is established.
    signal: OnceLock<CancellationToken>,
    /// The dial succeeded: before it there is no connection whose end could be seen.
    established: AtomicBool,
    /// Its end was seen: read, signalled, or a failed write.
    ended: AtomicBool,
    /// A frame read from it waits for room: nothing more of it is read meanwhile.
    stalled: AtomicBool,
    /// Its phone is away, its session kept for its return ([`Bridge::set_away`]).
    away: AtomicBool,
    /// Told of `away`, once dialed. The lock holds a change and its telling together, so the last one told is the last one made.
    away_core: Mutex<Option<Arc<dyn AwayCore>>>,
}

impl CoreLink {
    /// It is established, its end was not seen, and would be: by its own signal, or, for a socket without one, by reading it. For an
    /// away phone it is also read on: a stall would leave the core waiting on a phone that is not there.
    fn live(&self) -> bool {
        if !self.established.load(Ordering::SeqCst) || self.ended.load(Ordering::SeqCst) {
            return false;
        }
        let stalled = self.stalled.load(Ordering::SeqCst);
        if stalled && self.away.load(Ordering::SeqCst) {
            return false;
        }
        match self.signal.get() {
            Some(signal) => !signal.is_cancelled(),
            None => !stalled,
        }
    }
}

impl CoreLink {
    fn set_away(&self, away: bool) {
        let core = lock(&self.away_core);
        self.away.store(away, Ordering::SeqCst);
        if let Some(core) = &*core {
            core.set_away(away);
        }
    }

    fn waiting_bytes(&self) -> u64 {
        lock(&self.away_core).as_ref().map_or(0, |core| core.waiting_bytes())
    }

    /// The connection is dialed: it is told now when its phone left while the dial was out.
    fn on_away(&self, dialed: Option<Arc<dyn AwayCore>>) {
        let mut core = lock(&self.away_core);
        if let Some(dialed) = dialed.as_ref().filter(|_| self.away.load(Ordering::SeqCst)) {
            dialed.set_away(true);
        }
        *core = dialed;
    }
}

pub struct Bridge {
    sink: Arc<dyn PhoneSink>,
    dialer: Mutex<Arc<dyn Dialer>>,
    peers: Arc<Mutex<HashMap<String, Peer>>>,
    generations: AtomicU64,
    /// Every peer's pending frames and bytes together.
    total: Arc<Pending>,
    /// Serializes the check and the reservation of a frame's place: two deliveries never both see the last free place.
    admission: Mutex<()>,
    /// One peer's byte budget; all peers together may hold twice it (`frameBudgetBytes`, `remote-relay.ts:297`).
    frame_budget: u64,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Bridge {
    pub fn new(dialer: Arc<dyn Dialer>, sink: Arc<dyn PhoneSink>) -> Self {
        Self::with_frame_budget(dialer, sink, crate::leg::MAX_WS_PAYLOAD_BYTES)
    }

    /// A bridge whose peers may each hold `frame_budget` bytes of frames the core has not taken, and all together twice that.
    pub fn with_frame_budget(dialer: Arc<dyn Dialer>, sink: Arc<dyn PhoneSink>, frame_budget: u64) -> Self {
        Self {
            sink,
            dialer: Mutex::new(dialer),
            peers: Arc::new(Mutex::new(HashMap::new())),
            generations: AtomicU64::new(0),
            total: Arc::new(Pending::default()),
            admission: Mutex::new(()),
            frame_budget,
        }
    }

    pub fn peer_count(&self) -> usize {
        lock(&self.peers).len()
    }

    /// Points new peers at another target core (a desktop attached to a server core, or back).
    /// Peers bridged to the old target are closed: one ladder per target.
    pub fn set_target(&self, dialer: Arc<dyn Dialer>) {
        *lock(&self.dialer) = dialer;
        self.close_all();
    }

    /// The phone's relay client opened: dial the target and pump both ways.
    ///
    /// The open's generation is the caller's own, the one its client table made (`client_open_as`); this one makes a fresh one, for a
    /// composition that has no table.
    pub fn client_open(&self, peer_id: &str) -> u64 {
        let generation = self.generations.fetch_add(1, Ordering::Relaxed);
        self.client_open_as(peer_id, generation);
        generation
    }

    /// The phone's relay client opened as `generation`; a second open of one id replaces the first, whose socket is closed and whose
    /// late events are dropped.
    pub fn client_open_as(&self, peer_id: &str, generation: u64) {
        let (frames, inbound) = mpsc::channel(PEER_QUEUE);
        let stop = CancellationToken::new();
        let pending = Arc::new(Pending::default());
        let core = Arc::new(CoreLink::default());
        let held = Arc::new(AtomicU64::new(0));
        let peer = Peer { generation, frames, pending, stop: stop.clone(), core: core.clone(), queued: held.clone() };
        if let Some(old) = lock(&self.peers).insert(peer_id.to_owned(), peer) {
            old.stop.cancel();
        }
        let dialer = lock(&self.dialer).clone();
        let (queue, queued) = mpsc::unbounded_channel();
        tokio::spawn(write_to_phone(self.sink.clone(), queued, stop.clone(), held.clone(), core.clone()));
        let outbox = Outbox { queue, room: Arc::new(Semaphore::new(TO_PHONE_BYTES as usize)), sink: self.sink.clone(), core, held };
        let peers = self.peers.clone();
        let id = peer_id.to_owned();
        tokio::spawn(async move {
            pump(dialer, outbox, id.clone(), generation, inbound, stop).await;
            let mut peers = lock(&peers);
            if peers.get(&id).is_some_and(|peer| peer.generation == generation) {
                peers.remove(&id);
            }
        });
    }

    /// A decrypted frame from the phone, passed on untouched. Frames of a peer with no open
    /// bridge are dropped. `false`: the frame would take the peer past [`PEER_QUEUE`] frames or its byte budget, or all peers past
    /// [`MAX_TOTAL_FRAMES`] frames or twice the byte budget (Node's `budgetAvailable`, `remote-relay-clients.ts:217-222`), so it was
    /// refused and the caller closes the client ("remote client backlog exceeded", `admitFrame`); waiting here would stop every
    /// other phone's frames behind it.
    pub fn from_phone(&self, peer_id: &str, generation: u64, frame: Frame) -> bool {
        let Some((sender, pending)) =
            lock(&self.peers).get(peer_id).filter(|peer| peer.generation == generation).map(|peer| (peer.frames.clone(), peer.pending.clone()))
        else {
            return true;
        };
        let bytes = match &frame {
            Frame::Text(text) => text.len() as u64,
            Frame::Binary(data) => data.len() as u64,
        };
        // Check and reserve in one step; only releases (a `Charge` dropping) happen outside it, and they only free room.
        let reservation = lock(&self.admission);
        let admitted = pending.frames.load(Ordering::SeqCst) < PEER_QUEUE
            && pending.bytes.load(Ordering::SeqCst) + bytes <= self.frame_budget
            && self.total.frames.load(Ordering::SeqCst) < MAX_TOTAL_FRAMES
            && self.total.bytes.load(Ordering::SeqCst) + bytes <= self.frame_budget * 2;
        if !admitted {
            return false;
        }
        for held in [&pending, &self.total] {
            held.frames.fetch_add(1, Ordering::SeqCst);
            held.bytes.fetch_add(bytes, Ordering::SeqCst);
        }
        drop(reservation);
        let charge = Charge { peer: pending, total: self.total.clone(), bytes };
        // A refused send drops the charge with the frame.
        sender.try_send((frame, charge)).is_ok()
    }

    /// Whether `generation` is still the open the peer's bridge runs on.
    pub fn is_current(&self, peer_id: &str, generation: u64) -> bool {
        lock(&self.peers).get(peer_id).is_some_and(|peer| peer.generation == generation)
    }

    /// Whether the core connection of the peer's open `generation` counts as live: the open is the peer's, its dial succeeded, and the
    /// connection's end was not seen and would be. A socket without an end signal of its own whose frame waits for room is not read,
    /// so its end would not be seen and it does not count; neither does one whose phone is away with a frame waiting for room (the
    /// core would wait on that phone), nor a dial still pending, nor an open whose bridge is gone. Each time a connection stops
    /// counting the sink is told ([`PhoneSink::core_not_live`]).
    pub fn core_live(&self, peer_id: &str, generation: u64) -> bool {
        lock(&self.peers).get(peer_id).is_some_and(|peer| peer.generation == generation && peer.core.live())
    }

    /// Whether a frame of the peer's open `generation` waits for room in its queue, the core's socket unread meanwhile.
    #[cfg(test)]
    pub(crate) fn stalled(&self, peer_id: &str, generation: u64) -> bool {
        lock(&self.peers).get(peer_id).is_some_and(|peer| peer.generation == generation && peer.core.stalled.load(Ordering::SeqCst))
    }

    /// The phone of the peer's open `generation` is away (its session kept for its return), or back. The core connection is read on
    /// while the phone is away, so the core never waits on it: each frame's place in the peer's room is given back once its session
    /// has queued it, where what kept sessions hold together is counted against their budget. A frame that still finds no room ends
    /// the connection's liveness ([`core_live`](Self::core_live)), and the sink is told: the kept session is closed rather than
    /// leave the core waiting until the phone's return.
    pub fn set_away(&self, peer_id: &str, generation: u64, away: bool) {
        let held = {
            let peers = lock(&self.peers);
            let Some(peer) = peers.get(peer_id).filter(|peer| peer.generation == generation) else { return };
            peer.core.set_away(away);
            away && peer.core.stalled.load(Ordering::SeqCst) && !peer.core.ended.load(Ordering::SeqCst)
        };
        if held {
            self.sink.core_not_live(peer_id, generation);
        }
    }

    /// Bytes of the core's frames read for the peer's open `generation` and not yet handed to its phone's stream.
    pub fn queued_bytes(&self, peer_id: &str, generation: u64) -> u64 {
        lock(&self.peers).get(peer_id).filter(|peer| peer.generation == generation).map_or(0, |peer| peer.queued.load(Ordering::SeqCst))
    }

    /// Bytes held for the phone of the peer's open `generation` that its session does not hold: read and not yet handed over
    /// ([`queued_bytes`](Self::queued_bytes)), and held back in the core while the phone is away.
    pub fn held_bytes(&self, peer_id: &str, generation: u64) -> u64 {
        let peers = lock(&self.peers);
        peers.get(peer_id).filter(|peer| peer.generation == generation).map_or(0, |peer| peer.queued.load(Ordering::SeqCst) + peer.core.waiting_bytes())
    }

    /// `client-close` or a revoke: the bridged socket is closed at once.
    /// Only the open `generation`: another open of the id (a replacement) is left running.
    pub fn close_peer(&self, peer_id: &str, generation: u64) -> bool {
        let mut peers = lock(&self.peers);
        if peers.get(peer_id).is_none_or(|peer| peer.generation != generation) {
            return false;
        }
        if let Some(peer) = peers.remove(peer_id) {
            peer.stop.cancel();
        }
        true
    }

    /// The relay leg or the target was lost: every bridged socket is closed, and the sink is told each one's core connection no
    /// longer counts as live (its client may outlive it: a new target).
    pub fn close_all(&self) {
        let stopped: Vec<(String, u64)> = lock(&self.peers)
            .drain()
            .map(|(id, peer)| {
                peer.stop.cancel();
                (id, peer.generation)
            })
            .collect();
        for (id, generation) in stopped {
            self.sink.core_not_live(&id, generation);
        }
    }
}

/// A message for the phone and its frame's place in the peer's room (none for a close).
type Queued = (ToPhone, Option<OwnedSemaphorePermit>);

/// One peer's phone-bound queue, in the order the core wrote, and the room its frames hold.
struct Outbox {
    queue: mpsc::UnboundedSender<Queued>,
    room: Arc<Semaphore>,
    sink: Arc<dyn PhoneSink>,
    core: Arc<CoreLink>,
    /// Bytes of the frames read and not yet handed over ([`Peer::queued`]).
    held: Arc<AtomicU64>,
}

impl Outbox {
    /// The writer is gone only once the peer was stopped, and the message goes with it.
    fn put(&self, message: ToPhone, place: Option<OwnedSemaphorePermit>) {
        let _ = self.queue.send((message, place));
    }

    /// The core connection ended: the sink is told now, once, ahead of the close queued behind the frames the phone has not taken.
    fn core_gone(&self, peer_id: &str, generation: u64) {
        if !self.core.ended.swap(true, Ordering::SeqCst) {
            self.sink.core_not_live(peer_id, generation);
        }
    }

    /// A frame read from the core waits for room: nothing more of it is read until it has some. A socket without an end signal of
    /// its own stops counting as live here, and so does one whose phone is away (the core would wait on that phone); the sink is told
    /// after the flag is set: a keep decided before reads it, one decided after it is undone by the sink.
    fn stall(&self, peer_id: &str, generation: u64) {
        self.core.stalled.store(true, Ordering::SeqCst);
        let unseen = self.core.signal.get().is_none() || self.core.away.load(Ordering::SeqCst);
        if unseen && !self.core.ended.load(Ordering::SeqCst) {
            self.sink.core_not_live(peer_id, generation);
        }
    }
}

fn frame_bytes(frame: &Frame) -> usize {
    match frame {
        Frame::Text(text) => text.len(),
        Frame::Binary(data) => data.len(),
    }
}

/// The places in the room a frame takes.
fn charge(frame: &Frame) -> u32 {
    u32::try_from(frame_bytes(frame)).unwrap_or(u32::MAX).clamp(TO_PHONE_FRAME_MIN, TO_PHONE_BYTES)
}

async fn pump(
    dialer: Arc<dyn Dialer>,
    outbox: Outbox,
    peer_id: String,
    generation: u64,
    mut inbound: mpsc::Receiver<(Frame, Charge)>,
    stop: CancellationToken,
) {
    let dialed = tokio::select! {
        () = stop.cancelled() => return,
        dialed = dialer.dial_open(&peer_id, generation) => dialed,
    };
    let mut upstream = match dialed {
        Ok(upstream) => upstream,
        Err(DialError) => return core_unavailable(&outbox, peer_id, generation, None, &stop).await,
    };
    let signal = upstream.end_signal();
    if let Some(signal) = &signal {
        let _ = outbox.core.signal.set(signal.clone());
    }
    outbox.core.on_away(upstream.away_core());
    outbox.core.established.store(true, Ordering::SeqCst);
    // A frame read from the core that waits for its place in the room; the core's socket is not read again until it has one, and
    // meanwhile is kept alive once a heartbeat tick.
    let mut held: Option<Frame> = None;
    let mut alive = mixdog_rt::time::interval(Duration::from_millis(Limits::default().heartbeat_tick_ms));
    alive.set_missed_tick_behavior(mixdog_rt::time::MissedTickBehavior::Delay);
    loop {
        let (room, wanted) = (outbox.room.clone(), held.as_ref().map_or(0, charge));
        let told = outbox.core.ended.load(Ordering::SeqCst);
        tokio::select! {
            () = stop.cancelled() => {
                upstream.close(CLOSE_NORMAL).await;
                return;
            }
            frame = inbound.recv() => {
                let Some((frame, charge)) = frame else {
                    upstream.close(CLOSE_NORMAL).await;
                    return;
                };
                // A blocked old socket must not outlive its retirement: the send is abandoned when the peer is closed or replaced.
                let sent = tokio::select! {
                    () = stop.cancelled() => {
                        drop(charge);
                        upstream.close(CLOSE_NORMAL).await;
                        return;
                    }
                    sent = upstream.send(frame) => sent,
                };
                // The core has taken it (or the socket is gone): its place in the budgets is free.
                drop(charge);
                if sent.is_err() {
                    return core_unavailable(&outbox, peer_id, generation, held, &stop).await;
                }
            }
            place = room.acquire_many_owned(wanted), if held.is_some() => {
                let (Ok(place), Some(frame)) = (place, held.take()) else { return };
                outbox.core.stalled.store(false, Ordering::SeqCst);
                outbox.put(ToPhone::Frame { peer_id: peer_id.clone(), generation, frame }, Some(place));
            }
            _ = alive.tick(), if held.is_some() => {
                let kept = tokio::select! {
                    () = stop.cancelled() => {
                        upstream.close(CLOSE_NORMAL).await;
                        return;
                    }
                    kept = upstream.keep_alive() => kept,
                };
                if kept.is_err() {
                    return core_unavailable(&outbox, peer_id, generation, held, &stop).await;
                }
            }
            // The connection began to end: told at once, read or not; what it still holds, its close included, follows in order.
            () = ended(signal.as_ref()), if !told => outbox.core_gone(&peer_id, generation),
            event = upstream.recv(), if held.is_none() => match event {
                Some(UpEvent::Frame(frame)) => {
                    outbox.held.fetch_add(frame_bytes(&frame) as u64, Ordering::SeqCst);
                    match outbox.room.clone().try_acquire_many_owned(charge(&frame)) {
                        Ok(place) => outbox.put(ToPhone::Frame { peer_id: peer_id.clone(), generation, frame }, Some(place)),
                        Err(_) => {
                            outbox.stall(&peer_id, generation);
                            held = Some(frame);
                        }
                    }
                }
                Some(UpEvent::Closed { code, reason }) => {
                    outbox.core_gone(&peer_id, generation);
                    outbox.put(ToPhone::Close { peer_id, generation, code, reason }, None);
                    return;
                }
                None => return core_unavailable(&outbox, peer_id, generation, None, &stop).await,
            },
        }
    }
}

/// Resolves once `signal` is cancelled; never without one.
async fn ended(signal: Option<&CancellationToken>) {
    match signal {
        Some(signal) => signal.cancelled().await,
        None => std::future::pending().await,
    }
}

/// Delivers one peer's queue in order: a message is handed over once the one before it has its place in the phone's stream, and
/// what is left of its delivery runs beside the next, keeping its frame's place in the room until it is done. A frame handed to
/// the session of an away phone gives its place back at once: that session holds it, counted against what kept sessions may hold
/// together, and the core is read on. A close ends the stream, and what the core wrote last is often why it closed (an `initialize`
/// refusal): it is handed over once the phone has every frame before it ([`PhoneSink::delivered`]), or a heartbeat tick later, the
/// time the core too gives a peer to complete a close. A stopped peer drops all of it at once. A frame counts as queued here until
/// its session took it.
async fn write_to_phone(
    sink: Arc<dyn PhoneSink>,
    mut queued: mpsc::UnboundedReceiver<Queued>,
    stop: CancellationToken,
    held: Arc<AtomicU64>,
    core: Arc<CoreLink>,
) {
    let mut settling = FuturesUnordered::new();
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            Some(()) = settling.next(), if !settling.is_empty() => {}
            next = queued.recv() => {
                let Some((message, mut place)) = next else { return };
                let bytes = match &message {
                    ToPhone::Frame { frame, .. } => frame_bytes(frame) as u64,
                    ToPhone::Close { .. } => 0,
                };
                let counted = Counted { held: Some(held.clone()), bytes };
                let ends = match &message {
                    ToPhone::Close { peer_id, generation, .. } => Some((peer_id.clone(), *generation)),
                    ToPhone::Frame { .. } => None,
                };
                let rest = tokio::select! {
                    () = stop.cancelled() => return,
                    rest = async {
                        if let Some((peer_id, generation)) = ends {
                            let taken = async {
                                while settling.next().await.is_some() {}
                                sink.delivered(&peer_id, generation).await;
                            };
                            let _ = mixdog_rt::time::timeout(Duration::from_millis(Limits::default().heartbeat_tick_ms), taken).await;
                        }
                        sink.hand_over_counted(message, counted).await
                    } => rest,
                };
                if core.away.load(Ordering::SeqCst) {
                    place = None;
                }
                if let Some(rest) = rest {
                    settling.push(async move {
                        rest.await;
                        drop(place);
                    });
                }
            }
        }
    }
}

/// The core cannot be reached: the phone is told after any frame already read from the core.
async fn core_unavailable(outbox: &Outbox, peer_id: String, generation: u64, held: Option<Frame>, stop: &CancellationToken) {
    outbox.core_gone(&peer_id, generation);
    if let Some(frame) = held {
        let place = tokio::select! {
            () = stop.cancelled() => return,
            place = outbox.room.clone().acquire_many_owned(charge(&frame)) => place,
        };
        let Ok(place) = place else { return };
        outbox.put(ToPhone::Frame { peer_id: peer_id.clone(), generation, frame }, Some(place));
    }
    outbox.put(ToPhone::Close { peer_id, generation, code: CLOSE_TRY_AGAIN_LATER, reason: "core unavailable".into() }, None);
}

#[cfg(test)]
mod tests;
