//! The direct data-channel carrier of the MXT transport.
//!
//! The desktop always offers. Per connection it creates both channels before the offer, applies
//! the phone's answer and candidates, and moves carrier messages as binary in both directions.
//! The owner (the MXT coordinator) validates every signal, checks the DTLS certificate against
//! the signalled fingerprints and keeps the backpressure accounting; this module only runs the
//! connection and reports.
//!
//! Ordering promise to the owner, per connection: `Connected` (the remote certificate) is
//! emitted before `Open`, and `Open` before any `Message`, so the owner has checked the
//! certificate before it sees a byte from the peer. Messages reach it one per event in arrival
//! order, never batched or reordered.
//!
//! Each connection is one task on RT-W; a slow or dead peer stalls only its own task. Channel
//! writes go through a writer task per channel ([`Outbound`]), so a peer that stops reading
//! never stops the task from seeing the peer fail; every awaited step runs under the
//! connection's [`PeerBudget`], and coming up under [`peer::SETUP_BUDGET`].

use std::sync::Arc;

use bytes::Bytes;
use bytes::BytesMut;
use mixdog_rt::TaskClass;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use webrtc::data_channel::DataChannel;
use webrtc::data_channel::DataChannelEvent;
use webrtc::peer_connection::PeerConnection;

use super::config::BUFFER_HIGH_BYTES;
use super::config::BUFFER_LOW_BYTES;
use super::config::Candidate;
use super::config::CandidatePair;
use super::config::CandidatePath;
use super::config::PeerConfig;
use super::config::PeerFailure;
use super::config::PeerFault;
use super::config::RelayProtocol;
use super::config::RemoteCertificate;
use super::config::SctpStats;
use super::config::TRANSPORT_CHANNEL_LABEL;
use super::config::TRANSPORT_CONTROL_CHANNEL_LABEL;
use super::outbound::Frame;
use super::outbound::Outbound;
use super::peer;
use super::peer::PeerBudget;
use super::peer::PeerEvent;
use super::peer::PeerEvents;
use super::peer::Raw;
use crate::transport::path::PathDrain;

/// What may wait to be written to one channel: the owner's own outstanding window, which it
/// never exceeds while the peer reads or not.
const WRITE_QUEUE_BYTES: usize = BUFFER_HIGH_BYTES;

/// How often an open connection reads its selected pair's round trip: the pair's value changes only when one of the
/// agent's consent checks is answered, and the agent sends one each 2 s (rtc-ice `DEFAULT_KEEPALIVE_INTERVAL`).
const PAIR_RTT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// `App` is `mixdog-transport` (MXT kinds 1 and 2); `Control` is `mixdog-transport-control`
/// (kind 3, its own SCTP stream: the association's send queue serves it beside the app stream, so a control box waits
/// for the app message being sent, not for the bulk queued behind it; `rtc-sctp`'s `MIXDOG.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CarrierChannel {
    App,
    Control,
}

impl CarrierChannel {
    const fn name(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Control => "control",
        }
    }
}

#[derive(Debug)]
pub enum CarrierEvent {
    Offer {
        sdp: String,
    },
    /// A local candidate; `None` ends the gathering. `relay_protocol` and `url` only on a TURN
    /// relay candidate.
    Candidate {
        candidate: Option<Candidate>,
        relay_protocol: Option<RelayProtocol>,
        url: Option<String>,
    },
    Connected {
        remote_certificate: Option<RemoteCertificate>,
    },
    /// Both channels are open. `max_message_size` is the SCTP transport's limit; `pair` the
    /// selected candidate pair (`None`: the stats named none).
    Open {
        max_message_size: Option<u32>,
        pair: Option<CandidatePair>,
    },
    Message {
        channel: CarrierChannel,
        data: Bytes,
    },
    /// A `send` item was handed to its channel (or dropped, channel not open): `bytes` leave
    /// the owner's queue, `buffered_amount` is read right after.
    Sent {
        channel: CarrierChannel,
        bytes: usize,
        buffered_amount: usize,
    },
    /// The channel drained to the low mark, or a `sample` was asked.
    Buffered {
        channel: CarrierChannel,
        buffered_amount: usize,
    },
    /// The selected pair's latest round trip in milliseconds (`None`: no check of it answered yet) and the SCTP
    /// association's counters, read while the connection is open, for the owner's close line.
    PairRtt {
        rtt_ms: Option<f64>,
        sctp: Option<SctpStats>,
    },
    /// The connection runs over another kind of path than the one last reported, `Open`'s first: ICE left a relayed pair
    /// for a direct one (or the other way). The channels and what they carry are unchanged.
    Moved {
        pair: CandidatePair,
    },
    /// What bulk may now leave queued on the connection ([`PathDrain::bound`] of the app channel), reported when it
    /// changes; a `Buffered` of the app channel follows, since a bound that rose above the buffered amount fires no drain.
    Window {
        bulk_bound: usize,
    },
    Failed(PeerFault),
}

pub struct CarrierItem {
    pub channel: CarrierChannel,
    pub data: Bytes,
}

enum Command {
    Offer { ice_restart: bool },
    Answer(String),
    Candidate(Option<Candidate>),
    Send(Vec<CarrierItem>),
    Sample,
}

/// The owner's handle. Dropping it closes the connection.
pub struct CarrierConnection {
    commands: mpsc::UnboundedSender<Command>,
    budget: PeerBudget,
}

impl Drop for CarrierConnection {
    fn drop(&mut self) {
        self.budget.close();
    }
}

impl CarrierConnection {
    /// Starts a connection; events arrive on the returned receiver. Nothing is offered until
    /// [`Self::offer`].
    pub fn spawn(config: PeerConfig) -> (Self, mpsc::UnboundedReceiver<CarrierEvent>) {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let budget = PeerBudget::default();
        mixdog_rt::spawn("webrtc-carrier", TaskClass::Work, run(config, command_rx, events, budget.clone()));
        (Self { commands, budget }, event_rx)
    }

    /// The first offer, or an ICE restart (`ice_restart`) on the same connection.
    pub fn offer(&self, ice_restart: bool) {
        let _ = self.commands.send(Command::Offer { ice_restart });
    }

    pub fn answer(&self, sdp: String) {
        let _ = self.commands.send(Command::Answer(sdp));
    }

    /// `None` is the peer's end of candidates.
    pub fn candidate(&self, candidate: Option<Candidate>) {
        let _ = self.commands.send(Command::Candidate(candidate));
    }

    /// Carrier messages in order; every item is answered by a `Sent` report.
    pub fn send(&self, items: Vec<CarrierItem>) {
        let _ = self.commands.send(Command::Send(items));
    }

    /// Reports both channels' buffered amount now.
    pub fn sample(&self) {
        let _ = self.commands.send(Command::Sample);
    }
}

struct Channels {
    app: Outbound,
    control: Outbound,
}

/// What the pumps and the writers tell the connection's loop.
enum ChannelInput {
    Event(DataChannelEvent),
    WriteFailed(String),
    /// The writer's queue went empty: all it held is in the channel's count.
    Emptied,
}

impl Channels {
    fn get(&self, channel: CarrierChannel) -> &Outbound {
        match channel {
            CarrierChannel::App => &self.app,
            CarrierChannel::Control => &self.control,
        }
    }
}

#[derive(Default)]
struct Gate {
    certified: bool,
    app_open: bool,
    control_open: bool,
    opened: bool,
    held: Vec<(CarrierChannel, Bytes)>,
    held_bytes: usize,
    failed: bool,
    /// When both channels opened: the drain readings' clock.
    opened_at: Option<std::time::Instant>,
    /// Bytes handed to the app channel's writer, and what its drain measures.
    app_written: u64,
    drain: PathDrain,
    /// The last [`CarrierEvent::Window`] reported, and the app channel's drain signal.
    bulk_bound: Option<usize>,
    /// The kind of path last reported.
    path: Option<CandidatePath>,
}

impl Gate {
    fn channel_open(&mut self, channel: CarrierChannel) {
        match channel {
            CarrierChannel::App => self.app_open = true,
            CarrierChannel::Control => self.control_open = true,
        }
    }

    fn is_open(&self, channel: CarrierChannel) -> bool {
        match channel {
            CarrierChannel::App => self.app_open,
            CarrierChannel::Control => self.control_open,
        }
    }

    fn ready(&self) -> bool {
        !self.opened && !self.failed && self.certified && self.app_open && self.control_open
    }
}

async fn run(config: PeerConfig, mut commands: mpsc::UnboundedReceiver<Command>, events: mpsc::UnboundedSender<CarrierEvent>, budget: PeerBudget) {
    let emit = |event: CarrierEvent| {
        let _ = events.send(event);
    };
    let setup = mixdog_rt::time::sleep(peer::SETUP_BUDGET);
    tokio::pin!(setup);
    let opened = budget.step("open", peer::open(&config, None)).await.and_then(|opened| opened);
    let peer::Opened { pc, events: mut peer_events } = match opened {
        Ok(opened) => opened,
        Err(fault) => return emit(CarrierEvent::Failed(fault)),
    };
    let created = budget.step("create channels", create_channels(pc.as_ref())).await.and_then(|created| created);
    let (app, control) = match created {
        Ok(channels) => channels,
        Err(fault) => {
            budget.close();
            peer::close(&pc).await;
            return emit(CarrierEvent::Failed(fault));
        }
    };
    let (channel_tx, mut channel_rx) = mpsc::unbounded_channel();
    let outbound = |channel: CarrierChannel, data_channel: Arc<dyn DataChannel>| {
        pump(channel, Arc::clone(&data_channel), channel_tx.clone(), budget.token());
        let (write_failed, emptied) = (channel_tx.clone(), channel_tx.clone());
        Outbound::new(
            "webrtc-carrier-writer",
            Arc::new(data_channel),
            WRITE_QUEUE_BYTES,
            move |detail| {
                let _ = write_failed.send((channel, ChannelInput::WriteFailed(detail)));
            },
            move || {
                let _ = emptied.send((channel, ChannelInput::Emptied));
            },
        )
    };
    let channels = Channels { app: outbound(CarrierChannel::App, app), control: outbound(CarrierChannel::Control, control) };
    drop(channel_tx);

    let mut gate = Gate::default();
    #[cfg(test)]
    let mut pair_rtt = mixdog_rt::time::interval(config.hooks.stats_interval.unwrap_or(PAIR_RTT_INTERVAL));
    #[cfg(not(test))]
    let mut pair_rtt = mixdog_rt::time::interval(PAIR_RTT_INTERVAL);
    pair_rtt.set_missed_tick_behavior(mixdog_rt::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            raw = peer_events.recv() => {
                let Some(raw) = raw else { break };
                let handled = budget.step("peer event", on_peer_event(raw, &peer_events, &channels, &pc, &mut gate, &emit)).await;
                if let Err(fault) = handled {
                    fail(&mut gate, &emit, fault);
                }
            }
            Some((channel, input)) = channel_rx.recv() => {
                let handled = budget
                    .step("channel event", on_channel_input(channel, input, &channels, &pc, &mut gate, &emit))
                    .await;
                if let Err(fault) = handled {
                    fail(&mut gate, &emit, fault);
                }
            }
            command = commands.recv() => match command {
                None => break,
                Some(command) => {
                    let handled = budget.step("command", on_command(command, &channels, &pc, &mut gate, &emit)).await;
                    if let Err(fault) = handled {
                        fail(&mut gate, &emit, fault);
                    }
                }
            },
            () = &mut setup, if !gate.opened && !gate.failed => {
                let reason = if gate.certified { PeerFailure::ChannelFailed } else { PeerFailure::IceFailed };
                fail(&mut gate, &emit, PeerFault::new(reason, "setup timed out"));
            }
            _ = pair_rtt.tick(), if gate.opened && !gate.failed => {
                let read = async { (peer::selected_pair(pc.as_ref()).await, peer::sctp_stats(pc.as_ref()).await) };
                if let Ok((pair, sctp)) = budget.step("pair rtt", read).await {
                    if let Some(pair) = pair.filter(|pair| gate.path != Some(pair.path())) {
                        gate.path = Some(pair.path());
                        emit(CarrierEvent::Moved { pair });
                    }
                    emit(CarrierEvent::PairRtt { rtt_ms: pair.and_then(|pair| pair.current_round_trip_time_ms), sctp });
                }
                if let Err(fault) = budget.step("window", read_window(&pc, &channels, &mut gate, &emit)).await {
                    fail(&mut gate, &emit, fault);
                }
            }
        }
    }
    budget.close();
    peer::close(&pc).await;
}

async fn on_peer_event(raw: Raw, peer_events: &PeerEvents, channels: &Channels, pc: &Arc<dyn PeerConnection>, gate: &mut Gate, emit: &impl Fn(CarrierEvent)) {
    match peer_events.resolve(raw).await {
        None => {}
        Some(PeerEvent::Candidate { candidate, relay_protocol, url }) => {
            emit(CarrierEvent::Candidate { candidate, relay_protocol, url });
        }
        Some(PeerEvent::Connected { remote_certificate }) => {
            emit(CarrierEvent::Connected { remote_certificate });
            gate.certified = true;
            maybe_open(pc, channels, gate, emit).await;
        }
        Some(PeerEvent::Failed(fault)) => fail(gate, emit, fault),
    }
}

async fn on_channel_input(
    channel: CarrierChannel,
    input: ChannelInput,
    channels: &Channels,
    pc: &Arc<dyn PeerConnection>,
    gate: &mut Gate,
    emit: &impl Fn(CarrierEvent),
) {
    match input {
        ChannelInput::Event(event) => on_channel_event(channel, event, channels, pc, gate, emit).await,
        ChannelInput::WriteFailed(detail) => fail(gate, emit, PeerFault::new(PeerFailure::ChannelFailed, detail)),
        // The owner's figure counted those bytes as the writer's, and the channel's drain signal comes only as its own count
        // falls past the threshold: a count already below it when they joined it signals nothing.
        ChannelInput::Emptied if gate.is_open(channel) && !gate.failed => {
            emit(CarrierEvent::Buffered { channel, buffered_amount: channels.get(channel).buffered().await });
        }
        ChannelInput::Emptied => {}
    }
}

async fn create_channels(pc: &dyn PeerConnection) -> Result<(Arc<dyn DataChannel>, Arc<dyn DataChannel>), PeerFault> {
    // Both channels exist before the offer, so it negotiates SCTP for them. Both ordered: the
    // `direct:<connectionId>` control lane opens its boxes in seal order.
    let fault = |e: webrtc::error::Error| PeerFault::new(PeerFailure::PeerHostUnavailable, e.to_string());
    let app = pc.create_data_channel(TRANSPORT_CHANNEL_LABEL, None).await.map_err(fault)?;
    let control = pc.create_data_channel(TRANSPORT_CONTROL_CHANNEL_LABEL, None).await.map_err(fault)?;
    // Before the first send: the drain signal the owner resumes on.
    for channel in [&app, &control] {
        channel.set_buffered_amount_low_threshold(BUFFER_LOW_BYTES).await.map_err(fault)?;
    }
    Ok((app, control))
}

fn pump(channel: CarrierChannel, data_channel: Arc<dyn DataChannel>, tx: mpsc::UnboundedSender<(CarrierChannel, ChannelInput)>, closed: CancellationToken) {
    mixdog_rt::spawn("webrtc-carrier-channel", TaskClass::Work, async move {
        loop {
            let event = tokio::select! {
                biased;
                () = closed.cancelled() => break,
                event = data_channel.poll() => event,
            };
            let Some(event) = event else { break };
            if tx.send((channel, ChannelInput::Event(event))).is_err() {
                break;
            }
        }
    });
}

fn fail(gate: &mut Gate, emit: &impl Fn(CarrierEvent), fault: PeerFault) {
    if !gate.failed {
        gate.failed = true;
        emit(CarrierEvent::Failed(fault));
    }
}

async fn maybe_open(pc: &Arc<dyn PeerConnection>, channels: &Channels, gate: &mut Gate, emit: &impl Fn(CarrierEvent)) {
    if !gate.ready() {
        return;
    }
    let pair = peer::selected_pair(pc.as_ref()).await;
    let max_message_size = match pc.sctp().await {
        Some(sctp) => sctp.max_message_size().await.ok(),
        None => None,
    };
    // The owner admits bulk as soon as it hears `Open`: the bound comes first.
    gate.opened_at = Some(std::time::Instant::now());
    read_window(pc, channels, gate, emit).await;
    // A pair the stats did not name counts as direct, as the owner takes it.
    gate.path = Some(pair.map_or(CandidatePath::Direct, |pair| pair.path()));
    emit(CarrierEvent::Open { max_message_size, pair });
    gate.opened = true;
    gate.held_bytes = 0;
    for (channel, data) in std::mem::take(&mut gate.held) {
        emit(CarrierEvent::Message { channel, data });
    }
}

async fn on_channel_event(
    channel: CarrierChannel,
    event: DataChannelEvent,
    channels: &Channels,
    pc: &Arc<dyn PeerConnection>,
    gate: &mut Gate,
    emit: &impl Fn(CarrierEvent),
) {
    match event {
        DataChannelEvent::OnOpen => {
            gate.channel_open(channel);
            maybe_open(pc, channels, gate, emit).await;
        }
        DataChannelEvent::OnMessage(message) => {
            // The carriers move binary transport messages only.
            if gate.failed || message.is_string {
                return;
            }
            let data = message.data.freeze();
            if gate.opened {
                emit(CarrierEvent::Message { channel, data });
                // The phone's acks come on the control channel: what it took has drained.
                if channel == CarrierChannel::Control {
                    read_window(pc, channels, gate, emit).await;
                }
            } else if gate.held_bytes + data.len() <= BUFFER_HIGH_BYTES {
                // Before the owner checked the certificate: held, at most the high-water mark
                // (beyond it the records are lost and the receiver repairs them).
                gate.held_bytes += data.len();
                gate.held.push((channel, data));
            }
        }
        DataChannelEvent::OnBufferedAmountLow => {
            let buffered_amount = channels.get(channel).buffered().await;
            emit(CarrierEvent::Buffered { channel, buffered_amount });
            read_window(pc, channels, gate, emit).await;
        }
        DataChannelEvent::OnClose => fail(gate, emit, PeerFault::new(PeerFailure::ChannelFailed, format!("{} channel closed", channel.name()))),
        DataChannelEvent::OnError => fail(gate, emit, PeerFault::new(PeerFailure::ChannelFailed, format!("{} channel error", channel.name()))),
        _ => {}
    }
}

async fn on_command(command: Command, channels: &Channels, pc: &Arc<dyn PeerConnection>, gate: &mut Gate, emit: &impl Fn(CarrierEvent)) {
    match command {
        Command::Offer { ice_restart } => match peer::make_offer(pc.as_ref(), ice_restart).await {
            Ok(sdp) => emit(CarrierEvent::Offer { sdp }),
            Err(fault) => fail(gate, emit, fault),
        },
        Command::Answer(sdp) => {
            if let Err(fault) = peer::apply_answer(pc.as_ref(), sdp).await {
                fail(gate, emit, fault);
            }
        }
        Command::Candidate(candidate) => peer::add_candidate(pc.as_ref(), candidate).await,
        Command::Send(items) => {
            send(items, channels, gate, emit).await;
            read_window(pc, channels, gate, emit).await;
        }
        Command::Sample => {
            for channel in [CarrierChannel::App, CarrierChannel::Control] {
                let buffered_amount = channels.get(channel).buffered().await;
                emit(CarrierEvent::Buffered { channel, buffered_amount });
            }
            read_window(pc, channels, gate, emit).await;
        }
    }
}

/// Takes one reading of the app channel's drain ([`PathDrain`]): the bytes the phone acknowledged and the association's
/// smoothed round trip. When the bound it gives bulk changed, moves the app channel's drain signal to it and reports it;
/// reports the app channel's buffered amount now either way.
async fn read_window(pc: &Arc<dyn PeerConnection>, channels: &Channels, gate: &mut Gate, emit: &impl Fn(CarrierEvent)) {
    let Some(epoch) = gate.opened_at.filter(|_| !gate.failed) else { return };
    let now_ms = epoch.elapsed().as_secs_f64() * 1_000.0;
    // Reading the association's state takes its lock, which every write and ack also takes.
    if !gate.drain.due(now_ms) {
        return;
    }
    let srtt_ms = peer::sctp_stats(pc.as_ref()).await.map(|sctp| sctp.srtt_ms as f64).filter(|srtt| *srtt > 0.0);
    note_window(channels, gate, emit, now_ms, srtt_ms).await;
}

async fn note_window(channels: &Channels, gate: &mut Gate, emit: &impl Fn(CarrierEvent), now_ms: f64, srtt_ms: Option<f64>) {
    let mut buffered_amount = channels.app.buffered().await;
    gate.drain.note(now_ms, gate.app_written.saturating_sub(buffered_amount as u64), srtt_ms);
    let bulk_bound = gate.drain.bound(now_ms);
    if gate.bulk_bound != Some(bulk_bound) {
        gate.bulk_bound = Some(bulk_bound);
        channels.app.set_low_threshold(bulk_bound).await;
        emit(CarrierEvent::Window { bulk_bound });
        // The drain signal fires only as the channel's count crosses the bound it has: a release between the reading above
        // and the move crossed neither bound, so the amount is read again once the new one is in place.
        buffered_amount = channels.app.buffered().await;
    }
    emit(CarrierEvent::Buffered { channel: CarrierChannel::App, buffered_amount });
}

async fn send(items: Vec<CarrierItem>, channels: &Channels, gate: &mut Gate, emit: &impl Fn(CarrierEvent)) {
    // One `Sent` per channel, in first-seen order.
    let mut sent: Vec<(CarrierChannel, usize)> = Vec::new();
    for item in items {
        match sent.iter_mut().find(|(channel, _)| *channel == item.channel) {
            Some((_, bytes)) => *bytes += item.data.len(),
            None => sent.push((item.channel, item.data.len())),
        }
        if gate.failed || !gate.is_open(item.channel) {
            continue;
        }
        // Queued for the channel's writer task; a full queue means the peer is not reading.
        let len = item.data.len();
        let payload = Frame::Binary(BytesMut::from(item.data.as_ref()));
        if channels.get(item.channel).push(payload).is_err() {
            fail(gate, emit, PeerFault::new(PeerFailure::ChannelFailed, format!("{} send queue overflow", item.channel.name())));
        } else if item.channel == CarrierChannel::App {
            gate.app_written += len as u64;
        }
    }
    for (channel, bytes) in sent {
        let buffered_amount = if gate.is_open(channel) { channels.get(channel).buffered().await } else { 0 };
        emit(CarrierEvent::Sent { channel, bytes, buffered_amount });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::Duration;

    use super::super::outbound::fakes::Stalled;
    use super::*;

    fn stalled_channels(cap: usize) -> Channels {
        mixdog_rt::testing::tokens();
        let outbound = || Outbound::new("test-writer", Arc::new(Stalled), cap, |_| {}, || {});
        Channels { app: outbound(), control: outbound() }
    }

    fn item(channel: CarrierChannel, len: usize) -> CarrierItem {
        CarrierItem { channel, data: Bytes::from(vec![0u8; len]) }
    }

    fn open_gate() -> Gate {
        Gate { app_open: true, control_open: true, ..Gate::default() }
    }

    #[tokio::test(start_paused = true)]
    async fn a_send_to_a_peer_that_stopped_reading_returns_and_reports_what_waits() {
        let channels = stalled_channels(1_000);
        let mut gate = open_gate();
        let events = RefCell::new(Vec::new());
        let emit = |event: CarrierEvent| events.borrow_mut().push(event);
        let items = vec![item(CarrierChannel::App, 10), item(CarrierChannel::App, 20)];
        mixdog_rt::time::timeout(Duration::from_secs(1), send(items, &channels, &mut gate, &emit)).await.expect("the send does not wait on the peer");
        assert!(!gate.failed);
        let events = events.into_inner();
        assert!(matches!(events.as_slice(), [CarrierEvent::Sent { channel: CarrierChannel::App, bytes: 30, buffered_amount: 30 }]), "{events:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_queue_that_overflows_fails_the_carrier_once() {
        let channels = stalled_channels(8);
        let mut gate = open_gate();
        let events = RefCell::new(Vec::new());
        let emit = |event: CarrierEvent| events.borrow_mut().push(event);
        let items = vec![item(CarrierChannel::Control, 9), item(CarrierChannel::Control, 9)];
        mixdog_rt::time::timeout(Duration::from_secs(1), send(items, &channels, &mut gate, &emit)).await.expect("the send does not wait on the peer");
        assert!(gate.failed);
        let events = events.into_inner();
        let failures: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                CarrierEvent::Failed(fault) => Some(fault),
                _ => None,
            })
            .collect();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].reason, PeerFailure::ChannelFailed);
        assert_eq!(failures[0].detail.as_deref(), Some("control send queue overflow"));
    }

    /// A channel whose SCTP releases bytes while its drain signal is being moved: the release lands before the new
    /// threshold does, so neither the old threshold nor the new one is crossed by it.
    struct ReleasingWhileMoved {
        pending: std::sync::atomic::AtomicUsize,
        released_to: usize,
    }

    #[async_trait::async_trait]
    impl super::super::outbound::Outlet for ReleasingWhileMoved {
        async fn put(&self, _frame: Frame) -> Result<(), String> {
            std::future::pending().await
        }

        async fn pending(&self) -> usize {
            self.pending.load(std::sync::atomic::Ordering::Relaxed)
        }

        async fn set_low_threshold(&self, _bytes: usize) {
            self.pending.store(self.released_to, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn after_the_drain_signal_moves_the_owner_hears_the_amount_left_once_it_moved() {
        mixdog_rt::testing::tokens();
        let outbound = |pending: usize, released_to: usize| {
            let outlet = ReleasingWhileMoved { pending: pending.into(), released_to };
            Outbound::new("test-writer", Arc::new(outlet), 1_000, |_| {}, || {})
        };
        // Old threshold 32 KiB, 100 KiB sampled, 48 KiB left as the threshold moves to the 64 KiB floor: no later release
        // crosses 64 KiB downwards, so the figure the owner hears now is the last it gets.
        let channels = Channels { app: outbound(100 * 1024, 48 * 1024), control: outbound(0, 0) };
        let mut gate = Gate { app_open: true, control_open: true, app_written: 1 << 20, bulk_bound: Some(32 * 1024), ..Gate::default() };
        let events = RefCell::new(Vec::new());
        let emit = |event: CarrierEvent| events.borrow_mut().push(event);
        note_window(&channels, &mut gate, &emit, 0.0, None).await;
        let events = events.into_inner();
        assert!(matches!(events.first(), Some(CarrierEvent::Window { bulk_bound }) if *bulk_bound == crate::transport::path::DRAIN_FLOOR_BYTES), "{events:?}");
        let last = events.iter().rev().find_map(|event| match event {
            CarrierEvent::Buffered { channel: CarrierChannel::App, buffered_amount } => Some(*buffered_amount),
            _ => None,
        });
        assert_eq!(last, Some(48 * 1024), "{events:?}");
    }
}
