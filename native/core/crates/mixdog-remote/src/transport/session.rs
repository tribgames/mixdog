//! One phone's transport session on a live relay leg: the [`Coordinator`] state machine, the E2EE
//! channel it seals with, the relay writer, the direct peers (one [`CarrierConnection`] at a time)
//! and the media adapter, run as tasks of the core.
//!
//! The coordinator is synchronous and owns no I/O. Every entry point here locks it, runs one
//! operation, settles its job queue and then performs what the host callbacks asked for (relay
//! writes, deliveries, ICE lookups, peer commands) after the lock is released, so a callback never
//! re-enters the session. What those operations answer comes back through the same entry.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use futures::future::BoxFuture;
use mixdog_rt::CancellationToken;
use mixdog_rt::CpuBulk;
use mixdog_rt::LaneToken;
use serde_json::Value;
use tokio::sync::Notify;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

use super::attach::ByteReplies;
use super::attach::lift;
use super::bulk::BulkReads;
use super::bulk::Call;
use super::consts::BUFFER_HIGH_BYTES;
use super::consts::CONTROL_RESERVE_BYTES;
use super::consts::MAX_ACK_DELAY_MS;
use super::coordinator::Coordinator;
use super::coordinator::EndReason;
use super::coordinator::Ended;
use super::coordinator::Handed;
use super::coordinator::Host;
use super::coordinator::LocalOffer;
use super::coordinator::PeerChannel;
use super::coordinator::PeerInit;
use super::coordinator::SealFault;
use super::coordinator::SendError;
use super::coordinator::SendOptions;
use super::coordinator::SendResult;
use super::coordinator::Sent;
use super::coordinator::Settle;
use super::coordinator::StreamChannel;
use super::coordinator::Timer;
use super::coordinator::WriteGate;
use super::coordinator::prepare_send;
use super::media::MediaLink;
use super::media::TransportMedia;
use super::signal::CloseReason;
use super::signal::Media;
use super::split::AssemblyPool;
use super::split::Prepared;
use super::split::RecordFormat;
use super::split::media_record;
use super::split::packs_off_runtime;
use super::split::prepare_attached;
use super::split::prepare_page;
use crate::clients::table::Revocation;
use crate::e2ee::Channel;
use crate::e2ee::ControlLane;
use crate::e2ee::ControlOpen;
use crate::e2ee::E2eeError;
use crate::e2ee::Sealed;
use crate::e2ee::Wire;
use crate::e2ee::deflates;
use crate::media::MediaSources;
use crate::media::Permit;
use crate::web_page::PageLink;
use crate::web_page::WebPages;
use crate::webrtc::carrier::CarrierChannel;
use crate::webrtc::carrier::CarrierConnection;
use crate::webrtc::carrier::CarrierEvent;
use crate::webrtc::carrier::CarrierItem;
use crate::webrtc::config::Candidate;
use crate::webrtc::config::IceServer;
use crate::webrtc::config::PeerConfig;
use crate::webrtc::config::PeerFailure;
use crate::webrtc::signal::Fingerprint;
use crate::webrtc::signal::certificate_matches;
use crate::webrtc::signal::ice_servers_json;
use crate::webrtc::signal::sdp_fingerprints;

/// What every session assembles of its phone's messages: none (`AssemblyPool::for_phones`).
static ASSEMBLY_POOL: LazyLock<AssemblyPool> = LazyLock::new(AssemblyPool::for_phones);

/// What a session needs from the runtime that owns the leg.
pub trait SessionEnv: Send + Sync + 'static {
    /// Writes one MXT message as one binary relay frame; resolves true once the socket took it.
    fn relay_write(&self, client_id: &str, message: Vec<u8>) -> BoxFuture<'static, bool>;
    /// Hands one application message to the target core, byte for byte.
    fn deliver(&self, client_id: &str, text: String) -> BoxFuture<'static, ()>;
    /// The session ended by itself: the client is closed with `remote transport <reason>`.
    fn ended(&self, client_id: &str, reason: &str);
    /// The ICE/TURN set for a new peer.
    fn resolve_ice(&self) -> BoxFuture<'static, Vec<IceServer>>;
    /// What `resolve_ice` would yield without asking the network, or `None` when it would ask.
    fn ice_in_hand(&self) -> Option<Vec<IceServer>>;
    /// Authenticated inbound arrived on this client's session.
    fn live(&self, client_id: &str);
    /// The phone said it is in the background (`close{suspended}`).
    fn background(&self, client_id: &str);
    fn media_sources(&self) -> Arc<dyn MediaSources>;
    /// The bulk CPU lane that packs (compresses, splits) large outbound messages off the async runtime.
    fn pack_lane(&self) -> CpuBulk;
    /// What the session's web page is served from; none: the session takes no page.
    fn web_pages(&self) -> Option<Arc<WebPages>> {
        None
    }
    /// What a new direct peer is built with: a test puts its own sockets and runtime in place of the machine's.
    #[cfg(test)]
    fn peer_config(&self, ice_servers: Vec<IceServer>) -> PeerConfig {
        PeerConfig::new(ice_servers)
    }
}

struct ChannelAdapter(Channel);

impl ChannelAdapter {
    fn format_of(channel: &Channel) -> RecordFormat {
        RecordFormat { deflate: channel.compression(), binary: channel.binary_records() }
    }
}

impl StreamChannel for ChannelAdapter {
    fn encrypt_binary(&mut self, packed: &[u8]) -> Result<Vec<u8>, SealFault> {
        match self.0.seal_packed(packed, true) {
            Ok(Sealed::Binary(box_bytes)) => Ok(box_bytes),
            Ok(Sealed::Text(_)) | Err(E2eeError::Broken) => Err(SealFault::Broken),
            Err(E2eeError::TooLarge) => Err(SealFault::Oversize),
            Err(_) => Err(SealFault::Broken),
        }
    }

    fn record_format(&self) -> RecordFormat {
        Self::format_of(&self.0)
    }

    fn decrypt_json(&mut self, box_bytes: &[u8]) -> Result<Vec<u8>, ()> {
        self.0.open(Wire::Binary(box_bytes)).map_err(|_| ())
    }

    fn seal_control(&mut self, message: &Value, lane: &ControlLane) -> Result<Vec<u8>, ()> {
        self.0.seal_control(message.to_string().as_bytes(), lane).map_err(|_| ())
    }

    fn open_control(&mut self, raw: &[u8], lane: &ControlLane) -> Result<ControlOpen, ()> {
        self.0.open_control(raw, lane).map_err(|_| ())
    }

    fn register_control_lane(&mut self, lane: &ControlLane) -> Result<(), ()> {
        self.0.register_control_lane(lane).map_err(|_| ())
    }

    fn activate_control_lane(&mut self, lane: &ControlLane) -> Result<(), ()> {
        self.0.activate_control_lane(lane).map_err(|_| ())
    }

    fn retire_control_lane(&mut self, lane: &ControlLane) -> Result<(), ()> {
        self.0.retire_control_lane(lane).map_err(|_| ())
    }
}

/// What a host callback asked for; performed once the coordinator is unlocked.
enum Action {
    Deliver(String),
    ResolveIce(String),
    Ended(EndReason),
}

/// One direct peer: the connection, what the phone's answer declared and the load the data
/// channels carry (`peer-window.ts`'s accounting: bytes handed to the channel writer and not yet
/// reported, plus each channel's last reported `bufferedAmount`).
struct Peer {
    connection: CarrierConnection,
    declared: Option<Vec<Fingerprint>>,
    certified: bool,
    /// Bytes handed to the connection and not yet reported written, by channel ([`slot`]).
    queued: [usize; 2],
    buffered: [usize; 2],
}

impl Peer {
    fn load(&self) -> usize {
        self.queued[0] + self.queued[1] + self.buffered[0] + self.buffered[1]
    }

    /// The app channel's share of [`load`](Self::load).
    fn app_load(&self) -> usize {
        self.queued[slot(CarrierChannel::App)] + self.buffered[slot(CarrierChannel::App)]
    }

    /// A channel's report of `written` bytes and its `buffered_amount`; true when the load fell.
    fn report(&mut self, channel: CarrierChannel, written: usize, buffered_amount: usize) -> bool {
        let before = self.load();
        self.queued[slot(channel)] = self.queued[slot(channel)].saturating_sub(written);
        self.buffered[slot(channel)] = buffered_amount;
        self.load() < before
    }
}

const fn slot(channel: CarrierChannel) -> usize {
    match channel {
        CarrierChannel::App => 0,
        CarrierChannel::Control => 1,
    }
}

struct SessionHost {
    env: Arc<dyn SessionEnv>,
    client_id: String,
    started: Instant,
    peers: HashMap<String, Peer>,
    actions: Vec<Action>,
    waiters: HashMap<u64, oneshot::Sender<SendResult>>,
    /// Sends the coordinator settled before their caller registered.
    settled: HashMap<u64, SendResult>,
    session: Weak<TransportSession>,
    relay_app: mpsc::UnboundedSender<Vec<u8>>,
    relay_control: mpsc::UnboundedSender<Vec<u8>>,
    /// What the ticker rests until ([`ticker`]).
    timer: Timer,
}

impl SessionHost {
    /// The time left until `due` on the session's clock.
    fn until(&self, due: u64) -> Duration {
        Duration::from_millis(due).saturating_sub(self.started.elapsed())
    }

    fn wait_for(&mut self, ticket: u64, waiter: oneshot::Sender<SendResult>) {
        match self.settled.remove(&ticket) {
            Some(result) => {
                let _ = waiter.send(result);
            }
            None => {
                self.waiters.insert(ticket, waiter);
            }
        }
    }
}

impl Host for SessionHost {
    fn now(&mut self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn log(&mut self, line: &str) {
        mixdog_rt::node_stderr!("{line}");
    }

    fn mint_connection_id(&mut self) -> String {
        URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>())
    }

    fn relay_send(&mut self, channel: PeerChannel, message: &[u8]) -> Settle<bool> {
        let lane = match channel {
            PeerChannel::App => &self.relay_app,
            PeerChannel::Control => &self.relay_control,
        };
        let _ = lane.send(message.to_vec());
        Settle::Later
    }

    fn relay_meter(&mut self, _token: u64, _bytes: usize) {}

    fn deliver(&mut self, payload: &[u8], _bytes: usize) -> Settle<()> {
        match String::from_utf8(payload.to_vec()) {
            Ok(text) => self.actions.push(Action::Deliver(text)),
            Err(_) => self.actions.push(Action::Ended(EndReason::ProtocolError)),
        }
        Settle::Later
    }

    fn ended(&mut self, ended: &Ended) {
        self.actions.push(Action::Ended(ended.reason));
    }

    fn authenticated(&mut self) {
        self.env.live(&self.client_id);
    }

    fn suspended(&mut self) {
        self.env.background(&self.client_id);
    }

    fn resolve_ice(&mut self, connection_id: &str) -> Settle<Result<Value, ()>> {
        if let Some(servers) = self.env.ice_in_hand() {
            return Settle::Now(Ok(ice_servers_json(&servers)));
        }
        self.actions.push(Action::ResolveIce(connection_id.to_owned()));
        Settle::Later
    }

    fn ice_in_hand(&mut self) -> bool {
        self.env.ice_in_hand().is_some()
    }

    fn peer_host_attached(&mut self) -> bool {
        true
    }

    fn peer_create(&mut self, init: &PeerInit) -> Result<(), ()> {
        #[cfg(test)]
        let config = self.env.peer_config(init.ice_servers.clone());
        #[cfg(not(test))]
        let config = PeerConfig::new(init.ice_servers.clone());
        let (connection, events) = CarrierConnection::spawn(config);
        self.peers.insert(init.connection_id.clone(), Peer { connection, declared: None, certified: false, queued: [0, 0], buffered: [0, 0] });
        let (session, id) = (self.session.clone(), init.connection_id.clone());
        tokio::spawn(pump_events(session, id, events));
        Ok(())
    }

    fn peer_offer(&mut self, connection_id: &str) -> Settle<Result<LocalOffer, ()>> {
        match self.peers.get(connection_id) {
            Some(peer) => {
                peer.connection.offer(false);
                Settle::Later
            }
            None => Settle::Now(Err(())),
        }
    }

    fn peer_answer(&mut self, connection_id: &str, sdp: &str, fingerprints: &[Fingerprint]) -> Settle<Result<(), ()>> {
        let Some(peer) = self.peers.get_mut(connection_id) else { return Settle::Now(Err(())) };
        peer.declared = Some(fingerprints.to_vec());
        peer.connection.answer(sdp.to_owned());
        Settle::Now(Ok(()))
    }

    fn peer_candidate(&mut self, connection_id: &str, candidate: &Option<Candidate>) -> Settle<Result<(), ()>> {
        let Some(peer) = self.peers.get(connection_id) else { return Settle::Now(Err(())) };
        peer.connection.candidate(candidate.clone());
        Settle::Now(Ok(()))
    }

    fn peer_send(&mut self, connection_id: &str, channel: PeerChannel, message: &[u8]) -> bool {
        let Some(peer) = self.peers.get_mut(connection_id) else { return false };
        // Refused before the first answer; app records stop CONTROL_RESERVE short of the high mark
        // so a control box always finds room, and a refusal queues nothing.
        let limit = match channel {
            PeerChannel::App => BUFFER_HIGH_BYTES - CONTROL_RESERVE_BYTES,
            PeerChannel::Control => BUFFER_HIGH_BYTES,
        };
        if peer.declared.is_none() || peer.load() + message.len() > limit {
            return false;
        }
        let channel = match channel {
            PeerChannel::App => CarrierChannel::App,
            PeerChannel::Control => CarrierChannel::Control,
        };
        peer.queued[slot(channel)] += message.len();
        peer.connection.send(vec![CarrierItem { channel, data: Bytes::copy_from_slice(message) }]);
        true
    }

    fn peer_buffered(&mut self, connection_id: &str) -> usize {
        self.peers.get(connection_id).map_or(0, Peer::load)
    }

    fn peer_app_buffered(&mut self, connection_id: &str) -> usize {
        self.peers.get(connection_id).map_or(0, Peer::app_load)
    }

    fn peer_close(&mut self, connection_id: &str, _reason: CloseReason) {
        self.peers.remove(connection_id);
    }

    fn send_settled(&mut self, ticket: u64, result: SendResult) {
        match self.waiters.remove(&ticket) {
            Some(waiter) => {
                let _ = waiter.send(result);
            }
            None => {
                self.settled.insert(ticket, result);
            }
        }
    }
}

const fn close_reason(failure: PeerFailure) -> CloseReason {
    match failure {
        PeerFailure::IceFailed => CloseReason::IceFailed,
        PeerFailure::DtlsFailed => CloseReason::DtlsFailed,
        PeerFailure::ProtocolError => CloseReason::ProtocolError,
        PeerFailure::PeerHostUnavailable => CloseReason::PeerHostUnavailable,
        PeerFailure::ChannelFailed | PeerFailure::Unsupported => CloseReason::ChannelFailed,
    }
}

/// Carries one connection's events into the coordinator, in order.
async fn pump_events(session: Weak<TransportSession>, connection_id: String, mut events: mpsc::UnboundedReceiver<CarrierEvent>) {
    while let Some(event) = events.recv().await {
        let Some(session) = session.upgrade() else { return };
        if session.is_closed() {
            return;
        }
        session.on_carrier_event(&connection_id, event);
    }
}

type Coord = Coordinator<ChannelAdapter, SessionHost>;

pub struct TransportSession {
    coordinator: Mutex<Coord>,
    closed: AtomicBool,
    env: Arc<dyn SessionEnv>,
    client_id: String,
    /// The phone's bulk reads, under a lock of their own: counted outside the coordinator's.
    bulk: Mutex<BulkReads>,
    /// The phone's calls whose replies carry bytes, on a binary-record session: those bytes go raw (`attach`).
    byte_replies: Mutex<ByteReplies>,
    /// How the records are made, read once from the channel: messages are prepared (split, compressed) before the coordinator is
    /// locked.
    format: RecordFormat,
    /// Ids of this session's fragmented messages to the phone.
    fragment_ids: AtomicU64,
    /// Messages to the phone waiting for one ahead of them to be packed off the runtime.
    packer: Mutex<Packer>,
    /// The attached ones among them, a range's megabytes each: a message sent after one may overtake it on the wire too
    /// ([`Prepared::overtakable`]), so it does not wait for it here.
    attached: Mutex<Packer>,
    /// Wakes the ticker from its rest: something is timed sooner than it rests until, or the session closed or was dropped.
    ticker_wake: Arc<Notify>,
    /// How many times the ticker woke.
    #[cfg(test)]
    ticker_wakes: AtomicU64,
}

/// The messages waiting to be packed and handed to the coordinator, in the order they were sent, and whether a task is doing it.
#[derive(Default)]
struct Packer {
    waiting: VecDeque<Unpacked>,
    busy: bool,
}

struct Unpacked {
    work: Work,
    options: SendOptions,
    waiter: oneshot::Sender<SendResult>,
    /// Its place in what the session holds ([`TransportSession::hand_over`]).
    handed: Handed,
}

enum Work {
    /// A text that compresses or splits, and its fragment id.
    Text(String, u64),
    /// An attached message, deflated when it shrinks.
    Attached(Vec<u8>),
    Ready(Result<Prepared, SendError>),
}

/// A message's records, made on `lane` when that compresses or splits it: work that grows with the message and would
/// otherwise hold a runtime worker.
async fn pack_text(lane: CpuBulk, text: String, format: RecordFormat, id: u64) -> Result<Prepared, SendError> {
    if !packs_off_runtime(text.len(), format) {
        return prepare_send(&text, format, id);
    }
    pack_on(lane, move || prepare_send(&text, format, id)).await
}

async fn pack_on(lane: CpuBulk, pack: impl FnOnce() -> Result<Prepared, SendError> + Send + 'static) -> Result<Prepared, SendError> {
    let cancel = CancellationToken::new();
    let job = match lane.submit_wait(&cancel, move |_| pack()).await {
        Ok(job) => job,
        Err(error) => return Err(SendError::Other(error.to_string())),
    };
    job.await.unwrap_or_else(|error| Err(SendError::Other(error.to_string())))
}

/// An attached message's records, made on `lane` when it may deflate: the look at whether it shrinks is such work too.
async fn pack_attached(lane: CpuBulk, message: Vec<u8>, format: RecordFormat) -> Result<Prepared, SendError> {
    let records = |message, deflate| prepare_attached(message, deflate).map_err(|error| SendError::Other(error.to_string()));
    if !deflates(message.len(), format.deflate) {
        return records(message, false);
    }
    pack_on(lane, move || records(message, true)).await
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TransportSession {
    /// Starts the session of a handshake that negotiated the transport. Nothing has been sent on
    /// the channel yet: the first message sent through [`Self::send`] is its record 1.
    pub fn open(env: Arc<dyn SessionEnv>, client_id: &str, device: String, session_id: &str, channel: Channel) -> Arc<Self> {
        Self::open_under(env, client_id, device, session_id, channel, Revocation::default())
    }

    /// [`open`](Self::open) of a session whose phone's credential the client table owns: its media streams are committed under that
    /// capability, so an unpair (or a credential already revoked) ends them.
    pub fn open_under(env: Arc<dyn SessionEnv>, client_id: &str, device: String, session_id: &str, channel: Channel, revocation: Revocation) -> Arc<Self> {
        let media_key = channel.media_key().copied();
        let (relay_app, app_rx) = mpsc::unbounded_channel();
        let (relay_control, control_rx) = mpsc::unbounded_channel();
        let session = Arc::new_cyclic(|weak: &Weak<TransportSession>| {
            let host = SessionHost {
                env: env.clone(),
                client_id: client_id.to_owned(),
                started: Instant::now(),
                peers: HashMap::new(),
                actions: Vec::new(),
                waiters: HashMap::new(),
                settled: HashMap::new(),
                session: weak.clone(),
                relay_app,
                relay_control,
                timer: Timer::Often,
            };
            Self {
                format: ChannelAdapter::format_of(&channel),
                coordinator: Mutex::new(Coordinator::new(session_id, ChannelAdapter(channel), host, ASSEMBLY_POOL.clone())),
                closed: AtomicBool::new(false),
                env: env.clone(),
                client_id: client_id.to_owned(),
                bulk: Mutex::new(BulkReads::default()),
                byte_replies: Mutex::new(ByteReplies::default()),
                fragment_ids: AtomicU64::new(0),
                packer: Mutex::default(),
                attached: Mutex::default(),
                ticker_wake: Arc::new(Notify::new()),
                #[cfg(test)]
                ticker_wakes: AtomicU64::new(0),
            }
        });
        let link = Arc::new(SessionLink { session: Arc::downgrade(&session) });
        if let Some(pages) = env.web_pages().filter(|_| session.format.binary) {
            let mut coordinator = lock(&session.coordinator);
            let link = PageSession {
                link: SessionLink { session: Arc::downgrade(&session) },
                permit: Permit::new(revocation.clone(), None),
                label: coordinator.label().to_owned(),
            };
            coordinator.set_page(Box::new(pages.session(Arc::new(link), &device, revocation.clone())));
        }
        let media = TransportMedia::under(link, env.media_sources(), media_key, Some(device), revocation);
        lock(&session.coordinator).set_media(Box::new(media));
        tokio::spawn(relay_writer(Arc::downgrade(&session), control_rx, app_rx));
        tokio::spawn(ticker(Arc::downgrade(&session), session.ticker_wake.clone()));
        session
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// The `bulk-reads` summary the session's end logs (`BulkReads::summary`).
    pub fn bulk_summary(&self) -> Option<String> {
        lock(&self.bulk).summary()
    }

    /// Runs one operation on the coordinator, settles its continuations, then performs what the
    /// host asked for. The ticker is woken when it left something to time sooner than the ticker rests until.
    fn run<R>(self: &Arc<Self>, operation: impl FnOnce(&mut Coord) -> R) -> R {
        self.step(false, operation)
    }

    /// Runs the coordinator's timers; how long the ticker may rest then, or `None` when it ticks on.
    fn tick(self: &Arc<Self>) -> Option<Rest> {
        self.step(true, Coord::tick);
        let mut coordinator = lock(&self.coordinator);
        let host = coordinator.host_mut();
        match host.timer {
            Timer::Often => None,
            Timer::At(due) => Some(Rest::For(host.until(due))),
            Timer::Never => Some(Rest::UntilWoken),
        }
    }

    /// [`Self::run`], or with `ticking` the ticker's own step, which sets what it rests until.
    fn step<R>(self: &Arc<Self>, ticking: bool, operation: impl FnOnce(&mut Coord) -> R) -> R {
        let (result, actions, closed_as) = {
            let mut coordinator = lock(&self.coordinator);
            let result = operation(&mut coordinator);
            coordinator.settle();
            let timer = coordinator.timer();
            let resting = &mut coordinator.host_mut().timer;
            if ticking {
                *resting = timer;
            } else if timer < *resting {
                *resting = timer;
                self.ticker_wake.notify_one();
            }
            let actions = std::mem::take(&mut coordinator.host_mut().actions);
            (result, actions, coordinator.is_closed().then(|| coordinator.label().to_owned()))
        };
        if let Some(label) = closed_as
            && !self.closed.swap(true, Ordering::AcqRel)
        {
            self.ticker_wake.notify_one();
            if let Some(summary) = self.bulk_summary() {
                mixdog_rt::node_stderr!("{label} {summary}");
            }
        }
        for action in actions {
            self.perform(action);
        }
        result
    }

    fn perform(self: &Arc<Self>, action: Action) {
        match action {
            Action::Deliver(text) => {
                if let Some(call) = Call::read(&text) {
                    lock(&self.bulk).request(&call, Instant::now());
                    if self.format.binary {
                        lock(&self.byte_replies).request(&call);
                    }
                }
                let (session, future) = (self.clone(), self.env.deliver(&self.client_id, text));
                tokio::spawn(async move {
                    future.await;
                    session.run(Coord::complete_deliver);
                });
            }
            Action::ResolveIce(connection_id) => {
                let (session, future) = (self.clone(), self.env.resolve_ice());
                tokio::spawn(async move {
                    let servers = future.await;
                    session.run(|c| c.complete_ice(&connection_id, Ok(ice_servers_json(&servers))));
                });
            }
            Action::Ended(reason) => self.env.ended(&self.client_id, reason.wire_name()),
        }
    }

    /// One MXT message from the relay carrier (a binary relay frame's payload).
    pub fn receive_relay(self: &Arc<Self>, message: &[u8]) {
        self.run(|c| c.receive("relay", message));
    }

    /// Seals and sends one application message to the phone. Resolves once it is in the stream
    /// (`Ok(None)`: dropped before sealing); fails when the session has ended.
    pub fn send(self: &Arc<Self>, text: &str, droppable: bool) -> BoxFuture<'static, SendResult> {
        self.send_gated(text, droppable, None)
    }

    /// [`send`](Self::send) of a write `gate` may refuse (`SendOptions::gate`): `Ok(None)` when it did. The message takes its place
    /// behind those sent before it now; one that compresses or splits is packed on the bulk CPU lane ([`TransportSession::pack`]).
    pub fn send_gated(self: &Arc<Self>, text: &str, droppable: bool, gate: Option<WriteGate>) -> BoxFuture<'static, SendResult> {
        let handed = self.hand_over(text, false);
        self.send_handed(handed, text, droppable, gate)
    }

    /// Hands `text` over: from now until it is acknowledged or dropped the session holds it, counted once ([`held_bytes`]), and
    /// one handed over while the session is kept without a leg, or while the caller has it kept (`parked`, decided in the caller's
    /// own step, which may come before the session hears of it), is never dropped ([`Coord::hand_over`]). It goes on with
    /// [`send_handed`](Self::send_handed). Only the coordinator's lock is taken, and nothing the environment does is run: a caller
    /// may hand over in a step of its own.
    ///
    /// [`held_bytes`]: Self::held_bytes
    pub fn hand_over(&self, text: &str, parked: bool) -> Handed {
        lock(&self.coordinator).hand_over(text.len(), parked)
    }

    /// [`send_gated`](Self::send_gated) of a message `handed` over.
    pub fn send_handed(self: &Arc<Self>, handed: Handed, text: &str, droppable: bool, gate: Option<WriteGate>) -> BoxFuture<'static, SendResult> {
        let at = Instant::now();
        let field = if self.format.binary { lock(&self.byte_replies).take(text) } else { None };
        let attached = field.and_then(|field| lift(text, "result", field));
        let bytes = attached.as_ref().map_or(text.len(), Vec::len);
        lock(&self.bulk).reply(text, bytes, at);
        let (waiter, result) = oneshot::channel();
        let id = || self.fragment_ids.fetch_add(1, Ordering::Relaxed) + 1;
        let work = match attached {
            Some(message) => Work::Attached(message),
            None if packs_off_runtime(text.len(), self.format) => Work::Text(text.to_owned(), id()),
            None => Work::Ready(prepare_send(text, self.format, id())),
        };
        let options = SendOptions { droppable, stream: None, meter: None, gate };
        let packer = lock(&self.packer);
        match work {
            Work::Ready(prepared) if !packer.busy => {
                drop(packer);
                self.submit(prepared, options, waiter, handed);
            }
            work => {
                let attached = matches!(work, Work::Attached(_)) && !packer.busy;
                let unpacked = Unpacked { work, options, waiter, handed };
                if attached {
                    drop(packer);
                    self.pack_later(lock(&self.attached), true, unpacked);
                } else {
                    self.pack_later(packer, false, unpacked);
                }
            }
        }
        Box::pin(async move { result.await.unwrap_or(Err(SendError::Ended(EndReason::SessionEnded))) })
    }

    /// Puts a message behind those waiting in `packer` (`attached`: the attached ones).
    fn pack_later(self: &Arc<Self>, mut packer: MutexGuard<'_, Packer>, attached: bool, unpacked: Unpacked) {
        packer.waiting.push_back(unpacked);
        if !packer.busy {
            packer.busy = true;
            tokio::spawn(self.clone().pack(attached));
        }
    }

    /// Packs the messages waiting (`attached`: the attached ones) in order and hands each to the coordinator, until none waits.
    async fn pack(self: Arc<Self>, attached: bool) {
        loop {
            let next = {
                let mut packer = lock(if attached { &self.attached } else { &self.packer });
                let next = packer.waiting.pop_front();
                packer.busy = next.is_some();
                next
            };
            let Some(unpacked) = next else { return };
            if !attached && matches!(unpacked.work, Work::Attached(_)) {
                self.pack_later(lock(&self.attached), true, unpacked);
                continue;
            }
            let Unpacked { work, options, waiter, handed } = unpacked;
            let prepared = match work {
                Work::Text(text, id) => pack_text(self.env.pack_lane(), text, self.format, id).await,
                Work::Attached(message) => pack_attached(self.env.pack_lane(), message, self.format).await,
                Work::Ready(prepared) => prepared,
            };
            self.submit(prepared, options, waiter, handed);
        }
    }

    /// Hands a packed message to the coordinator, which takes it out of its hand-over's count in the step that queues it.
    fn submit(self: &Arc<Self>, prepared: Result<Prepared, SendError>, options: SendOptions, waiter: oneshot::Sender<SendResult>, handed: Handed) {
        match prepared {
            Err(error) => {
                self.run(|c| c.unhand(handed));
                let _ = waiter.send(Err(error));
            }
            Ok(prepared) => self.run(|c| match c.send_handed(prepared, options, handed) {
                Sent::Settled(result) => {
                    let _ = waiter.send(result);
                }
                Sent::Queued(ticket) => c.host_mut().wait_for(ticket, waiter),
            }),
        }
    }

    /// Resolves once the phone acknowledged everything in the stream now, or the session ended ([`Coord::delivered`]). A send is
    /// done once it is in the stream; ending the session then still discards it unsent or unread.
    pub async fn delivered(self: &Arc<Self>) {
        let (waiter, result) = oneshot::channel();
        self.run(|c| match c.delivered() {
            Sent::Settled(result) => {
                let _ = waiter.send(result);
            }
            Sent::Queued(ticket) => c.host_mut().wait_for(ticket, waiter),
        });
        let _ = result.await;
    }

    /// The phone's permission to view ended: a live-view message half in the stream ends the session
    /// ([`Coord::view_revoked`]).
    pub fn view_revoked(self: &Arc<Self>) {
        self.run(Coord::view_revoked);
    }

    /// The phone's relay leg ended and the session is kept for its return ([`Coord::relay_detached`]).
    pub fn relay_detached(self: &Arc<Self>) {
        self.run(Coord::relay_detached);
    }

    /// A new relay leg of the same phone carries the kept session ([`Coord::relay_attached`]).
    pub fn relay_attached(self: &Arc<Self>) {
        self.run(Coord::relay_attached);
    }

    /// Whether the session is kept without a relay leg.
    pub fn relay_parked(&self) -> bool {
        lock(&self.coordinator).relay_parked()
    }

    /// The bytes the session holds for its phone ([`Coord::held_bytes`]), those handed over and still on their way into its queue
    /// included.
    pub fn held_bytes(&self) -> usize {
        lock(&self.coordinator).held_bytes()
    }

    /// Messages queued for the stream and not yet in it, and whether a record would be admitted now.
    #[cfg(test)]
    pub(crate) fn backlog(&self) -> (usize, bool) {
        let coordinator = lock(&self.coordinator);
        (coordinator.diagnostics().queue_depth, coordinator.can_admit())
    }

    /// Ends the session from outside (client removed, revoked, replaced).
    pub fn close(self: &Arc<Self>, reason: EndReason) {
        self.run(|c| {
            c.close(reason);
        });
    }

    fn on_carrier_event(self: &Arc<Self>, connection_id: &str, event: CarrierEvent) {
        self.run(|c| match event {
            CarrierEvent::Offer { sdp } => {
                let local = sdp_fingerprints(&sdp).map(|fingerprints| LocalOffer { sdp, fingerprints }).map_err(|_| ());
                c.complete_offer(connection_id, local);
            }
            CarrierEvent::Candidate { candidate, relay_protocol, .. } => c.peer_candidate_event(connection_id, candidate, relay_protocol),
            CarrierEvent::Connected { remote_certificate } => {
                let matched = c.host_mut().peers.get_mut(connection_id).is_some_and(|peer| {
                    let ok = match (&peer.declared, &remote_certificate) {
                        (Some(declared), Some(certificate)) => certificate_matches(declared, certificate),
                        _ => false,
                    };
                    peer.certified = ok;
                    ok
                });
                if !matched {
                    c.peer_closed(connection_id, CloseReason::FingerprintMismatch);
                } else {
                    c.peer_connected(connection_id);
                }
            }
            CarrierEvent::Open { max_message_size, pair } => {
                if c.host_mut().peers.get(connection_id).is_some_and(|peer| peer.certified) {
                    c.peer_open(connection_id, max_message_size.map(f64::from), pair);
                }
            }
            CarrierEvent::Message { data, .. } => c.peer_message(connection_id, &data),
            CarrierEvent::Sent { channel, bytes, buffered_amount } => {
                if c.host_mut().peers.get_mut(connection_id).is_some_and(|peer| peer.report(channel, bytes, buffered_amount)) {
                    c.peer_drain(connection_id);
                }
            }
            CarrierEvent::Buffered { channel, buffered_amount } => {
                if c.host_mut().peers.get_mut(connection_id).is_some_and(|peer| peer.report(channel, 0, buffered_amount)) {
                    c.peer_drain(connection_id);
                }
            }
            CarrierEvent::PairRtt { rtt_ms, sctp } => {
                c.peer_pair_rtt(connection_id, rtt_ms);
                c.peer_sctp_stats(connection_id, sctp);
            }
            CarrierEvent::Moved { pair } => c.peer_moved(connection_id, pair),
            CarrierEvent::Window { bulk_bound } => c.peer_window(connection_id, bulk_bound),
            // The fault's detail can quote the peer's SDP (its addresses): only its category is logged.
            CarrierEvent::Failed(fault) => c.peer_failed(connection_id, close_reason(fault.reason), Some(fault.reason.wire_name())),
        });
    }
}

/// Writes the relay carrier's messages one at a time, each lane in the order the coordinator
/// produced it: a waiting control message goes before any waiting app message.
async fn relay_writer(session: Weak<TransportSession>, mut control: mpsc::UnboundedReceiver<Vec<u8>>, mut app: mpsc::UnboundedReceiver<Vec<u8>>) {
    loop {
        let (channel, message) = tokio::select! {
            biased;
            Some(message) = control.recv() => (PeerChannel::Control, message),
            Some(message) = app.recv() => (PeerChannel::App, message),
            else => return,
        };
        let Some(session) = session.upgrade() else { return };
        let ok = session.env.relay_write(&session.client_id, message).await;
        session.run(|c| c.complete_relay_send(channel, ok));
    }
}

/// How long the ticker rests while nothing is timed at every moment.
enum Rest {
    For(Duration),
    UntilWoken,
}

/// The delayed-ack timer, loss recovery, probes, keep-alive and path health: a tick every `MAX_ACK_DELAY_MS` while something is
/// timed that may come due ([`Timer::Often`]), else a rest until the next deadline or `wake`. After a rest it ticks at once, so
/// what woke it is timed from its arrival.
async fn ticker(session: Weak<TransportSession>, wake: Arc<Notify>) {
    loop {
        let mut every = mixdog_rt::time::interval(Duration::from_millis(MAX_ACK_DELAY_MS));
        every.set_missed_tick_behavior(mixdog_rt::time::MissedTickBehavior::Delay);
        let rest = loop {
            every.tick().await;
            let Some(session) = session.upgrade() else { return };
            #[cfg(test)]
            session.ticker_wakes.fetch_add(1, Ordering::Relaxed);
            if session.is_closed() {
                return;
            }
            if let Some(rest) = session.tick() {
                break rest;
            }
        };
        match rest {
            Rest::For(left) => {
                let _ = mixdog_rt::time::timeout(left, wake.notified()).await;
            }
            Rest::UntilWoken => wake.notified().await,
        }
    }
}

impl Drop for TransportSession {
    fn drop(&mut self) {
        self.ticker_wake.notify_one();
    }
}

/// The media adapter's view of its session.
struct SessionLink {
    session: Weak<TransportSession>,
}

#[async_trait]
impl MediaLink for SessionLink {
    fn can_admit(&self, stream: &str) -> bool {
        self.session.upgrade().is_some_and(|session| session.run(|c| c.media_can_admit(stream)))
    }

    async fn send(&self, message: Value, stream: Option<&str>, permit: Option<Permit>, gated: bool) -> Result<bool, ()> {
        let session = self.session.upgrade().ok_or(())?;
        let id = session.fragment_ids.fetch_add(1, Ordering::Relaxed) + 1;
        let text = message.to_string();
        let handed = session.hand_over(&text, false);
        let prepared = match pack_text(session.env.pack_lane(), text, session.format, id).await {
            Ok(prepared) => prepared,
            Err(_) => {
                session.run(|c| c.unhand(handed));
                return Err(());
            }
        };
        self.send_prepared(&session, prepared, stream, permit, gated, handed).await
    }

    async fn send_frame(&self, id: &str, frame: &[u8], stream: Option<&str>, permit: Option<Permit>, gated: bool) -> Result<bool, ()> {
        let session = self.session.upgrade().ok_or(())?;
        if !session.format.binary {
            let message = Media::Chunk { id: id.to_owned(), frame: URL_SAFE_NO_PAD.encode(frame) }.to_json();
            return self.send(message, stream, permit, gated).await;
        }
        let prepared = Prepared { records: vec![media_record(id, frame)], call_id: None, overtakable: false };
        let handed = lock(&session.coordinator).hand_over(0, false);
        self.send_prepared(&session, prepared, stream, permit, gated, handed).await
    }

    fn protocol_error(&self) {
        // Called from inside the coordinator's own callback: ended on the next turn.
        let session = self.session.clone();
        tokio::spawn(async move {
            if let Some(session) = session.upgrade() {
                session.run(Coord::media_protocol_error);
            }
        });
    }
}

/// A web page's view of its session: its records go as the media adapter's do, under the credential.
struct PageSession {
    link: SessionLink,
    permit: Permit,
    /// The head of the session's log lines.
    label: String,
}

#[async_trait]
impl PageLink for PageSession {
    fn can_admit(&self, stream: &str) -> bool {
        self.link.can_admit(stream)
    }

    async fn say(&self, message: &Value) -> Result<(), ()> {
        self.link.send(message.clone(), None, Some(self.permit.clone()), false).await.map(|_| ())
    }

    async fn record(&self, stream: &str, record: &[u8]) -> Result<bool, ()> {
        let session = self.link.session.upgrade().ok_or(())?;
        let handed = lock(&session.coordinator).hand_over(record.len(), false);
        let (record, deflate) = (record.to_vec(), deflates(record.len(), session.format.deflate));
        let make = move || prepare_page(record, deflate).map_err(|error| SendError::Other(error.to_string()));
        let prepared = if deflate { pack_on(session.env.pack_lane(), make).await } else { make() };
        let Ok(prepared) = prepared else {
            session.run(|c| c.unhand(handed));
            return Err(());
        };
        self.link.send_prepared(&session, prepared, Some(stream), Some(self.permit.clone()), true, handed).await
    }

    fn protocol_error(&self) {
        self.link.protocol_error();
    }

    fn log(&self, line: &str) {
        mixdog_rt::node_stderr!("{} web-page {line}", self.label);
    }
}

impl SessionLink {
    /// Queues a prepared media message `handed` over.
    async fn send_prepared(
        &self,
        session: &Arc<TransportSession>,
        prepared: Prepared,
        stream: Option<&str>,
        permit: Option<Permit>,
        gated: bool,
        handed: Handed,
    ) -> Result<bool, ()> {
        let (waiter, mut result) = oneshot::channel();
        let gate = permit.as_ref().filter(|_| gated).map(|permit| WriteGate(permit.commit_fn()));
        let options = SendOptions { droppable: false, stream: stream.map(str::to_owned), meter: None, gate };
        let mut queued = None;
        session.run(|c| match c.send_handed(prepared, options, handed) {
            Sent::Settled(result) => {
                let _ = waiter.send(result);
            }
            Sent::Queued(ticket) => {
                queued = Some(ticket);
                c.host_mut().wait_for(ticket, waiter);
            }
        });
        // A delivery waits in the coordinator's queue behind what is ahead of it. When its authority ends first, it is withdrawn from
        // the queue (its ticket released, nothing of it sealed) instead of waiting for room that may never come.
        let result = match (permit, queued) {
            (Some(permit), Some(ticket)) => {
                let settled = tokio::select! {
                    settled = &mut result => Some(settled),
                    () = permit.ended() => None,
                };
                match settled {
                    Some(settled) => settled,
                    None => {
                        session.run(|c| c.cancel_send(ticket));
                        result.await
                    }
                }
            }
            _ => result.await,
        };
        match result {
            Ok(Ok(sent)) => Ok(sent.is_some()),
            _ => Err(()),
        }
    }
}
