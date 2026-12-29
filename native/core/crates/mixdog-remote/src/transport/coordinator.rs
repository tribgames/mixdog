//! The desktop side of one transport session (`main/remote-transport/coordinator.ts`): the stream
//! cores (sender, receiver, assembler), the relay carrier that is always there and at most one
//! direct peer connection, promoted only after a fresh ping/pong on it and demoted only on a stall
//! or a hard failure.
//!
//! The coordinator is a state machine: it owns no clock, socket or task. Every continuation Node
//! reaches through a promise (a seal, an open, an ICE lookup, an offer, a delivery, a relay write)
//! is a `Job`, run first-in first-out by `settle`, so the order of every effect is the order Node
//! produced (`tests/it/transport_coordinator.rs` replays the recorded effects). A host operation
//! that completes later answers through the `complete_*` methods; one that is done at once says
//! so (`Settle::Now`) and its continuation is queued exactly where Node's microtask would be.

type WriteGateCallback = dyn Fn(&mut dyn FnMut()) -> bool + Send + Sync;

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::VecDeque;

use serde_json::Value;
use serde_json::json;

use super::consts::BUFFER_HIGH_BYTES;
use super::consts::BUFFER_LOW_BYTES;
use super::consts::CHUNK_BYTES;
use super::consts::CHUNK_HEADER_BYTES;
use super::consts::CONTROL_RESERVE_BYTES;
use super::consts::MAX_ACK_DELAY_MS;
use super::consts::MAX_APPLICATION_MESSAGE_BYTES;
use super::consts::MAX_RECORD_PLAINTEXT_BYTES;
use super::consts::MAX_RECORDS_IN_FLIGHT;
use super::consts::NEGOTIATION_TIMEOUT_MS;
use super::consts::PING_MS;
use super::consts::PREFIX_BYTES;
use super::consts::SIGNALING_WINDOW_BYTES;
use super::consts::carrier_fits;
use super::control::Control;
use super::control::ack_json;
use super::control::ping_json;
use super::control::pong_json;
use super::control::read_control;
use super::control::repair_json;
use super::frame::Message;
use super::frame::decode_message;
use super::frame::encode_control;
use super::frame::encode_record;
use super::path::PathMonitor;
use super::path::RttEstimate;
use super::receiver::AcceptResult;
use super::receiver::Receiver;
use super::sender::Admission;
use super::sender::Sender;
use super::signal::CloseReason;
use super::signal::Role;
use super::signal::Signal;
use super::signal::SignalRef;
use super::signal::parse_signal;
use super::split::Assembly;
use super::split::AssemblyPool;
use super::split::MessageAssembler;
use super::split::PAGE_TAG;
use super::split::Prepared;
use super::split::RecordFormat;
use super::split::prepare;
use crate::e2ee::ControlLane;
use crate::e2ee::ControlOpen;
use crate::webrtc::config::Candidate;
use crate::webrtc::config::CandidatePair;
use crate::webrtc::config::CandidatePath;
use crate::webrtc::config::CandidateType;
use crate::webrtc::config::IceServer;
use crate::webrtc::config::RelayProtocol;
use crate::webrtc::config::SctpStats;
use crate::webrtc::config::TransportProtocol;
use crate::webrtc::signal::Fingerprint;
use crate::webrtc::signal::candidate_json;
use crate::webrtc::signal::ice_servers_json;
use crate::webrtc::signal::parse_ice_servers;

/// The result of a host operation: done now, or reported later through a `complete_*` method.
pub enum Settle<T> {
    Now(T),
    Later,
}

/// The lanes of a carrier: a direct carrier's data channels, or the relay's two write queues.
/// `App` carries record kinds 1 and 2, `Control` kind 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerChannel {
    App,
    Control,
}

impl PeerChannel {
    pub const fn name(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Control => "control",
        }
    }
}

/// What a new direct peer is created with.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerInit {
    pub session_id: String,
    pub connection_id: String,
    pub ice_servers: Vec<IceServer>,
}

/// The offering side's local description and its own `a=fingerprint` set.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalOffer {
    pub sdp: String,
    pub fingerprints: Vec<Fingerprint>,
}

/// Why a stream sealing refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SealFault {
    /// The plaintext exceeds one record; refused before a sequence is assigned.
    Oversize,
    Broken,
}

/// The E2EE channel operations the stream needs.
#[allow(
    clippy::result_unit_err,
    reason = "This existing boundary intentionally returns an opaque refusal; the coordinator supplies the stable end reason without exposing a new public error type"
)]
pub trait StreamChannel {
    /// Seals one record whose plaintext is already packed (`split::prepare`).
    fn encrypt_binary(&mut self, packed: &[u8]) -> Result<Vec<u8>, SealFault>;
    /// How this session's records carry messages, as its handshake settled.
    fn record_format(&self) -> RecordFormat {
        RecordFormat::default()
    }
    /// The plaintext of one application box (a JSON document).
    fn decrypt_json(&mut self, box_bytes: &[u8]) -> Result<Vec<u8>, ()>;
    fn seal_control(&mut self, message: &Value, lane: &ControlLane) -> Result<Vec<u8>, ()>;
    fn open_control(&mut self, raw: &[u8], lane: &ControlLane) -> Result<ControlOpen, ()>;
    fn register_control_lane(&mut self, lane: &ControlLane) -> Result<(), ()>;
    fn activate_control_lane(&mut self, lane: &ControlLane) -> Result<(), ()>;
    fn retire_control_lane(&mut self, lane: &ControlLane) -> Result<(), ()>;
}

/// Everything the coordinator asks of its surroundings.
pub trait Host {
    fn now(&mut self) -> u64;
    fn log(&mut self, line: &str);
    /// 128 random bits as base64url: unguessable, 22 chars, within the signal token limit.
    fn mint_connection_id(&mut self) -> String;
    /// Writes one MXT message as one binary relay frame on the non-droppable path; `Now(ok)` once
    /// the socket took it (`ok` false: the leg is gone). Each lane is written in the order it was
    /// handed; a `Control` message goes out ahead of `App` messages still waiting, so signalling
    /// never queues behind the app backlog.
    fn relay_send(&mut self, channel: PeerChannel, message: &[u8]) -> Settle<bool>;
    /// The relay socket took `bytes` of a payload that asked to be metered.
    fn relay_meter(&mut self, token: u64, bytes: usize);
    /// One complete application message from the client, in stream order.
    fn deliver(&mut self, payload: &[u8], bytes: usize) -> Settle<()>;
    /// The coordinator ended the session itself; not called for `close()`.
    fn ended(&mut self, ended: &Ended);
    /// Authenticated inbound arrived (a record opened, a control box opened).
    fn authenticated(&mut self);
    /// An authenticated `close{reason:'suspended'}` arrived: the leg is in the background.
    fn suspended(&mut self);
    /// The ICE/TURN set for a new peer.
    /// connection_id names the attempt the set is for; a host that answers later reports it back.
    fn resolve_ice(&mut self, connection_id: &str) -> Settle<Result<Value, ()>>;
    /// Whether the ICE set is in hand: `resolve_ice` would answer `Now`, asking nothing of the network.
    fn ice_in_hand(&mut self) -> bool;
    /// Whether a peer host is attached; absent, the session stays on the relay.
    fn peer_host_attached(&mut self) -> bool;
    /// Creates the offering peer of one session. `Err`: the host cannot run one now.
    #[allow(
        clippy::result_unit_err,
        reason = "This existing boundary intentionally returns an opaque refusal; the coordinator supplies the stable end reason without exposing a new public error type"
    )]
    fn peer_create(&mut self, init: &PeerInit) -> Result<(), ()>;
    fn peer_offer(&mut self, connection_id: &str) -> Settle<Result<LocalOffer, ()>>;
    fn peer_answer(&mut self, connection_id: &str, sdp: &str, fingerprints: &[Fingerprint]) -> Settle<Result<(), ()>>;
    fn peer_candidate(&mut self, connection_id: &str, candidate: &Option<Candidate>) -> Settle<Result<(), ()>>;
    /// Queues one carrier message; false: refused, nothing queued.
    fn peer_send(&mut self, connection_id: &str, channel: PeerChannel, message: &[u8]) -> bool;
    /// The connection's aggregate load over both channels.
    fn peer_buffered(&mut self, connection_id: &str) -> usize;
    /// The app channel's share of that load: what a record sealed now waits behind on its stream, and what the channel's
    /// drain signal counts.
    fn peer_app_buffered(&mut self, connection_id: &str) -> usize {
        self.peer_buffered(connection_id)
    }
    fn peer_close(&mut self, connection_id: &str, reason: CloseReason);
    /// A `send` that was queued is settled.
    fn send_settled(&mut self, ticket: u64, result: SendResult);
}

/// A media adapter riding the session (`remote-transport/media.ts`).
pub trait MediaAdapter {
    /// One authenticated application payload: true when it was a media message (consumed).
    fn receive(&mut self, payload: &Value) -> bool;
    /// Admission may have opened: an ack advance, a carrier drain or change.
    fn writable(&mut self);
    fn close(&mut self);
}

/// The PC's localhost page a phone draws itself, riding the session (`crate::web_page`). Called inside the coordinator: it may not
/// call the session back.
pub trait PageAdapter {
    /// One authenticated application payload: true when it was a `web-page` message (consumed).
    fn receive(&mut self, payload: &Value) -> bool;
    /// One data record (`PAGE_TAG`). An error ends the session.
    fn record(&mut self, plaintext: &[u8]) -> Result<(), super::TransportError>;
    /// Admission may have opened, as [`MediaAdapter::writable`].
    fn writable(&mut self);
    /// Bytes held for the page: read of its server and not yet in the stream, or sent by the phone and not yet written on.
    fn held_bytes(&self) -> usize;
    fn close(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    SessionEnded,
    Revoked,
    RecordExpiry,
    AssemblyStalled,
    ProtocolError,
    SealFailed,
}

impl EndReason {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::SessionEnded => "session-ended",
            Self::Revoked => "revoked",
            Self::RecordExpiry => "record-expiry",
            Self::AssemblyStalled => "assembly-stalled",
            Self::ProtocolError => "protocol-error",
            Self::SealFailed => "seal-failed",
        }
    }
}

/// The session's end: calls whose answers were sealed but never acked, or never sealed. The client
/// fails them as ambiguous (never replayed into a new session).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub reason: EndReason,
    pub ambiguous_call_ids: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendError {
    /// The session ended; nothing more will be sealed.
    Ended(EndReason),
    /// Refused before sealing: the message exceeds the relay's frame ceiling.
    Oversize(usize),
    /// The channel refused the plaintext's size before sealing (a RangeError).
    Range,
    Other(String),
}

/// `Ok(Some(wire bytes))` once every record is in the sender; `Ok(None)` when a droppable message
/// was dropped before sealing.
pub type SendResult = Result<Option<usize>, SendError>;

#[derive(Clone, Debug, Default)]
pub struct SendOptions {
    pub droppable: bool,
    /// A bulk media stream id: the message is admitted against the stream's credit.
    pub stream: Option<String>,
    /// Asks the host for `relay_meter` with the bytes of each relay message of this payload.
    pub meter: Option<u64>,
    /// A write the phone may be refused at (the live view's, `DeviceRegistry::write_view`): all its records are sealed in one step
    /// under the gate, or none, and the sealed ones enter the stream as the window admits them.
    pub gate: Option<WriteGate>,
}

/// A message's place in what the session holds, from its hand-over until its records are queued ([`Coordinator::hand_over`]):
/// given back by [`Coordinator::send_handed`] or [`Coordinator::unhand`], exactly once.
#[must_use]
#[derive(Debug)]
pub struct Handed {
    bytes: usize,
    /// Handed over while the session was kept without a leg: never dropped ([`Coordinator::drops_forbidden`]).
    kept: bool,
}

/// Runs a write (its argument) only while it is allowed, in one step with what ends the permission; false when it refused.
#[derive(Clone)]
pub struct WriteGate(pub std::sync::Arc<WriteGateCallback>);

impl std::fmt::Debug for WriteGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WriteGate")
    }
}

pub enum Sent {
    /// Settled at once.
    Settled(SendResult),
    /// Queued: `Host::send_settled` answers with this ticket.
    Queued(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathReason {
    ChannelOpen,
    FingerprintMismatch,
    MessageSize,
    Stall,
    ChannelFailed,
    IceFailed,
    NegotiationTimeout,
    PeerHostUnavailable,
    Suspended,
    SessionEnded,
}

impl PathReason {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::ChannelOpen => "channel-open",
            Self::FingerprintMismatch => "fingerprint-mismatch",
            Self::MessageSize => "message-size",
            Self::Stall => "stall",
            Self::ChannelFailed => "channel-failed",
            Self::IceFailed => "ice-failed",
            Self::NegotiationTimeout => "negotiation-timeout",
            Self::PeerHostUnavailable => "peer-host-unavailable",
            Self::Suspended => "suspended",
            Self::SessionEnded => "session-ended",
        }
    }
}

fn path_reason_of(reason: CloseReason) -> PathReason {
    match reason {
        CloseReason::FingerprintMismatch => PathReason::FingerprintMismatch,
        CloseReason::IceFailed => PathReason::IceFailed,
        CloseReason::NegotiationTimeout => PathReason::NegotiationTimeout,
        CloseReason::PeerHostUnavailable => PathReason::PeerHostUnavailable,
        CloseReason::Suspended => PathReason::Suspended,
        CloseReason::Stall => PathReason::Stall,
        CloseReason::SessionEnded => PathReason::SessionEnded,
        _ => PathReason::ChannelFailed,
    }
}

/// `RemoteTransportCoordinatorDiagnostics`, never content.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostics {
    pub path: &'static str,
    pub reason: Option<PathReason>,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub direct_bytes_sent: u64,
    pub direct_bytes_received: u64,
    pub queue_depth: usize,
    pub outstanding_bytes: usize,
    pub retransmits: u64,
    pub receiver: Value,
    pub turn_allocations: u64,
    pub malformed: u64,
    pub forged: u64,
    pub retained_offers: usize,
}

impl Diagnostics {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "reason": self.reason.map(PathReason::wire_name),
            "bytesSent": self.bytes_sent,
            "bytesReceived": self.bytes_received,
            "directBytesSent": self.direct_bytes_sent,
            "directBytesReceived": self.direct_bytes_received,
            "queueDepth": self.queue_depth,
            "outstandingBytes": self.outstanding_bytes,
            "retransmits": self.retransmits,
            "receiver": self.receiver,
            "turnAllocations": self.turn_allocations,
            "malformed": self.malformed,
            "forged": self.forged,
            "retainedOffers": self.retained_offers,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Carrier {
    Relay,
    Direct(String),
}

impl Carrier {
    fn id(&self) -> String {
        match self {
            Self::Relay => "relay".to_owned(),
            Self::Direct(connection) => format!("direct:{connection}"),
        }
    }
}

const RELAY_ID: &str = "relay";

struct Direct {
    connection_id: String,
    lane: ControlLane,
    generation: u64,
    peer: bool,
    monitor: PathMonitor,
    started_at: u64,
    open: bool,
    relayed: bool,
    /// The set this peer was created with, signaled in its offer.
    ice_servers: Vec<IceServer>,
    local: Tally,
    remote: Tally,
    /// This side has named every candidate it has: nothing of the attempt is left to signal but its end.
    gathered: bool,
    /// This side's relay candidates by the transport their TURN allocation uses.
    local_relay: RelayTally,
    /// The pair selected when the path opened; `None` until it opens.
    selected_at_open: Option<String>,
    /// The selected candidate pair's latest round trip the peer reported, in milliseconds.
    pair_rtt_ms: Option<f64>,
    /// The SCTP association's counters the peer last reported.
    sctp: Option<SctpStats>,
    /// What bulk may leave queued on the connection, as the peer last reported it from the drain it measured
    /// (`PathDrain::bound`); `None` until the first report.
    bulk_bound: Option<usize>,
    steps: Steps,
}

/// When an attempt reached each step, in milliseconds from its start, for its close line: the first step with no time
/// is where an attempt that never carried anything stopped.
#[derive(Default)]
struct Steps {
    /// The offer went out on the relay.
    offer: Option<u64>,
    /// The client's answer came back.
    answer: Option<u64>,
    /// The client's first candidate came: there is an address to check from here.
    candidate: Option<u64>,
    /// ICE found a pair and DTLS completed on it.
    connected: Option<u64>,
    /// Both channels opened.
    open: Option<u64>,
    /// The validation ping came back and the path took the traffic.
    promoted: Option<u64>,
    /// A path that opened over TURN moved to a direct pair.
    left_turn: Option<u64>,
}

impl std::fmt::Display for Steps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let steps = [
            ("offer", self.offer),
            ("answer", self.answer),
            ("candidate", self.candidate),
            ("connected", self.connected),
            ("open", self.open),
            ("promoted", self.promoted),
            ("left-turn", self.left_turn),
        ];
        for (index, (name, at)) in steps.into_iter().enumerate() {
            if index > 0 {
                f.write_str(",")?;
            }
            match at {
                Some(at) => write!(f, "{name}:{at}")?,
                None => write!(f, "{name}:-")?,
            }
        }
        Ok(())
    }
}

impl Direct {
    fn id(&self) -> String {
        format!("direct:{}", self.connection_id)
    }
}

/// One side's candidates of an attempt by type (`typ`, RFC 8839 §5.1), for its close line.
#[derive(Default)]
struct Tally {
    host: u32,
    srflx: u32,
    prflx: u32,
    relay: u32,
    /// The addresses its network's NAT gave it: compared with the other side's, never logged.
    mapped: Vec<String>,
}

impl Tally {
    fn add(&mut self, candidate: &Option<Candidate>) {
        let Some(candidate) = candidate else { return };
        let words: Vec<&str> = candidate.candidate.split_ascii_whitespace().collect();
        let count = match words.iter().position(|word| *word == "typ").and_then(|at| words.get(at + 1)).copied() {
            Some("host") => &mut self.host,
            Some("srflx") => {
                self.mapped.extend(words.get(4).map(|address| (*address).to_owned()));
                &mut self.srflx
            }
            Some("prflx") => &mut self.prflx,
            Some("relay") => &mut self.relay,
            _ => return,
        };
        *count += 1;
    }
}

/// Whether both ends stood behind the same NAT, for the close line: `yes` is the phone on this PC's own network, `no`
/// another one (a mobile network). `-` when either side named no such address.
fn shared_nat(local: &Tally, remote: &Tally) -> &'static str {
    if local.mapped.is_empty() || remote.mapped.is_empty() {
        "-"
    } else if local.mapped.iter().any(|address| remote.mapped.contains(address)) {
        "yes"
    } else {
        "no"
    }
}

impl std::fmt::Display for Tally {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "host:{},srflx:{},prflx:{},relay:{}", self.host, self.srflx, self.prflx, self.relay)
    }
}

/// This side's relay candidates of an attempt by how their TURN server is reached, for its close line.
#[derive(Default)]
struct RelayTally {
    udp: u32,
    tcp: u32,
    tls: u32,
}

impl RelayTally {
    fn add(&mut self, relay_protocol: Option<RelayProtocol>) {
        match relay_protocol {
            Some(RelayProtocol::Udp) => self.udp += 1,
            Some(RelayProtocol::Tcp) => self.tcp += 1,
            Some(RelayProtocol::Tls) => self.tls += 1,
            None => {}
        }
    }
}

impl std::fmt::Display for RelayTally {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "udp:{},tcp:{},tls:{}", self.udp, self.tcp, self.tls)
    }
}

const fn relay_protocol_name(relay_protocol: RelayProtocol) -> &'static str {
    match relay_protocol {
        RelayProtocol::Udp => "udp",
        RelayProtocol::Tcp => "tcp",
        RelayProtocol::Tls => "tls",
    }
}

const fn candidate_type_name(candidate_type: CandidateType) -> &'static str {
    match candidate_type {
        CandidateType::Host => "host",
        CandidateType::Srflx => "srflx",
        CandidateType::Prflx => "prflx",
        CandidateType::Relay => "relay",
    }
}

/// The pair selected at open as the close line names it: this side's candidate type and transport and, for a relay
/// candidate, the transport of its TURN allocation. `unknown` is a report that named no pair, or no relay transport.
/// The remote candidate is left out: it does not say how the peer reaches its own TURN server.
fn selected_at_open(pair: Option<&CandidatePair>) -> String {
    let Some(pair) = pair else { return "unknown".to_owned() };
    let kind = candidate_type_name(pair.local_type);
    let protocol = match pair.protocol {
        Some(TransportProtocol::Udp) => "udp",
        Some(TransportProtocol::Tcp) => "tcp",
        None => "unknown",
    };
    if pair.local_type == CandidateType::Relay {
        format!("{kind}/{protocol}/{}", pair.relay_protocol.map_or("unknown", relay_protocol_name))
    } else {
        format!("{kind}/{protocol}")
    }
}

/// A round trip in milliseconds as a close line names it: `-` when none was measured.
fn rtt_field(ms: Option<f64>) -> String {
    ms.map_or_else(|| "-".to_owned(), |ms| format!("{ms:.1}"))
}

/// ` detail=<detail>` for a log line, or nothing for an absent or empty detail.
fn detail_field(detail: Option<&str>) -> String {
    detail.filter(|detail| !detail.is_empty()).map(|detail| format!(" detail={detail}")).unwrap_or_default()
}

/// An ended attempt's close line up to its retry fields, and when it ended.
struct EndedAttempt {
    summary: String,
    at: u64,
}

/// Longest wait between the starts of direct attempts that keep failing: each failed attempt
/// doubles the negotiation window up to this.
const DIRECT_RETRY_MAX_MS: u64 = 16 * NEGOTIATION_TIMEOUT_MS;

/// The wait from an attempt's start to the next one's after `failures` attempts in a row never
/// opened.
fn retry_window(failures: u32) -> u64 {
    (NEGOTIATION_TIMEOUT_MS << failures.saturating_sub(1).min(4)).min(DIRECT_RETRY_MAX_MS)
}

struct OfferRef {
    connection_id: String,
    generation: u64,
    closed_at: Option<u64>,
}

struct Outgoing {
    /// Each record's packed plaintext; taken as it is sealed.
    pieces: Vec<Vec<u8>>,
    index: usize,
    stream: Option<String>,
    droppable: bool,
    /// Handed over while the session was kept without a leg, or waiting when it was kept: never dropped, and its last record is
    /// one the phone must acknowledge before anything is dropped again.
    kept: bool,
    call_id: Option<u64>,
    wire_bytes: usize,
    meter: Option<u64>,
    ticket: u64,
    gate: Option<WriteGate>,
    /// A gated message's records, all sealed once its gate allowed it; they enter the stream as the window admits them.
    sealed: Vec<Vec<u8>>,
    /// One-record messages queued behind it are sealed ahead of its records (`Prepared::overtakable`).
    overtakable: bool,
}

/// An [`Admission`] that owns its stream id, so it outlives the read of the queue it came from.
struct Wanted {
    stream: Option<String>,
    large: bool,
    buffered_amount: usize,
    bulk_bound: usize,
}

impl Wanted {
    fn admission(&self) -> Admission<'_> {
        Admission { stream: self.stream.as_deref(), large: self.large, buffered_amount: self.buffered_amount, bulk_bound: self.bulk_bound }
    }
}

struct Held {
    plaintext: Vec<u8>,
    bytes: usize,
}

enum Job {
    Wake,
    RelayDone {
        bytes: usize,
        ok: bool,
        meter: Option<u64>,
    },
    ControlSealed {
        carrier: Carrier,
        result: Result<Vec<u8>, ()>,
    },
    ControlOpened {
        key: String,
        result: Result<ControlOpen, ()>,
    },
    Encrypted(Result<Vec<u8>, SealFault>),
    Decrypted {
        sequence: u64,
        bytes: usize,
        result: Result<Vec<u8>, ()>,
    },
    /// `await deps.deliver(..)` returned; the awaited `assemble` resolves one tick later.
    Delivered,
    Assembled(bool),
    IceResolved {
        connection_id: String,
        result: Result<Value, ()>,
    },
    OfferReady {
        connection_id: String,
        result: Result<LocalOffer, ()>,
    },
    AnswerFailed {
        connection_id: String,
    },
    /// The session's first offer was written to the relay.
    OfferOut,
}

enum DrainInput {
    Start,
    WhileHead,
    Decrypted { sequence: u64, bytes: usize, result: Result<Vec<u8>, ()> },
    Assembled(bool),
    WhileExit,
}

/// When a session's timers are next of use, the soonest first ([`Coordinator::timer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Timer {
    /// Something is timed that may be due at any moment: a tick every `MAX_ACK_DELAY_MS`.
    Often,
    /// Nothing is due before this time of the host's clock.
    At(u64),
    /// Nothing until an event brings something to time.
    Never,
}

pub struct Coordinator<C: StreamChannel, H: Host> {
    session_id: String,
    channel: C,
    host: H,
    media: Option<Box<dyn MediaAdapter + Send>>,
    page: Option<Box<dyn PageAdapter + Send>>,
    label: String,
    sender: Sender,
    receiver: Receiver,
    assembler: MessageAssembler,
    relay_monitor: PathMonitor,
    jobs: VecDeque<Job>,
    closed: bool,
    ended: Option<Ended>,
    current_direct: bool,
    direct: Option<Direct>,
    generation: u64,
    next_attempt_at: u64,
    /// Direct attempts in a row that closed without opening.
    direct_failures: u32,
    /// When the latest direct attempt started.
    attempt_started_at: u64,
    direct_unfit: bool,
    suspended: bool,
    /// The phone's relay leg is gone and the session is kept for its return (`relay_detached`): nothing is sealed or written to the
    /// relay, and no timer runs until a new leg carries it (`relay_attached`).
    relay_parked: bool,
    /// Bytes of the messages handed over and not yet queued: packed, or waiting to be ([`Handed`]).
    transit: usize,
    /// Of those, the messages handed over while the session was kept without a leg.
    kept_in_transit: usize,
    /// The last record of a message handed over while the session was kept: nothing is dropped until the phone acknowledged it.
    kept_through: u64,
    /// Records wait for the first offer of the session, or of its resume, to be on the relay. The phone
    /// of a new session asks for nothing before record 1, so every reply is a round trip behind the offer
    /// and the host candidates gathered with it, in each first-in first-out queue between here and the
    /// phone. Only while making the offer is local work: set when the ICE set is in hand at the open or the
    /// resume, cleared as soon as the set has to be asked for.
    offer_first: bool,
    /// [`Self::offer_first`] of a resume: its records are at hand already, so they also let the host candidates, which follow the
    /// offer within a tick, go first.
    resuming: bool,
    reason: Option<PathReason>,
    turn_allocations: u64,
    fragment_id: u64,
    format: RecordFormat,
    /// The ticket of the message whose record is being sealed.
    sealing: Option<u64>,
    relay_in_flight: usize,
    /// Relay writes the host has not settled, per lane (indexed by `PeerChannel`), oldest first,
    /// with their meters.
    relay_pending: [VecDeque<(usize, Option<u64>)>; 2],
    bytes_sent: u64,
    bytes_received: u64,
    direct_bytes_sent: u64,
    direct_bytes_received: u64,
    direct_carried: bool,
    malformed: u64,
    forged: u64,
    pending_opens: u64,
    ping_id: u64,
    pings: HashMap<u64, (String, u64)>,
    last_ping_at: HashMap<String, u64>,
    queue: VecDeque<Outgoing>,
    last_offer: Option<OfferRef>,
    previous_offer: Option<OfferRef>,
    call_ids: BTreeMap<u64, u64>,
    relay_writers: BTreeMap<u64, u64>,
    arrived_on: BTreeMap<u64, String>,
    held: Option<Held>,
    woken: bool,
    pumping: bool,
    draining: bool,
    drain_again: bool,
    next_ticket: u64,
    /// Who waits for the phone to have acknowledged a record, as (its sequence, their ticket) ([`Self::delivered`]).
    awaited: Vec<(u64, u64)>,
}

/// The records of one message to send, or why it cannot be sent: [`prepare`] with the send's errors.
pub fn prepare_send(payload: &str, format: RecordFormat, fragment_id: u64) -> Result<Prepared, SendError> {
    prepare(payload, format, fragment_id).map_err(|error| {
        let bytes = payload.len();
        if bytes > MAX_APPLICATION_MESSAGE_BYTES { SendError::Oversize(bytes) } else { SendError::Other(error.to_string()) }
    })
}

/// Wire bytes of one sealed box once framed (`encodeRemoteTransportRecord`).
fn record_wire_bytes(box_bytes: usize) -> usize {
    if box_bytes <= CHUNK_BYTES { PREFIX_BYTES + box_bytes } else { box_bytes + box_bytes.div_ceil(CHUNK_BYTES) * CHUNK_HEADER_BYTES }
}

fn is_control_tag(value: &Value) -> bool {
    matches!(value.get("t").and_then(Value::as_str), Some("ack" | "repair" | "ping" | "pong"))
}

/// `String(maxMessageSize)`.
fn js_number(value: Option<f64>) -> String {
    match value {
        None => "null".to_owned(),
        Some(n) if n.is_infinite() => if n > 0.0 { "Infinity" } else { "-Infinity" }.to_owned(),
        Some(n) if n.fract() == 0.0 && n.abs() < 1e21 => format!("{}", n as i128),
        Some(n) => n.to_string(),
    }
}

impl<C: StreamChannel, H: Host> Coordinator<C, H> {
    pub fn new(session_id: &str, channel: C, mut host: H, pool: AssemblyPool) -> Self {
        let now = host.now();
        let offer_first = host.peer_host_attached() && host.ice_in_hand();
        let session: String = session_id.chars().take(8).collect();
        let format = channel.record_format();
        Self {
            session_id: session_id.to_owned(),
            channel,
            host,
            media: None,
            page: None,
            label: format!("[mixdog-remote-transport] session={session}"),
            sender: Sender::new(),
            receiver: Receiver::new(),
            assembler: MessageAssembler::with_format(pool, format.binary),
            relay_monitor: PathMonitor::new(now),
            jobs: VecDeque::new(),
            closed: false,
            ended: None,
            current_direct: false,
            direct: None,
            generation: 0,
            next_attempt_at: now,
            direct_failures: 0,
            attempt_started_at: now,
            direct_unfit: false,
            suspended: false,
            relay_parked: false,
            transit: 0,
            kept_in_transit: 0,
            kept_through: 0,
            offer_first,
            resuming: false,
            reason: None,
            turn_allocations: 0,
            fragment_id: 0,
            format,
            sealing: None,
            relay_in_flight: 0,
            relay_pending: [VecDeque::new(), VecDeque::new()],
            bytes_sent: 0,
            bytes_received: 0,
            direct_bytes_sent: 0,
            direct_bytes_received: 0,
            direct_carried: false,
            malformed: 0,
            forged: 0,
            pending_opens: 0,
            ping_id: 0,
            pings: HashMap::new(),
            last_ping_at: HashMap::new(),
            queue: VecDeque::new(),
            last_offer: None,
            previous_offer: None,
            call_ids: BTreeMap::new(),
            relay_writers: BTreeMap::new(),
            arrived_on: BTreeMap::new(),
            held: None,
            woken: false,
            pumping: false,
            draining: false,
            drain_again: false,
            next_ticket: 0,
            awaited: Vec::new(),
        }
    }

    pub fn set_media(&mut self, media: Box<dyn MediaAdapter + Send>) {
        self.media = Some(media);
    }

    pub fn set_page(&mut self, page: Box<dyn PageAdapter + Send>) {
        self.page = Some(page);
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    pub fn channel(&self) -> &C {
        &self.channel
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Runs queued continuations until none is left (a microtask drain).
    pub fn settle(&mut self) {
        while let Some(job) = self.jobs.pop_front() {
            self.run(job);
        }
    }

    fn run(&mut self, job: Job) {
        match job {
            Job::Wake => {
                self.woken = false;
                if self.closed {
                    return;
                }
                self.flush_carrier();
                self.pump_outbound();
                if let Some(media) = self.media.as_mut() {
                    media.writable();
                }
                if let Some(page) = self.page.as_mut() {
                    page.writable();
                }
            }
            Job::RelayDone { bytes, ok, meter } => {
                if ok {
                    // Diagnostics only: none runs once the session is closed.
                    if !self.closed
                        && let Some(token) = meter
                    {
                        self.host.relay_meter(token, bytes);
                    }
                }
                self.relay_in_flight = self.relay_in_flight.saturating_sub(bytes);
                self.wake();
            }
            Job::ControlSealed { carrier, result } => match result {
                Ok(box_bytes) => {
                    if self.closed || !self.carrier_usable(&carrier) {
                        return;
                    }
                    if let Ok(message) = encode_control(&box_bytes) {
                        self.write(&carrier, PeerChannel::Control, message, None);
                    }
                }
                Err(()) => self.fail(EndReason::SealFailed),
            },
            Job::ControlOpened { key, result } => {
                self.pending_opens = self.pending_opens.saturating_sub(1);
                match result {
                    Ok(opened) => self.handle_opened(&key, opened),
                    Err(()) => self.forged += 1,
                }
            }
            Job::Encrypted(result) => self.on_encrypted(result),
            Job::Decrypted { sequence, bytes, result } => self.drain_run(DrainInput::Decrypted { sequence, bytes, result }),
            Job::Delivered => self.jobs.push_back(Job::Assembled(!self.closed)),
            Job::Assembled(keep_going) => self.drain_run(DrainInput::Assembled(keep_going)),
            Job::IceResolved { connection_id, result } => self.on_ice(&connection_id, result),
            Job::OfferReady { connection_id, result } => self.on_offer(&connection_id, result),
            Job::AnswerFailed { connection_id } => {
                if self.live(&connection_id) {
                    self.close_direct(&connection_id, CloseReason::ChannelFailed, true, None, None);
                }
            }
            Job::OfferOut => self.release_records(),
        }
    }

    fn release_records(&mut self) {
        self.offer_first = false;
        self.resuming = false;
        self.wake();
    }

    /// The relay socket took (or lost) the oldest write on `channel`'s lane the host reported `Later`.
    pub fn complete_relay_send(&mut self, channel: PeerChannel, ok: bool) {
        if let Some((bytes, meter)) = self.relay_pending[channel as usize].pop_front() {
            self.jobs.push_back(Job::RelayDone { bytes, ok, meter });
        }
    }

    pub fn complete_deliver(&mut self) {
        self.jobs.push_back(Job::Delivered);
    }

    pub fn complete_ice(&mut self, connection_id: &str, result: Result<Value, ()>) {
        self.jobs.push_back(Job::IceResolved { connection_id: connection_id.to_owned(), result });
    }

    pub fn complete_offer(&mut self, connection_id: &str, result: Result<LocalOffer, ()>) {
        self.jobs.push_back(Job::OfferReady { connection_id: connection_id.to_owned(), result });
    }

    pub fn complete_answer(&mut self, connection_id: &str, result: Result<(), ()>) {
        if result.is_err() {
            self.jobs.push_back(Job::AnswerFailed { connection_id: connection_id.to_owned() });
        }
    }

    fn current_carrier(&self) -> Carrier {
        match (&self.direct, self.current_direct) {
            (Some(direct), true) => Carrier::Direct(direct.connection_id.clone()),
            _ => Carrier::Relay,
        }
    }

    fn live(&self, connection_id: &str) -> bool {
        !self.closed && self.direct.as_ref().is_some_and(|direct| direct.connection_id == connection_id)
    }

    fn carrier_usable(&self, carrier: &Carrier) -> bool {
        match carrier {
            Carrier::Relay => true,
            Carrier::Direct(connection) => self.direct.as_ref().is_some_and(|direct| &direct.connection_id == connection && direct.peer),
        }
    }

    fn lane_of(&self, carrier: &Carrier) -> ControlLane {
        match carrier {
            Carrier::Relay => ControlLane::Relay,
            Carrier::Direct(_) => self.direct.as_ref().map_or(ControlLane::Relay, |direct| direct.lane.clone()),
        }
    }

    fn retire_lane(&mut self, lane: &ControlLane) {
        // Never registered when the peer failed before its lane was.
        let _ = self.channel.retire_control_lane(lane);
    }

    fn buffered_of(&mut self, carrier: &Carrier) -> usize {
        match carrier {
            Carrier::Relay => self.relay_in_flight,
            Carrier::Direct(connection) if self.carrier_usable(carrier) => self.host.peer_buffered(connection),
            Carrier::Direct(_) => 0,
        }
    }

    /// What bulk sealed now waits behind on `carrier`: [`buffered_of`](Self::buffered_of) of the relay, the app channel's
    /// share of a direct peer's, which its drain signal counts.
    fn bulk_buffered_of(&mut self, carrier: &Carrier) -> usize {
        match carrier {
            Carrier::Direct(connection) if self.carrier_usable(carrier) => self.host.peer_app_buffered(connection),
            _ => self.buffered_of(carrier),
        }
    }

    fn monitor_of(&mut self, key: &str) -> Option<&mut PathMonitor> {
        if key == RELAY_ID {
            return Some(&mut self.relay_monitor);
        }
        self.direct.as_mut().filter(|direct| direct.id() == key).map(|direct| &mut direct.monitor)
    }

    fn current_monitor(&mut self) -> &mut PathMonitor {
        if self.current_direct
            && let Some(direct) = self.direct.as_mut()
        {
            return &mut direct.monitor;
        }
        &mut self.relay_monitor
    }

    fn note_outstanding(&mut self, at: u64) {
        let outstanding = self.sender.stats().outstanding_bytes;
        self.current_monitor().outstanding(outstanding, at);
    }

    fn wake(&mut self) {
        if self.woken || self.closed {
            return;
        }
        self.woken = true;
        self.jobs.push_back(Job::Wake);
    }

    fn write_relay(&mut self, channel: PeerChannel, message: Vec<u8>, meter: Option<u64>) {
        let bytes = message.len();
        self.relay_in_flight += bytes;
        self.bytes_sent += bytes as u64;
        // A failed write means the relay leg is gone; the registry ends every session on it.
        match self.host.relay_send(channel, &message) {
            Settle::Now(ok) => self.jobs.push_back(Job::RelayDone { bytes, ok, meter }),
            Settle::Later => self.relay_pending[channel as usize].push_back((bytes, meter)),
        }
    }

    /// False: the direct peer refused it (nothing queued).
    fn write(&mut self, carrier: &Carrier, channel: PeerChannel, message: Vec<u8>, meter: Option<u64>) -> bool {
        match carrier {
            Carrier::Relay => {
                self.write_relay(channel, message, meter);
                true
            }
            Carrier::Direct(connection) => {
                let Some(direct) = self.direct.as_ref().filter(|direct| &direct.connection_id == connection && direct.peer) else { return false };
                let (relayed, generation) = (direct.relayed, direct.generation);
                if !self.host.peer_send(connection, channel, &message) {
                    return false;
                }
                self.bytes_sent += message.len() as u64;
                self.direct_bytes_sent += message.len() as u64;
                if channel == PeerChannel::App && !self.direct_carried {
                    self.direct_carried = true;
                    let line = format!("{} carrying path={} generation={generation}", self.label, if relayed { "turn" } else { "direct" });
                    self.host.log(&line);
                }
                true
            }
        }
    }

    /// Hands every due record to the current carrier, within its room. On a direct carrier app
    /// records take at most HIGH − CONTROL_RESERVE of the connection's aggregate load, so control
    /// boxes always find room; a record that does not fit whole waits for a drain.
    fn flush_carrier(&mut self) {
        if self.closed || self.offer_first || self.relay_parked {
            return;
        }
        let at = self.host.now();
        let carrier = self.current_carrier();
        let key = carrier.id();
        let limit = if carrier == Carrier::Relay { BUFFER_HIGH_BYTES } else { BUFFER_HIGH_BYTES - CONTROL_RESERVE_BYTES };
        let mut budget = limit as f64 - self.buffered_of(&carrier) as f64;
        if carrier == Carrier::Relay && self.direct.as_ref().is_some_and(|direct| !direct.open && !direct.gathered) {
            budget = budget.min(SIGNALING_WINDOW_BYTES as f64 - self.sender.unacked_on(RELAY_ID) as f64);
        }
        for record in self.sender.due(at, budget) {
            let Ok(messages) = encode_record(&record.box_bytes) else { break };
            if carrier != Carrier::Relay {
                let bytes: usize = messages.iter().map(Vec::len).sum();
                if self.buffered_of(&carrier) + bytes > limit {
                    break;
                }
            }
            let mut sent = true;
            let meter = self.relay_writers.get(&record.sequence).copied();
            for message in messages {
                if !self.write(&carrier, PeerChannel::App, message, meter) {
                    sent = false;
                    break;
                }
            }
            if !sent {
                break;
            }
            self.sender.mark_sent(record.sequence, &key, at);
        }
    }

    fn send_control(&mut self, message: &Value, carrier: &Carrier) {
        let parked = *carrier == Carrier::Relay && self.relay_parked;
        if self.closed || parked || (*carrier != Carrier::Relay && !self.carrier_present(carrier)) {
            return;
        }
        let lane = self.lane_of(carrier);
        let result = self.channel.seal_control(message, &lane);
        self.jobs.push_back(Job::ControlSealed { carrier: carrier.clone(), result });
    }

    fn carrier_present(&self, carrier: &Carrier) -> bool {
        match carrier {
            Carrier::Relay => true,
            Carrier::Direct(connection) => self.direct.as_ref().is_some_and(|direct| &direct.connection_id == connection),
        }
    }

    fn flush_ack(&mut self, at: u64) {
        if self.closed {
            return;
        }
        let Some(due) = self.receiver.ack_due(at) else { return };
        self.receiver.ack_sent(due.through);
        let message = parse_text(&ack_json(due.through, &due.ranges));
        let carrier = self.current_carrier();
        self.send_control(&message, &carrier);
    }

    fn clear_pings(&mut self, key: &str) {
        self.pings.retain(|_, entry| entry.0 != key);
    }

    /// Every ping carries `sent`, so the receiver can find a lost final record.
    fn ping(&mut self, carrier: &Carrier, at: u64) {
        let key = carrier.id();
        let Some(idle) = self.monitor_of(&key).map(|monitor| monitor.idle_timeout_ms()) else { return };
        let horizon = at as f64 - idle;
        self.pings.retain(|_, entry| !(entry.0 == key && (entry.1 as f64) < horizon));
        self.ping_id = if self.ping_id >= 9_007_199_254_740_991 { 1 } else { self.ping_id + 1 };
        self.pings.insert(self.ping_id, (key.clone(), at));
        self.last_ping_at.insert(key.clone(), at);
        let buffered = self.buffered_of(carrier);
        let sent = self.sender.probe_through(&key, buffered);
        let message = parse_text(&ping_json(self.ping_id, Some(sent)));
        self.send_control(&message, carrier);
    }

    /// The live attempt reached a step now.
    fn reached(&mut self, step: impl FnOnce(&mut Steps) -> &mut Option<u64>) {
        let at = self.host.now();
        if let Some(direct) = self.direct.as_mut() {
            step(&mut direct.steps).get_or_insert(at.saturating_sub(direct.started_at));
        }
    }

    /// ICE selected a pair and DTLS completed on it.
    pub fn peer_connected(&mut self, connection_id: &str) {
        if self.live(connection_id) {
            self.reached(|steps| &mut steps.connected);
        }
    }

    fn promote(&mut self, at: u64) {
        self.reached(|steps| &mut steps.promoted);
        let Some(direct) = self.direct.as_ref() else { return };
        let lane = direct.lane.clone();
        let _ = self.channel.activate_control_lane(&lane);
        let Some(direct) = self.direct.as_mut() else { return };
        self.current_direct = true;
        // RFC 9000 §9.4: a new path starts from fresh RTT and progress state.
        direct.monitor.reset(at);
        let (relayed, generation, key) = (direct.relayed, direct.generation, direct.id());
        self.clear_pings(&key);
        self.reason = Some(PathReason::ChannelOpen);
        let line = format!("{} path={} reason=channel-open generation={generation}", self.label, if relayed { "turn" } else { "direct" });
        self.host.log(&line);
        // What the relay still holds unacknowledged goes again on the direct path; its relay copies arrive as duplicates the
        // receiver drops. A TURN path runs through the same host as the relay: a copy there buys nothing.
        if !relayed {
            self.sender.carrier_failed(RELAY_ID, at, 0.0);
        }
        self.receiver.carrier_changed(at);
        self.flush_ack(at);
        self.wake();
    }

    fn demote(&mut self, connection_id: &str, at: u64, why: PathReason, detail: Option<&str>) {
        if !(self.current_direct && self.direct.as_ref().is_some_and(|direct| direct.connection_id == connection_id)) {
            return;
        }
        self.current_direct = false;
        let key = format!("direct:{connection_id}");
        // Held for one PTO of the surviving carrier, or until the resume ack.
        let hold = self.relay_monitor.pto_ms();
        self.sender.carrier_failed(&key, at, hold);
        self.relay_monitor.reset(at);
        self.clear_pings(RELAY_ID);
        self.reason = Some(why);
        let tail = detail_field(detail);
        let line = format!("{} path=relay reason={}{tail}", self.label, why.wire_name());
        self.host.log(&line);
        self.receiver.carrier_changed(at);
        self.flush_ack(at);
        self.note_outstanding(at);
        self.wake();
    }

    /// The phone's relay leg ended and the session is kept for its return: the direct carrier (the phone dropped its own) is
    /// closed, what the relay held unacknowledged stays retained, and nothing is sealed, written or timed until
    /// [`Self::relay_attached`] but a large message assembling, which ends the session on its own clock ([`Self::tick`]). A
    /// message handed over meanwhile waits unsealed, so nothing joins the records a resume must replay. Nothing waiting or handed
    /// over while kept is dropped, and nothing at all until the phone acknowledged the last record of those
    /// ([`Self::drops_forbidden`]): that phone resyncs nothing, so a message it is never sent would be a hole it cannot see.
    pub fn relay_detached(&mut self) {
        if self.closed || self.relay_parked {
            return;
        }
        self.relay_parked = true;
        self.suspended = true;
        for item in &mut self.queue {
            item.droppable = false;
            item.kept = true;
        }
        if let Some(connection) = self.direct.as_ref().map(|direct| direct.connection_id.clone()) {
            self.close_direct(&connection, CloseReason::Suspended, false, Some(PathReason::Suspended), None);
        }
        let line = format!("{} relay=parked", self.label);
        self.host.log(&line);
    }

    /// A new relay leg of the same phone carries the kept session: as at any carrier change, the receiver sends its resume point at
    /// once and what is unacknowledged goes again from the phone's resume ack (or one relay PTO); the timers count from now (but a
    /// large message assembling keeps its own clock), and a direct path is negotiated again. Its offer goes ahead of the records kept
    /// meanwhile ([`Self::offer_first`]): behind them it would wait the longer, the longer the phone was away.
    pub fn relay_attached(&mut self) {
        if self.closed || !self.relay_parked {
            return;
        }
        self.relay_parked = false;
        self.suspended = false;
        let at = self.host.now();
        let hold = self.relay_monitor.pto_ms();
        self.sender.carrier_failed(RELAY_ID, at, hold);
        self.sender.restart_progress(at);
        self.relay_monitor.reset(at);
        self.clear_pings(RELAY_ID);
        self.last_ping_at.remove(RELAY_ID);
        self.direct_failures = 0;
        self.next_attempt_at = at;
        self.offer_first = self.host.peer_host_attached() && self.host.ice_in_hand();
        self.resuming = self.offer_first;
        let line = format!("{} path=relay reason=resumed", self.label);
        self.host.log(&line);
        self.receiver.carrier_changed(at);
        self.flush_ack(at);
        self.note_outstanding(at);
        self.maybe_start_peer(at);
        self.wake();
    }

    /// Whether the session is kept without a relay leg.
    pub fn relay_parked(&self) -> bool {
        self.relay_parked
    }

    /// When [`Self::tick`] next has something to do, as the session stands now. A kept session has nothing to time but a large
    /// message assembling, and none can begin without a carrier.
    pub fn timer(&mut self) -> Timer {
        if self.closed {
            return Timer::Never;
        }
        if self.assembler.assembling() {
            return Timer::Often;
        }
        if self.relay_parked {
            return Timer::Never;
        }
        // An ack, a repair, a probe, a re-send after a carrier change, a stall while records are outstanding.
        if self.receiver.timing() || self.sender.stats().retained_records > 0 || !self.queue.is_empty() || self.held.is_some() || self.offer_first {
            return Timer::Often;
        }
        let ping_due = |carrier: &str| self.last_ping_at.get(carrier).map(|last| last + PING_MS);
        let Some(mut due) = ping_due(RELAY_ID) else { return Timer::Often };
        match &self.direct {
            Some(direct) if direct.open => {
                let Some(ping) = ping_due(&direct.id()) else { return Timer::Often };
                due = due.min(ping).min(direct.monitor.silent_at());
            }
            Some(direct) => due = due.min(direct.started_at + NEGOTIATION_TIMEOUT_MS),
            None if !self.direct_unfit && !self.suspended && self.host.peer_host_attached() => due = due.min(self.next_attempt_at),
            None => {}
        }
        if due <= self.host.now() { Timer::Often } else { Timer::At(due) }
    }

    fn signal_ref(&self, direct: &Direct) -> SignalRef {
        SignalRef { session_id: self.session_id.clone(), connection_id: direct.connection_id.clone(), generation: direct.generation }
    }

    fn signal_value(&self, direct: &Direct, tail: Value) -> Value {
        let at = self.signal_ref(direct);
        let mut out = json!({ "v": 1, "sessionId": at.session_id, "connectionId": at.connection_id, "generation": at.generation });
        if let (Some(out), Value::Object(tail)) = (out.as_object_mut(), tail) {
            out.extend(tail);
        }
        out
    }

    /// Drops the direct carrier: demotes it first when it carried traffic.
    fn close_direct(&mut self, connection_id: &str, close_reason: CloseReason, signal: bool, why: Option<PathReason>, detail: Option<&str>) {
        if let Some(ended) = self.end_direct(connection_id, close_reason, signal, why, detail) {
            self.log_ended(ended);
        }
    }

    /// The attempt's `direct-closed` line, once its next attempt's deadline is final.
    fn log_ended(&mut self, ended: EndedAttempt) {
        let line = format!("{} failures={} next-attempt-ms={}", ended.summary, self.direct_failures, self.next_attempt_at.saturating_sub(ended.at));
        self.host.log(&line);
    }

    /// [`Self::close_direct`] without its line, which the caller writes with [`Self::log_ended`].
    fn end_direct(
        &mut self,
        connection_id: &str,
        close_reason: CloseReason,
        signal: bool,
        why: Option<PathReason>,
        detail: Option<&str>,
    ) -> Option<EndedAttempt> {
        if !self.live(connection_id) {
            return None;
        }
        let at = self.host.now();
        let why = why.unwrap_or_else(|| path_reason_of(close_reason));
        if self.current_direct {
            self.demote(connection_id, at, why, detail);
        } else {
            self.reason = Some(why);
        }
        let state = self.direct.take()?;
        // A path that opened has worked: the next attempt waits one window again.
        self.direct_failures = if state.open { 0 } else { self.direct_failures.saturating_add(1) };
        // A new attempt runs in parallel to the relay, at most one per negotiation window, and a
        // path that keeps failing is tried less and less often. Only a restart the client asks
        // for shortens this deadline, and never below one window.
        self.next_attempt_at = at.max(state.started_at + retry_window(self.direct_failures));
        let tail = detail_field(detail);
        let summary = format!(
            "{} direct-closed reason={}{tail} generation={} opened={} local={} remote={} shared-nat={} local-relay={} selected-at-open={} steps-ms={} {} srtt-ms={} pair-rtt-ms={}",
            self.label,
            close_reason.wire_name(),
            state.generation,
            state.open,
            state.local,
            state.remote,
            shared_nat(&state.local, &state.remote),
            state.local_relay,
            state.selected_at_open.as_deref().unwrap_or("none"),
            state.steps,
            SctpStats::field(state.sctp.as_ref()),
            rtt_field(state.monitor.measured_rtt_ms()),
            rtt_field(state.pair_rtt_ms)
        );
        if let Some(offer) = self.last_offer.as_mut().filter(|offer| offer.connection_id == state.connection_id) {
            offer.closed_at = Some(at);
        }
        self.clear_pings(&state.id());
        self.last_ping_at.remove(&state.id());
        self.retire_lane(&state.lane);
        if state.peer {
            self.host.peer_close(&state.connection_id, close_reason);
        }
        if signal {
            let message = self.signal_value(&state, json!({ "t": "close", "reason": close_reason.wire_name() }));
            self.send_control(&message, &Carrier::Relay);
        }
        if self.offer_first {
            self.release_records();
        }
        Some(EndedAttempt { summary, at })
    }

    /// A local ICE candidate (`None`: gathering complete), signaled as is. `relay_protocol` is how a relay candidate's
    /// TURN server is reached; it is counted for the close line and never signaled.
    pub fn peer_candidate_event(&mut self, connection_id: &str, candidate: Option<Candidate>, relay_protocol: Option<RelayProtocol>) {
        if !self.live(connection_id) {
            return;
        }
        if let Some(direct) = self.direct.as_mut() {
            direct.local.add(&candidate);
            direct.local_relay.add(relay_protocol);
            direct.gathered |= candidate.is_none();
        }
        if let Some(direct) = self.direct.as_ref() {
            let message = self.signal_value(direct, json!({ "t": "candidate", "candidate": candidate_json(&candidate) }));
            self.send_control(&message, &Carrier::Relay);
        }
        if candidate.is_none() {
            self.wake();
        }
    }

    /// Both channels are open and the certificate matched the answer's fingerprints.
    /// `max_message_size` is the negotiated SCTP maximum (infinite when unlimited); `pair` the selected candidate pair
    /// (`None`: the stats named none, and the path counts as not relayed).
    pub fn peer_open(&mut self, connection_id: &str, max_message_size: Option<f64>, pair: Option<CandidatePair>) {
        if !self.live(connection_id) || self.direct.as_ref().is_some_and(|direct| direct.open) {
            return;
        }
        let relayed = pair.is_some_and(|pair| pair.path() == CandidatePath::Relay);
        if !carrier_fits(max_message_size) {
            self.direct_unfit = true;
            let detail = js_number(max_message_size);
            self.close_direct(connection_id, CloseReason::ChannelFailed, true, Some(PathReason::MessageSize), Some(&detail));
            return;
        }
        let at = self.host.now();
        self.reached(|steps| &mut steps.open);
        if let Some(direct) = self.direct.as_mut() {
            direct.open = true;
            direct.relayed = relayed;
            // The peer's end as this side's stack classed it: a `prflx` one was learned from the peer's own check.
            let remote = pair.as_ref().map_or("unknown", |pair| candidate_type_name(pair.remote_type));
            direct.selected_at_open = Some(format!("{} remote-at-open={remote}", selected_at_open(pair.as_ref())));
            direct.pair_rtt_ms = pair.as_ref().and_then(|pair| pair.current_round_trip_time_ms);
        }
        if relayed {
            self.turn_allocations += 1;
            let generation = self.direct.as_ref().map_or(0, |direct| direct.generation);
            let line = format!("{} turn-allocations={} path=turn generation={generation}", self.label, self.turn_allocations);
            self.host.log(&line);
        }
        // Path validation (RFC 9000 §8.2): one ping/pong round trip on it since it became healthy;
        // promotion follows the matched pong.
        let key = format!("direct:{connection_id}");
        if let Some(direct) = self.direct.as_mut() {
            direct.monitor.reset(at);
        }
        self.clear_pings(&key);
        self.ping(&Carrier::Direct(connection_id.to_owned()), at);
    }

    /// ICE moved the open path between a relayed pair and a direct one. The connection, its channels and what they carry stay as
    /// they are, so nothing goes again; from here the path is named for what it runs over.
    pub fn peer_moved(&mut self, connection_id: &str, pair: CandidatePair) {
        let relayed = pair.path() == CandidatePath::Relay;
        if !self.live(connection_id) || self.direct.as_ref().is_none_or(|direct| !direct.open || direct.relayed == relayed) {
            return;
        }
        let at = self.host.now();
        let Some(direct) = self.direct.as_mut() else { return };
        direct.relayed = relayed;
        direct.pair_rtt_ms = pair.current_round_trip_time_ms;
        let after = at.saturating_sub(direct.started_at);
        if !relayed {
            direct.steps.left_turn.get_or_insert(after);
        }
        let generation = direct.generation;
        let line = format!(
            "{} path={} reason=pair-moved generation={generation} remote={} after-ms={after}",
            self.label,
            if relayed { "turn" } else { "direct" },
            candidate_type_name(pair.remote_type)
        );
        self.host.log(&line);
    }

    /// The selected pair's latest round trip, for the close line; `None` (no check answered yet) keeps the last one.
    pub fn peer_pair_rtt(&mut self, connection_id: &str, rtt_ms: Option<f64>) {
        if self.live(connection_id)
            && let Some(direct) = self.direct.as_mut()
            && rtt_ms.is_some()
        {
            direct.pair_rtt_ms = rtt_ms;
        }
    }

    /// The SCTP association's counters, for the close lines; `None` (no association yet) keeps the last ones.
    pub fn peer_sctp_stats(&mut self, connection_id: &str, sctp: Option<SctpStats>) {
        if self.live(connection_id)
            && let Some(direct) = self.direct.as_mut()
            && sctp.is_some()
        {
            direct.sctp = sctp;
        }
    }

    /// What bulk may now leave queued on the connection, from the drain the carrier measured (its `Window` report).
    pub fn peer_window(&mut self, connection_id: &str, bulk_bound: usize) {
        if self.live(connection_id)
            && let Some(direct) = self.direct.as_mut()
        {
            direct.bulk_bound = Some(bulk_bound);
            // A bound that rose may admit what waits.
            self.wake();
        }
    }

    pub fn peer_message(&mut self, connection_id: &str, message: &[u8]) {
        if self.live(connection_id) {
            self.receive(&format!("direct:{connection_id}"), message);
        }
    }

    pub fn peer_drain(&mut self, connection_id: &str) {
        if self.live(connection_id) {
            self.wake();
        }
    }

    /// The peer is gone: the channel closed or failed, ICE failed, DTLS or the fingerprint check
    /// failed, or the host is unavailable. Never fired after the coordinator closed it.
    pub fn peer_closed(&mut self, connection_id: &str, reason: CloseReason) {
        self.peer_failed(connection_id, reason, None);
    }

    /// [`Self::peer_closed`] with what the peer said of its failure, for the close line.
    pub fn peer_failed(&mut self, connection_id: &str, reason: CloseReason, detail: Option<&str>) {
        if self.live(connection_id) {
            self.close_direct(connection_id, reason, true, None, detail);
        }
    }

    fn start_peer(&mut self, at: u64) {
        if !self.host.peer_host_attached() {
            return;
        }
        self.generation += 1;
        let connection_id = self.host.mint_connection_id();
        let Ok(lane) = ControlLane::direct(self.generation, &connection_id) else {
            self.direct = None;
            return;
        };
        self.direct = Some(Direct {
            connection_id: connection_id.clone(),
            lane,
            generation: self.generation,
            peer: false,
            monitor: PathMonitor::new(at),
            started_at: at,
            open: false,
            relayed: false,
            ice_servers: Vec::new(),
            local: Tally::default(),
            remote: Tally::default(),
            gathered: false,
            local_relay: RelayTally::default(),
            selected_at_open: None,
            pair_rtt_ms: None,
            sctp: None,
            bulk_bound: None,
            steps: Steps::default(),
        });
        self.attempt_started_at = at;
        match self.host.resolve_ice(&connection_id) {
            Settle::Now(result) => self.jobs.push_back(Job::IceResolved { connection_id, result }),
            // The set left the hand since the open (expired, or the machine slept): records do not wait on the network.
            Settle::Later if self.offer_first => self.release_records(),
            Settle::Later => {}
        }
    }

    fn on_ice(&mut self, connection_id: &str, result: Result<Value, ()>) {
        let ice_servers = result.ok().and_then(|value| parse_ice_servers(&value).ok()).unwrap_or_default();
        if !self.live(connection_id) {
            return;
        }
        let init = PeerInit { session_id: self.session_id.clone(), connection_id: connection_id.to_owned(), ice_servers };
        if self.host.peer_create(&init).is_err() {
            // No peer host right now: the session stays on the relay and tries again once per
            // negotiation window, so an app that attaches later serves the next offer.
            self.close_direct(connection_id, CloseReason::PeerHostUnavailable, false, None, None);
            return;
        }
        if let Some(direct) = self.direct.as_mut() {
            direct.peer = true;
            direct.ice_servers = init.ice_servers;
        }
        if let Settle::Now(result) = self.host.peer_offer(connection_id) {
            self.jobs.push_back(Job::OfferReady { connection_id: connection_id.to_owned(), result });
        }
    }

    fn on_offer(&mut self, connection_id: &str, result: Result<LocalOffer, ()>) {
        let Ok(local) = result else {
            self.close_direct(connection_id, CloseReason::ChannelFailed, false, None, None);
            return;
        };
        if !self.live(connection_id) {
            return;
        }
        let Some(direct) = self.direct.as_ref() else { return };
        let ice_servers = direct.ice_servers.clone();
        // What the client will parse, held to one control box before sealing.
        let candidate = self.signal_value(
            direct,
            json!({
                "t": "offer",
                "sdp": local.sdp,
                "fingerprints": local.fingerprints.iter().map(Fingerprint::to_json).collect::<Vec<_>>(),
                "iceServers": ice_servers_json(&ice_servers),
            }),
        );
        let offer: Signal = match parse_signal(&candidate, Role::Desktop) {
            Ok(offer) => offer,
            Err(_) => {
                self.close_direct(connection_id, CloseReason::ProtocolError, false, Some(PathReason::MessageSize), None);
                return;
            }
        };
        // The new connection's lane, pending until promotion (epoch = this offer's generation);
        // nothing at or below it can come back.
        let lane = direct.lane.clone();
        let generation = direct.generation;
        if self.channel.register_control_lane(&lane).is_err() {
            self.close_direct(connection_id, CloseReason::ChannelFailed, false, None, None);
            return;
        }
        // Only one direct carrier at a time: the previous offer is closed here.
        self.previous_offer = self.last_offer.take();
        self.last_offer = Some(OfferRef { connection_id: connection_id.to_owned(), generation, closed_at: None });
        self.send_control(&offer.to_json(), &Carrier::Relay);
        self.reached(|steps| &mut steps.offer);
        if self.offer_first && !self.resuming {
            self.jobs.push_back(Job::OfferOut);
        }
    }

    fn maybe_start_peer(&mut self, at: u64) {
        if self.direct.is_none() && self.host.peer_host_attached() && !self.direct_unfit && !self.suspended && at >= self.next_attempt_at {
            self.start_peer(at);
        }
        if self.offer_first && self.direct.is_none() {
            self.release_records();
        }
    }

    fn names_offer(offer: &Option<OfferRef>, connection_id: &str, generation: u64) -> bool {
        offer.as_ref().is_some_and(|offer| offer.connection_id == connection_id && offer.generation == generation)
    }

    /// Which retained offer a client close names: the newest offer (live or closed), or the one
    /// before it while its close is younger than one negotiation window. Returns 1 for the newest,
    /// 2 for the previous, 0 for none.
    fn retained_offer(&mut self, connection_id: &str, generation: u64, at: u64) -> u8 {
        if self.previous_offer.as_ref().is_some_and(|previous| previous.closed_at.is_some_and(|closed| at.saturating_sub(closed) >= NEGOTIATION_TIMEOUT_MS)) {
            self.previous_offer = None;
        }
        if Self::names_offer(&self.last_offer, connection_id, generation) {
            1
        } else if Self::names_offer(&self.previous_offer, connection_id, generation) {
            2
        } else {
            0
        }
    }

    fn handle_signal(&mut self, signal: Signal) {
        if signal.at().session_id != self.session_id {
            return;
        }
        let at_ref = signal.at().clone();
        let matches = self.direct.as_ref().is_some_and(|direct| direct.connection_id == at_ref.connection_id && direct.generation == at_ref.generation);
        match signal {
            Signal::Answer { sdp, fingerprints, .. } => {
                if matches {
                    self.reached(|steps| &mut steps.answer);
                }
                if matches && self.direct.as_ref().is_some_and(|direct| direct.peer) {
                    match self.host.peer_answer(&at_ref.connection_id, &sdp, &fingerprints) {
                        Settle::Now(Err(())) => self.jobs.push_back(Job::AnswerFailed { connection_id: at_ref.connection_id.clone() }),
                        Settle::Now(Ok(())) | Settle::Later => {}
                    }
                }
            }
            Signal::Candidate { candidate, .. } => {
                if matches && let Some(direct) = self.direct.as_mut() {
                    direct.remote.add(&candidate);
                }
                if matches && candidate.is_some() {
                    self.reached(|steps| &mut steps.candidate);
                }
                if matches && self.direct.as_ref().is_some_and(|direct| direct.peer) {
                    let _ = self.host.peer_candidate(&at_ref.connection_id, &candidate);
                }
            }
            Signal::Close { reason, .. } => {
                let at = self.host.now();
                let named = self.retained_offer(&at_ref.connection_id, at_ref.generation, at);
                if reason == CloseReason::Suspended && named != 0 {
                    self.host.suspended();
                }
                if reason == CloseReason::Restart {
                    if named != 1 {
                        return;
                    }
                    self.suspended = false;
                    let ended = if matches {
                        self.end_direct(&at_ref.connection_id, CloseReason::Superseded, false, Some(PathReason::ChannelFailed), Some("restart"))
                    } else {
                        None
                    };
                    // The client's network may have changed: failures before it say nothing of
                    // the path now.
                    self.direct_failures = 0;
                    self.next_attempt_at = self.next_attempt_at.min(self.attempt_started_at + NEGOTIATION_TIMEOUT_MS);
                    if let Some(ended) = ended {
                        self.log_ended(ended);
                    }
                    self.maybe_start_peer(at);
                    return;
                }
                if !matches {
                    return;
                }
                if reason == CloseReason::Suspended {
                    self.suspended = true;
                }
                self.close_direct(&at_ref.connection_id, reason, false, None, None);
            }
            Signal::Offer { .. } => {}
        }
    }

    fn match_pong(&mut self, key: &str, id: u64, at: u64) {
        // Only a pong for a locally timed ping still outstanding on THIS carrier, consumed once.
        let Some(entry) = self.pings.get(&id).cloned() else { return };
        if entry.0 != key {
            return;
        }
        self.pings.remove(&id);
        if key == self.current_carrier().id() {
            let latest = at as f64 - entry.1 as f64;
            if let Some(monitor) = self.monitor_of(key) {
                monitor.rtt_sample(latest);
            }
        }
        let promotable = self.direct.as_ref().is_some_and(|direct| direct.id() == key && direct.open) && !self.current_direct;
        if promotable {
            self.promote(at);
        }
    }

    fn handle_opened(&mut self, key: &str, opened: ControlOpen) {
        if self.closed {
            return;
        }
        let ControlOpen::Fresh { sequence, value } = opened else { return };
        let Ok(value) = serde_json::from_slice::<Value>(&value) else {
            self.forged += 1;
            return;
        };
        let control = match read_control(&value, sequence, false).map_err(|_| ()).and_then(|control| match control {
            Some(Control::Signal(raw)) => parse_signal(&raw, Role::Client).map(|signal| Some(ReadControl::Signal(signal))).map_err(|_| ()),
            Some(Control::Ack(ack)) => Ok(Some(ReadControl::Ack(ack))),
            Some(Control::Repair(repair)) => Ok(Some(ReadControl::Repair(repair))),
            Some(Control::Ping(ping)) => Ok(Some(ReadControl::Ping(ping))),
            None => Ok(None),
        }) {
            Ok(control) => control,
            Err(()) => {
                if is_control_tag(&value) {
                    self.fail(EndReason::ProtocolError);
                } else if let Some(connection) = self.direct.as_ref().map(|direct| direct.connection_id.clone()) {
                    self.close_direct(&connection, CloseReason::ProtocolError, true, None, None);
                }
                return;
            }
        };
        let Some(control) = control else { return };
        let at = self.host.now();
        if let Some(monitor) = self.monitor_of(key) {
            monitor.inbound(at);
        }
        self.host.authenticated();
        match control {
            ReadControl::Ack(ack) => self.handle_ack(&ack, at),
            ReadControl::Repair(repair) => {
                if self.sender.repair(&repair) > 0 {
                    self.wake();
                }
            }
            ReadControl::Ping(ping) => self.handle_ping(key, ping.message().clone(), at),
            ReadControl::Signal(signal) => {
                if key == RELAY_ID {
                    self.handle_signal(signal);
                }
            }
        }
    }

    fn handle_ack(&mut self, ack: &super::control::Authenticated<super::control::Ack>, at: u64) {
        let Ok(released) = self.sender.acknowledge(ack, at) else {
            self.fail(EndReason::ProtocolError);
            return;
        };
        if released > 0 {
            self.current_monitor().ack_advanced(at);
            let through = self.sender.stats().acked_through;
            self.call_ids.retain(|sequence, _| *sequence > through);
            self.relay_writers.retain(|sequence, _| *sequence > through);
            let Self { awaited, host, .. } = self;
            awaited.retain(|(sequence, ticket)| {
                let waits = *sequence > through;
                if !waits {
                    host.send_settled(*ticket, Ok(Some(0)));
                }
                waits
            });
        }
        self.note_outstanding(at);
        self.wake();
    }

    fn handle_ping(&mut self, key: &str, message: super::control::Ping, at: u64) {
        if message.pong {
            self.match_pong(key, message.id, at);
            return;
        }
        let carrier = if key == RELAY_ID {
            Some(Carrier::Relay)
        } else {
            self.direct.as_ref().filter(|direct| direct.id() == key).map(|direct| Carrier::Direct(direct.connection_id.clone()))
        };
        if let Some(carrier) = carrier {
            let pong = parse_text(&pong_json(message.id));
            self.send_control(&pong, &carrier);
        }
        if let Some(sent) = message.sent {
            self.receiver.probe(sent, at);
        }
    }

    fn open_control(&mut self, key: &str, box_bytes: &[u8]) {
        // An honest client has far fewer control boxes in flight than records; a flood beyond the
        // reorder span is dropped (acks are cumulative, pings repeat, repairs are re-requested).
        let lane =
            if key == RELAY_ID { Some(ControlLane::Relay) } else { self.direct.as_ref().filter(|direct| direct.id() == key).map(|direct| direct.lane.clone()) };
        let Some(lane) = lane.filter(|_| self.pending_opens < MAX_RECORDS_IN_FLIGHT) else {
            self.forged += 1;
            return;
        };
        self.pending_opens += 1;
        let result = self.channel.open_control(box_bytes, &lane);
        self.jobs.push_back(Job::ControlOpened { key: key.to_owned(), result });
    }

    /// Offers one opened payload to the assembler and, when whole, to the application. The
    /// result reaches `drain_run` as `Job::Assembled` (Node awaits this).
    fn assemble(&mut self, plaintext: Vec<u8>, record_bytes: usize) {
        if plaintext.first() == Some(&PAGE_TAG)
            && let Some(page) = self.page.as_mut()
        {
            if page.record(&plaintext).is_err() {
                self.fail(EndReason::ProtocolError);
            }
            self.jobs.push_back(Job::Assembled(!self.closed));
            return;
        }
        let now = self.host.now();
        let result = match self.assembler.accept(&plaintext, now) {
            Ok(result) => result,
            Err(_) => {
                self.fail(EndReason::ProtocolError);
                self.jobs.push_back(Job::Assembled(false));
                return;
            }
        };
        let payload = match result {
            Assembly::Wait => {
                self.held = Some(Held { plaintext, bytes: record_bytes });
                self.jobs.push_back(Job::Assembled(false));
                return;
            }
            Assembly::Partial => None,
            Assembly::Complete(payload) => Some(payload),
        };
        self.held = None;
        let Some(payload) = payload else {
            self.jobs.push_back(Job::Assembled(true));
            return;
        };
        // Only a message larger than one record came in pieces: it counts its serialized bytes, and it is never a media message
        // (those fit one record), so it is handed on unparsed.
        let pieced = payload.len() > MAX_RECORD_PLAINTEXT_BYTES;
        let bytes = if pieced { payload.len() } else { record_bytes };
        if !pieced {
            let whole: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
            if self.media.as_mut().is_some_and(|media| media.receive(&whole)) || self.page.as_mut().is_some_and(|page| page.receive(&whole)) {
                self.jobs.push_back(Job::Assembled(!self.closed));
                return;
            }
        }
        // The application answers its own failures; the stream goes on.
        if let Settle::Now(()) = self.host.deliver(&payload, bytes) {
            self.jobs.push_back(Job::Delivered);
        }
    }

    fn drain_inbound(&mut self) {
        if self.draining {
            self.drain_again = true;
            return;
        }
        self.draining = true;
        self.drain_run(DrainInput::Start);
    }

    fn drain_run(&mut self, first: DrainInput) {
        let mut input = first;
        loop {
            match input {
                DrainInput::Start => {
                    self.drain_again = false;
                    input = DrainInput::WhileHead;
                }
                DrainInput::WhileHead => {
                    if self.closed {
                        input = DrainInput::WhileExit;
                        continue;
                    }
                    if let Some(held) = self.held.take() {
                        let Held { plaintext, bytes } = held;
                        self.assemble(plaintext, bytes);
                        return;
                    }
                    let Some((sequence, box_bytes)) = self.receiver.next().map(|(sequence, bytes)| (sequence, bytes.to_vec())) else {
                        input = DrainInput::WhileExit;
                        continue;
                    };
                    let bytes = box_bytes.len();
                    let result = self.channel.decrypt_json(&box_bytes);
                    self.jobs.push_back(Job::Decrypted { sequence, bytes, result });
                    return;
                }
                DrainInput::Decrypted { sequence, bytes, result } => {
                    let plaintext = match result {
                        Err(()) => {
                            if self.closed {
                                self.draining = false;
                                return;
                            }
                            self.receiver.discard(sequence);
                            input = DrainInput::WhileHead;
                            continue;
                        }
                        Ok(plaintext) => plaintext,
                    };
                    if self.closed {
                        self.draining = false;
                        return;
                    }
                    let at = self.host.now();
                    if self.receiver.commit(sequence, at).is_err() {
                        self.draining = false;
                        return;
                    }
                    let key = self.arrived_on.get(&sequence).cloned();
                    self.arrived_on.retain(|seen, _| *seen > sequence);
                    if let Some(key) = key
                        && let Some(monitor) = self.monitor_of(&key)
                    {
                        monitor.inbound(at);
                    }
                    self.host.authenticated();
                    self.assemble(plaintext, bytes);
                    return;
                }
                DrainInput::Assembled(keep_going) => {
                    input = if keep_going { DrainInput::WhileHead } else { DrainInput::WhileExit };
                }
                DrainInput::WhileExit => {
                    if self.drain_again && !self.closed && self.held.is_none() {
                        input = DrainInput::Start;
                        continue;
                    }
                    self.draining = false;
                    let at = self.host.now();
                    self.flush_ack(at);
                    return;
                }
            }
        }
    }

    /// One carrier message as received: `relay`, or `direct:<connectionId>`.
    pub fn receive(&mut self, key: &str, raw: &[u8]) {
        if self.closed || (key != RELAY_ID && self.direct.as_ref().map(Direct::id).as_deref() != Some(key)) {
            return;
        }
        self.bytes_received += raw.len() as u64;
        if key != RELAY_ID {
            self.direct_bytes_received += raw.len() as u64;
        }
        let message = match decode_message(raw) {
            Ok(message) => message,
            Err(_) => {
                // Nothing a conforming client produces; a carrier (the relay) may.
                self.malformed += 1;
                return;
            }
        };
        let record = match message {
            Message::Control { box_bytes } => {
                self.open_control(key, &box_bytes);
                return;
            }
            Message::Record(record) => record,
        };
        let at = self.host.now();
        let result = self.receiver.accept(&record, at);
        if result == AcceptResult::Buffered {
            self.arrived_on.insert(record.sequence(), key.to_owned());
        }
        if result == AcceptResult::Duplicate {
            self.flush_ack(at);
        }
        self.drain_inbound();
    }

    fn pump_outbound(&mut self) {
        if self.pumping {
            return;
        }
        self.pumping = true;
        self.pump_loop();
    }

    /// The loop up to its next await (the seal), or to its end.
    fn pump_loop(&mut self) {
        loop {
            if self.closed || self.relay_parked || self.queue.is_empty() {
                self.pumping = false;
                return;
            }
            let at = match self.overtaking() {
                Some(at) => {
                    let wanted = self.admission_of(at);
                    if self.sender.can_admit(&wanted.admission()) { at } else { 0 }
                }
                None => 0,
            };
            let wanted = self.admission_of(at);
            let admission = wanted.admission();
            if !self.sender.can_admit(&admission) {
                // Dropping happens here, BEFORE sealing, never after.
                let droppable = !self.drops_forbidden() && {
                    let item = &self.queue[0];
                    item.index == 0 && item.sealed.is_empty() && (item.droppable || item.stream.is_some())
                };
                if droppable {
                    if let Some(item) = self.queue.pop_front() {
                        self.host.send_settled(item.ticket, Ok(None));
                    }
                    continue;
                }
                self.pumping = false;
                return;
            }
            if self.queue[at].gate.is_some() {
                if self.write_gated(&admission) {
                    continue;
                }
                self.pumping = false;
                return;
            }
            let item = &mut self.queue[at];
            let piece = std::mem::take(&mut item.pieces[item.index]);
            self.sealing = Some(item.ticket);
            let result = self.channel.encrypt_binary(&piece);
            self.jobs.push_back(Job::Encrypted(result));
            return;
        }
    }

    /// Where a binary-record session seals next instead of the head, when the head is a message others may overtake: the first
    /// one-record message queued behind it that may not be overtaken itself, unless a large message that keeps its place stands
    /// between them or a write gate holds that message. Those one-record messages keep their order among themselves, and so do
    /// the messages that may be overtaken.
    fn overtaking(&self) -> Option<usize> {
        let head = self.queue.front()?;
        if !head.overtakable {
            return None;
        }
        for (at, item) in self.queue.iter().enumerate().skip(1) {
            if item.pieces.len() == 1 && !item.overtakable {
                return item.gate.is_none().then_some(at);
            }
            if !item.overtakable {
                return None;
            }
        }
        None
    }

    /// How the next record of the message at `at` is admitted: a media record and a record of a message others may overtake
    /// both wait for the carrier's queue.
    fn admission_of(&mut self, at: usize) -> Wanted {
        let item = &self.queue[at];
        let (stream, large) = (item.stream.clone(), item.overtakable);
        let (buffered_amount, bulk_bound) = if stream.is_some() || large {
            let carrier = self.current_carrier();
            (self.bulk_buffered_of(&carrier), self.bulk_bound_of(&carrier))
        } else {
            (0, 0)
        };
        Wanted { stream, large, buffered_amount, bulk_bound }
    }

    /// What bulk may leave in `carrier`'s queue: the relay's low-water mark, or what a direct peer reported from its
    /// congestion window (the low-water mark until it reports).
    fn bulk_bound_of(&self, carrier: &Carrier) -> usize {
        match carrier {
            Carrier::Relay => BUFFER_LOW_BYTES,
            Carrier::Direct(_) => self.direct.as_ref().and_then(|direct| direct.bulk_bound).unwrap_or(BUFFER_LOW_BYTES),
        }
    }

    fn write_gated(&mut self, admission: &Admission<'_>) -> bool {
        let first = self.queue[0].sealed.is_empty();
        let Self { queue, channel, sender, .. } = self;
        let item = &mut queue[0];
        let gate = item.gate.clone().expect("a gated message");
        let (mut fault, mut pushed) = (None, None);
        let allowed = (gate.0)(&mut || {
            if first {
                for piece in &item.pieces {
                    match channel.encrypt_binary(piece) {
                        Ok(box_bytes) => item.sealed.push(box_bytes),
                        Err(error) => {
                            fault = Some(error);
                            return;
                        }
                    }
                }
            }
            let box_bytes = std::mem::take(&mut item.sealed[item.index]);
            let length = box_bytes.len();
            pushed = Some(sender.push(box_bytes, admission).map(|sequence| (sequence, length)));
        });
        match (allowed, fault, pushed) {
            (false, _, _) if first => {
                if let Some(item) = self.queue.pop_front() {
                    self.host.send_settled(item.ticket, Ok(None));
                }
                true
            }
            (false, _, _) => {
                self.fail(EndReason::Revoked);
                false
            }
            (true, Some(SealFault::Oversize), _) if self.queue[0].sealed.is_empty() => {
                if let Some(item) = self.queue.pop_front() {
                    self.host.send_settled(item.ticket, Err(SendError::Range));
                }
                true
            }
            (true, None, Some(Ok((sequence, length)))) => {
                self.entered(0, sequence, length);
                true
            }
            _ => {
                self.fail(EndReason::SealFailed);
                false
            }
        }
    }

    /// Withdraws a send that is still queued (a media message whose authority ended before it was committed): nothing of it was
    /// sealed, so it leaves the queue and settles as dropped (`Ok(None)`), and its ticket is released. Capacity may have returned
    /// and the message been sealed just before this runs: then it is found settled, nothing happens, and a control message (`end`,
    /// `error`) goes out; the guarantee is only that no media bytes are committed after the end. A send already settled is
    /// not found and nothing happens. One that has a record in the stream (or sealed for it) cannot be finished or dropped without a
    /// hole in the sequence: the session ends instead.
    pub fn cancel_send(&mut self, ticket: u64) {
        let Some(at) = self.queue.iter().position(|item| item.ticket == ticket) else { return };
        let item = &self.queue[at];
        if item.index == 0 && item.sealed.is_empty() {
            if let Some(item) = self.queue.remove(at) {
                self.host.send_settled(item.ticket, Ok(None));
            }
        } else {
            self.fail(EndReason::Revoked);
        }
    }

    /// The phone's permission to view ended (an unpair): a live-view message at the head whose first record already entered cannot
    /// be finished, and the phone cannot reassemble half of it, so it is abandoned and the session ends (`revoked`). Its unsent
    /// records were sealed on this session's own channel, which ends with it. The gate is asked, so a call while the write is still
    /// allowed changes nothing.
    pub fn view_revoked(&mut self) {
        let Some(gate) = self.queue.front().filter(|item| !self.closed && !item.sealed.is_empty()).and_then(|item| item.gate.clone()) else {
            return;
        };
        if !(gate.0)(&mut || {}) {
            self.fail(EndReason::Revoked);
        }
    }

    /// The next record of the message at `at` is in the stream as `sequence`.
    fn entered(&mut self, at: usize, sequence: u64, box_len: usize) {
        let Some(item) = self.queue.get_mut(at) else { return };
        if let Some(token) = item.meter {
            self.relay_writers.insert(sequence, token);
        }
        if item.kept {
            self.kept_through = self.kept_through.max(sequence);
        }
        item.wire_bytes += record_wire_bytes(box_len);
        item.index += 1;
        if item.index == item.pieces.len()
            && let Some(item) = self.queue.remove(at)
        {
            if let Some(call_id) = item.call_id {
                self.call_ids.insert(sequence, call_id);
            }
            self.host.send_settled(item.ticket, Ok(Some(item.wire_bytes)));
        }
        let now = self.host.now();
        self.note_outstanding(now);
        self.flush_carrier();
    }

    fn on_encrypted(&mut self, result: Result<Vec<u8>, SealFault>) {
        let sealing = self.sealing.take().and_then(|ticket| self.queue.iter().position(|item| item.ticket == ticket));
        let box_bytes = match result {
            Ok(box_bytes) => box_bytes,
            Err(fault) => {
                if self.closed {
                    self.pumping = false;
                    return;
                }
                // A size refusal runs before the sequence is assigned: nothing was consumed.
                // Anything else broke the stream.
                if fault == SealFault::Oversize
                    && let Some(at) = sealing.filter(|at| self.queue[*at].index == 0)
                {
                    if let Some(item) = self.queue.remove(at) {
                        self.host.send_settled(item.ticket, Err(SendError::Range));
                    }
                    self.pump_loop();
                    return;
                }
                self.pumping = false;
                self.fail(EndReason::SealFailed);
                return;
            }
        };
        if self.closed {
            self.pumping = false;
            return;
        }
        let stream = sealing.and_then(|at| self.queue[at].stream.clone());
        let admission = Admission { stream: stream.as_deref(), ..Admission::default() };
        let length = box_bytes.len();
        let sequence = match self.sender.push(box_bytes, &admission) {
            Ok(sequence) => sequence,
            Err(_) => {
                self.pumping = false;
                self.fail(EndReason::SealFailed);
                return;
            }
        };
        let Some(at) = sealing else {
            self.pumping = false;
            return;
        };
        self.entered(at, sequence, length);
        self.pump_loop();
    }

    /// Seals one application message (its JSON text, byte for byte) and hands it to the stream.
    pub fn send(&mut self, payload: &str, options: SendOptions) -> Sent {
        if self.closed {
            return self.ended_send();
        }
        let prepared = match prepare_send(payload, self.format, self.fragment_id + 1) {
            Ok(prepared) => prepared,
            Err(error) => return Sent::Settled(Err(error)),
        };
        if prepared.records.len() > 1 {
            self.fragment_id += 1;
        }
        self.send_prepared(prepared, options)
    }

    /// [`send`](Self::send) of a message whose records the caller prepared (`prepare_send`, with this session's
    /// [`record_format`](Self::record_format)), so its compression ran outside whatever holds this coordinator.
    pub fn send_prepared(&mut self, prepared: Prepared, options: SendOptions) -> Sent {
        self.queue_prepared(prepared, options, false)
    }

    /// A message of `bytes` is handed over: from now until its records are queued ([`send_handed`](Self::send_handed)) or it is
    /// given up ([`unhand`](Self::unhand)) the session holds it ([`held_bytes`](Self::held_bytes)). Handed over while the session is
    /// kept without a leg, or while its caller has it kept (`parked`: the table's word, which can come before
    /// [`relay_detached`](Self::relay_detached)), it is never dropped.
    pub fn hand_over(&mut self, bytes: usize, parked: bool) -> Handed {
        let kept = parked || self.relay_parked;
        self.transit += bytes;
        self.kept_in_transit += usize::from(kept);
        Handed { bytes, kept }
    }

    /// A message handed over and not queued (its packing failed): the session holds it no more.
    pub fn unhand(&mut self, handed: Handed) {
        self.transit -= handed.bytes;
        self.kept_in_transit -= usize::from(handed.kept);
    }

    /// [`send_prepared`](Self::send_prepared) of the message `handed` over: it leaves the hand-over's count in the step that queues it.
    pub fn send_handed(&mut self, prepared: Prepared, options: SendOptions, handed: Handed) -> Sent {
        let kept = handed.kept;
        self.unhand(handed);
        self.queue_prepared(prepared, options, kept)
    }

    /// Whether a message may be dropped now: not while the session is kept without a leg, nor while a message handed over while it
    /// was kept is unqueued, waiting, or unacknowledged by the phone that took it up.
    fn drops_forbidden(&self) -> bool {
        self.relay_parked || self.kept_in_transit > 0 || self.queue.iter().any(|item| item.kept) || self.sender.stats().acked_through < self.kept_through
    }

    fn queue_prepared(&mut self, prepared: Prepared, options: SendOptions, kept: bool) -> Sent {
        if self.closed {
            return self.ended_send();
        }
        let droppable = options.droppable && !kept && !self.drops_forbidden();
        if droppable && !self.sender.can_admit(&Admission::default()) {
            return Sent::Settled(Ok(None));
        }
        self.next_ticket += 1;
        let ticket = self.next_ticket;
        self.queue.push_back(Outgoing {
            pieces: prepared.records,
            index: 0,
            stream: options.stream,
            droppable,
            kept,
            call_id: prepared.call_id,
            wire_bytes: 0,
            meter: options.meter,
            ticket,
            overtakable: prepared.overtakable && options.gate.is_none(),
            gate: options.gate,
            sealed: Vec::new(),
        });
        self.pump_outbound();
        Sent::Queued(ticket)
    }

    /// A wait for the phone to have acknowledged everything in the stream now, whichever carrier took it: settled once it has, or
    /// with the session's end. What is sent later is not waited for.
    pub fn delivered(&mut self) -> Sent {
        if self.closed {
            return self.ended_send();
        }
        let last = self.sender.next_sequence() - 1;
        if self.sender.stats().acked_through >= last {
            return Sent::Settled(Ok(Some(0)));
        }
        self.next_ticket += 1;
        self.awaited.push((last, self.next_ticket));
        Sent::Queued(self.next_ticket)
    }

    fn ended_send(&self) -> Sent {
        Sent::Settled(Err(SendError::Ended(self.ended.as_ref().map_or(EndReason::SessionEnded, |ended| ended.reason))))
    }

    /// How this session's records carry messages: what [`send_prepared`](Self::send_prepared)'s records are prepared for.
    pub fn record_format(&self) -> RecordFormat {
        self.format
    }

    /// Whether a (non-bulk) record would be admitted now.
    pub fn can_admit(&self) -> bool {
        !self.closed && self.sender.can_admit(&Admission::default())
    }

    /// The media adapter's view: whether a media record of `stream` may be sealed now. Not while the session is kept without a leg,
    /// nor while a message waits in the queue, unless every one waiting is a message the media record may overtake.
    pub fn media_can_admit(&mut self, stream: &str) -> bool {
        if self.closed || self.relay_parked || self.queue.iter().any(|item| !item.overtakable) {
            return false;
        }
        let carrier = self.current_carrier();
        let (buffered_amount, bulk_bound) = (self.bulk_buffered_of(&carrier), self.bulk_bound_of(&carrier));
        self.sender.can_admit(&Admission { stream: Some(stream), buffered_amount, bulk_bound, large: false })
    }

    /// The phone broke the media bound: the session ends as for any other protocol violation.
    pub fn media_protocol_error(&mut self) {
        self.fail(EndReason::ProtocolError);
    }

    pub fn next_sequence(&self) -> u64 {
        self.sender.next_sequence()
    }

    /// The bytes this session holds for its peer: the records retained until acknowledged (as the window counts them), the
    /// messages queued and not yet in the stream, those handed over and not yet queued, the peer's records held out of order, and
    /// what its web page holds. Each message counts in exactly one of these at a time.
    pub fn held_bytes(&self) -> usize {
        let queued: usize = self.queue.iter().map(|item| item.pieces.iter().chain(&item.sealed).map(Vec::len).sum::<usize>()).sum();
        let page = self.page.as_ref().map_or(0, |page| page.held_bytes());
        self.sender.stats().outstanding_bytes + queued + self.transit + self.receiver.stats().buffered_bytes + page
    }

    /// The head of this session's log lines.
    pub fn label(&self) -> &str {
        &self.label
    }

    fn check_direct_health(&mut self, at: u64) {
        let Some((connection, started_at, open)) = self.direct.as_ref().map(|direct| (direct.connection_id.clone(), direct.started_at, direct.open)) else {
            return;
        };
        if !open {
            if at - started_at >= NEGOTIATION_TIMEOUT_MS {
                self.close_direct(&connection, CloseReason::NegotiationTimeout, true, None, None);
            }
        } else if self.current_direct {
            let carrier = Carrier::Direct(connection.clone());
            let buffered = self.buffered_of(&carrier);
            let outstanding = self.sender.stats().outstanding_bytes;
            let stall = self.direct.as_mut().and_then(|direct| {
                direct.monitor.buffered(buffered, at);
                direct.monitor.stalled(at, outstanding)
            });
            if let Some(stall) = stall {
                self.close_direct(&connection, CloseReason::Stall, true, None, Some(stall_name(stall)));
            }
        } else if self.direct.as_mut().is_some_and(|direct| direct.monitor.stalled(at, 0).is_some()) {
            self.close_direct(&connection, CloseReason::Stall, true, None, Some("silent"));
        }
    }

    /// Timers: delayed acks, loss recovery, probes, keep-alive, path health. A kept session runs only the assembly clock: what it
    /// holds of the shared pool is released on the same clock as a carried session's.
    pub fn tick(&mut self) {
        if self.closed {
            return;
        }
        let at = self.host.now();
        if !self.relay_parked && self.sender.expired(at) {
            self.fail(EndReason::RecordExpiry);
            return;
        }
        if self.assembler.stalled(at) {
            self.fail(EndReason::AssemblyStalled);
            return;
        }
        if self.relay_parked {
            return;
        }
        self.check_direct_health(at);
        let in_flight = self.relay_in_flight;
        self.relay_monitor.buffered(in_flight, at);
        self.maybe_start_peer(at);
        let host_candidates_out = |direct: &Direct| direct.steps.offer.is_some_and(|offer| at >= direct.started_at + offer + MAX_ACK_DELAY_MS);
        if self.resuming && self.direct.as_ref().is_some_and(host_candidates_out) {
            self.release_records();
        }
        if self.held.is_some() {
            self.drain_inbound();
        }
        let idle = self.current_monitor().idle_timeout_ms();
        self.receiver.sweep(at, idle);
        let repairs = {
            let monitor: &dyn RttEstimate = if self.current_direct
                && let Some(direct) = self.direct.as_ref()
            {
                &direct.monitor
            } else {
                &self.relay_monitor
            };
            self.receiver.repair_due(at, monitor)
        };
        if !repairs.is_empty() {
            let message = parse_text(&repair_json(&repairs));
            let carrier = self.current_carrier();
            self.send_control(&message, &carrier);
        }
        self.flush_ack(at);
        let pto = self.current_monitor().pto_ms();
        if self.sender.probe_due(at, pto) {
            let carrier = self.current_carrier();
            self.ping(&carrier, at);
        }
        let mut carriers = vec![Carrier::Relay];
        if let Some(direct) = self.direct.as_ref().filter(|direct| direct.open) {
            carriers.push(Carrier::Direct(direct.connection_id.clone()));
        }
        for carrier in carriers {
            let last = self.last_ping_at.get(&carrier.id()).copied();
            if last.is_none_or(|last| at - last >= PING_MS) {
                self.ping(&carrier, at);
            }
        }
        self.flush_carrier();
        self.pump_outbound();
    }

    /// Ends the session from outside (client removed, revoked, replaced).
    pub fn close(&mut self, end_reason: EndReason) -> Ended {
        if let Some(ended) = &self.ended {
            return ended.clone();
        }
        self.closed = true;
        let state = self.direct.take();
        self.current_direct = false;
        if let Some(state) = &state {
            self.retire_lane(&state.lane);
            if state.peer {
                let reason = if end_reason == EndReason::Revoked { CloseReason::Revoked } else { CloseReason::SessionEnded };
                self.host.peer_close(&state.connection_id, reason);
            }
        }
        self.assembler.close();
        self.held = None;
        let acked = self.sender.stats().acked_through;
        let mut ambiguous: Vec<u64> = self.call_ids.iter().filter(|(sequence, _)| **sequence > acked).map(|(_, id)| *id).collect();
        for item in &self.queue {
            if let Some(id) = item.call_id {
                ambiguous.push(id);
            }
        }
        self.call_ids.clear();
        self.relay_writers.clear();
        let ended = Ended { reason: end_reason, ambiguous_call_ids: ambiguous };
        self.ended = Some(ended.clone());
        for item in std::mem::take(&mut self.queue) {
            self.host.send_settled(item.ticket, Err(SendError::Ended(end_reason)));
        }
        for (_, ticket) in std::mem::take(&mut self.awaited) {
            self.host.send_settled(ticket, Err(SendError::Ended(end_reason)));
        }
        // Every media pump stops; nothing more is sent.
        if let Some(media) = self.media.as_mut() {
            media.close();
        }
        if let Some(page) = self.page.as_mut() {
            page.close();
        }
        let line = format!(
            "{} ended reason={} ambiguous-calls={} tx={} rx={} direct-tx={} direct-rx={} {} relay-srtt-ms={} direct-srtt-ms={} pair-rtt-ms={}",
            self.label,
            end_reason.wire_name(),
            ended.ambiguous_call_ids.len(),
            self.bytes_sent,
            self.bytes_received,
            self.direct_bytes_sent,
            self.direct_bytes_received,
            SctpStats::field(state.as_ref().and_then(|state| state.sctp.as_ref())),
            rtt_field(self.relay_monitor.measured_rtt_ms()),
            rtt_field(state.as_ref().and_then(|state| state.monitor.measured_rtt_ms())),
            rtt_field(state.as_ref().and_then(|state| state.pair_rtt_ms))
        );
        self.host.log(&line);
        ended
    }

    fn fail(&mut self, end_reason: EndReason) {
        if self.closed {
            return;
        }
        let ended = self.close(end_reason);
        self.host.ended(&ended);
    }

    pub fn diagnostics(&self) -> Diagnostics {
        let stats = self.sender.stats();
        let receiver = self.receiver.stats();
        let path = match (&self.direct, self.current_direct) {
            (Some(direct), true) => {
                if direct.relayed {
                    "turn"
                } else {
                    "direct"
                }
            }
            _ => "relay",
        };
        Diagnostics {
            path,
            reason: self.reason,
            bytes_sent: self.bytes_sent,
            bytes_received: self.bytes_received,
            direct_bytes_sent: self.direct_bytes_sent,
            direct_bytes_received: self.direct_bytes_received,
            queue_depth: self.queue.len(),
            outstanding_bytes: stats.outstanding_bytes,
            retransmits: stats.retransmits,
            receiver: json!({
                "deliveredThrough": receiver.delivered_through,
                "bufferedRecords": receiver.buffered_records,
                "bufferedBytes": receiver.buffered_bytes,
                "headBytes": receiver.head_bytes,
                "futureBytes": receiver.future_bytes,
                "duplicates": receiver.duplicates,
                "discarded": receiver.discarded,
                "evicted": receiver.evicted,
            }),
            turn_allocations: self.turn_allocations,
            malformed: self.malformed,
            forged: self.forged,
            retained_offers: usize::from(self.last_offer.is_some()) + usize::from(self.previous_offer.is_some()),
        }
    }
}

enum ReadControl {
    Ack(super::control::Authenticated<super::control::Ack>),
    Repair(super::control::Authenticated<super::control::Repair>),
    Ping(super::control::Authenticated<super::control::Ping>),
    Signal(Signal),
}

fn stall_name(stall: super::path::Stall) -> &'static str {
    match stall {
        super::path::Stall::Silent => "silent",
        super::path::Stall::NoProgress => "no-progress",
    }
}

fn parse_text(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}
