//! A file crossing to the phone on a virtual clock: real associations of `rtc-sctp` at both ends, and between them a link
//! with a rate, a drop-tail buffer, a delay, losses (alone or in bursts), reordering and radio frames that hold arrivals
//! back. The desktop admits bulk as the coordinator does ([`PathDrain`]'s bound, a page at a time) and writes small records
//! meanwhile on both channels. Nothing depends on the machine: the same seed gives the same run.

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use bytes::Bytes;
use rtc::sctp::Association;
use rtc::sctp::AssociationHandle;
use rtc::sctp::ClientConfig;
use rtc::sctp::CongestionControl;
use rtc::sctp::DatagramEvent;
use rtc::sctp::Endpoint;
use rtc::sctp::EndpointConfig;
use rtc::sctp::Event;
use rtc::sctp::Payload;
use rtc::sctp::PayloadProtocolIdentifier;
use rtc::sctp::ServerConfig;
use rtc::sctp::StreamEvent;
use rtc::sctp::TransportConfig;
use rtc::shared::TransportProtocol;

use crate::transport::consts::MAX_MESSAGE_BYTES;
use crate::transport::path::PathDrain;

/// dcSCTP's receive window (`DcSctpOptions::max_receiver_window_buffer_size`).
const PHONE_RECEIVE_WINDOW: u32 = 5 * 1024 * 1024;
/// DTLS 1.2 AES-GCM record, UDP and IPv4 around each SCTP packet.
const OVERHEAD_BYTES: usize = 37 + 8 + 20;
const APP: u16 = 0;
const CONTROL: u16 = 1;
const PROBE_EVERY: Duration = Duration::from_millis(40);
const PROBE_BYTES: usize = 200;
/// Messages of one reply the coordinator admits whole.
const PAGE_MESSAGES: usize = 4;
/// A run that takes longer than this has collapsed.
const GIVE_UP: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug)]
pub struct Link {
    pub name: &'static str,
    pub rtt_ms: f64,
    pub mbit: f64,
    pub up_mbit: f64,
    /// The buffer before the bottleneck, in time at `mbit`.
    pub buffer_ms: f64,
    pub loss: f64,
    /// Packets lost together; `loss` stays the share lost.
    pub burst: f64,
    pub reorder: f64,
    pub reorder_ms: f64,
    /// Arrivals wait for the next multiple of this.
    pub frame_ms: f64,
    /// `(from second, share of the rate)`, in order.
    pub steps: &'static [(f64, f64)],
    /// The rate wanders between a third and five thirds of `mbit`, anew every 100 ms.
    pub wander: bool,
    /// `(from second, round trip in ms)`: the path changes under the connection.
    pub moves: Option<(f64, f64)>,
}

pub const PLAIN: Link = Link {
    name: "",
    rtt_ms: 60.0,
    mbit: 100.0,
    up_mbit: 20.0,
    buffer_ms: 200.0,
    loss: 0.0,
    burst: 1.0,
    reorder: 0.0,
    reorder_ms: 0.0,
    frame_ms: 0.0,
    steps: &[],
    wander: false,
    moves: None,
};

/// xorshift64*.
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn roll(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

struct Way {
    link: Link,
    /// Bytes per second before `steps` and wandering.
    rate: f64,
    buffer: f64,
    began: Instant,
    /// When each queued packet has left, and its size.
    queue: VecDeque<(Instant, usize)>,
    queued: usize,
    free_at: Instant,
    burst_left: u32,
    dice: Dice,
    wander: Vec<f64>,
    dropped: u64,
    order: u64,
}

impl Way {
    fn new(link: Link, mbit: f64, began: Instant, seed: u64) -> Self {
        let rate = mbit * 1e6 / 8.0;
        let mut wandering = Dice::new(seed ^ 0xABCD);
        let mut share = 1.0f64;
        let wander = (0..6_000)
            .map(|_| {
                share = (share * (0.7 + 0.65 * wandering.roll())).clamp(1.0 / 3.0, 5.0 / 3.0);
                share
            })
            .collect();
        Self {
            link,
            rate,
            buffer: rate * link.buffer_ms / 1_000.0,
            began,
            queue: VecDeque::new(),
            queued: 0,
            free_at: began,
            burst_left: 0,
            dice: Dice::new(seed),
            wander,
            dropped: 0,
            order: 0,
        }
    }

    fn rate_at(&self, at: Instant) -> f64 {
        let seconds = at.saturating_duration_since(self.began).as_secs_f64();
        let step = self.link.steps.iter().rev().find(|(from, _)| seconds >= *from).map_or(1.0, |(_, share)| *share);
        let wander = if self.link.wander { self.wander[((seconds * 10.0) as usize) % self.wander.len()] } else { 1.0 };
        self.rate * step * wander
    }

    /// When a packet of `bytes` handed over at `now` arrives, if it does.
    fn carry(&mut self, now: Instant, bytes: usize) -> Option<(Instant, u64)> {
        let bytes = bytes + OVERHEAD_BYTES;
        while let Some((left, size)) = self.queue.front().copied().filter(|(left, _)| *left <= now) {
            let _ = left;
            self.queue.pop_front();
            self.queued -= size;
        }
        if self.queued as f64 + bytes as f64 > self.buffer.max(3_000.0) {
            self.dropped += 1;
            return None;
        }
        let mut at = self.free_at.max(now);
        let mut left = bytes as f64;
        // In slices of a millisecond, so a change of rate reaches what is queued already.
        loop {
            let rate = self.rate_at(at);
            let slice = 0.001;
            if left <= rate * slice {
                at += Duration::from_secs_f64(left / rate);
                break;
            }
            left -= rate * slice;
            at += Duration::from_secs_f64(slice);
        }
        self.free_at = at;
        self.queue.push_back((at, bytes));
        self.queued += bytes;
        // Lost on the air, after the bottleneck.
        if self.burst_left > 0 {
            self.burst_left -= 1;
            self.dropped += 1;
            return None;
        }
        if self.dice.roll() < self.link.loss / self.link.burst {
            self.burst_left = self.link.burst as u32 - 1;
            self.dropped += 1;
            return None;
        }
        let moved = self.link.moves.filter(|(from, _)| at.saturating_duration_since(self.began).as_secs_f64() >= *from);
        let mut arrives = at + Duration::from_secs_f64(moved.map_or(self.link.rtt_ms, |(_, rtt_ms)| rtt_ms) / 2_000.0);
        if self.dice.roll() < self.link.reorder {
            arrives += Duration::from_secs_f64(self.link.reorder_ms / 1_000.0);
        }
        if self.link.frame_ms > 0.0 {
            let frame = self.link.frame_ms / 1_000.0;
            let since = arrives.saturating_duration_since(self.began).as_secs_f64();
            arrives = self.began + Duration::from_secs_f64((since / frame).ceil() * frame);
        }
        self.order += 1;
        Some((arrives, self.order))
    }
}

/// CRC-32C (RFC 9260 appendix A).
fn crc32c(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, byte| (0..8).fold(crc ^ u32::from(*byte), |crc, _| (crc >> 1) ^ (0x82F6_3B78 & (crc & 1).wrapping_neg())))
}

/// A SACK as a browser sends it: dcSCTP names at most 20 gaps (`kMaxGapAckBlocksReported`).
fn as_browser(datagram: Bytes) -> Bytes {
    const GAPS: usize = 20;
    const CHUNK: usize = 12;
    let word = |at: usize| usize::from(u16::from_be_bytes([datagram[at], datagram[at + 1]]));
    if datagram.len() < CHUNK + 16 || datagram[CHUNK] != 3 || word(CHUNK + 12) <= GAPS {
        return datagram;
    }
    let mut cut = datagram[..CHUNK + 16 + GAPS * 4].to_vec();
    let len = (cut.len() - CHUNK) as u16;
    cut[CHUNK + 2..CHUNK + 4].copy_from_slice(&len.to_be_bytes());
    cut[CHUNK + 12..CHUNK + 16].copy_from_slice(&[0, GAPS as u8, 0, 0]);
    cut[8..12].fill(0);
    let sum = crc32c(&cut);
    cut[8..12].copy_from_slice(&sum.to_le_bytes());
    Bytes::from(cut)
}

struct End {
    endpoint: Endpoint,
    addr: SocketAddr,
    association: Option<(AssociationHandle, Association)>,
    inbound: BTreeMap<(Instant, u64), Bytes>,
}

impl End {
    fn new(addr: SocketAddr, server: Option<Arc<ServerConfig>>) -> Self {
        let endpoint = Endpoint::new(addr, TransportProtocol::UDP, Arc::new(EndpointConfig::default()), server);
        Self { endpoint, addr, association: None, inbound: BTreeMap::new() }
    }

    fn take_in(&mut self, now: Instant, remote: SocketAddr) {
        while let Some(entry) = self.inbound.first_entry().filter(|entry| entry.key().0 <= now) {
            match self.endpoint.handle(now, remote, None, entry.remove()) {
                Some((handle, DatagramEvent::NewAssociation(association))) => self.association = Some((handle, association)),
                Some((_, DatagramEvent::AssociationEvent(event))) => self.association.as_mut().unwrap().1.handle_event(event),
                _ => {}
            }
        }
        if let Some((handle, association)) = &mut self.association {
            if association.poll_timeout().is_some_and(|at| at <= now) {
                association.handle_timeout(now);
            }
            while let Some(event) = association.poll_endpoint_event() {
                self.endpoint.handle_event(*handle, event);
            }
        }
    }

    fn send(&mut self, now: Instant) -> Vec<Bytes> {
        let mut sent = Vec::new();
        if let Some((_, association)) = &mut self.association {
            while let Some(transmit) = association.poll_transmit(now) {
                if let Payload::RawEncode(datagrams) = transmit.message {
                    sent.extend(datagrams);
                }
            }
        }
        sent
    }

    fn next_wake(&self) -> Option<Instant> {
        let timer = self.association.as_ref().and_then(|(_, association)| association.poll_timeout());
        [timer, self.inbound.keys().next().map(|(at, _)| *at)].into_iter().flatten().min()
    }

    fn established(&self) -> bool {
        self.association.as_ref().is_some_and(|(_, association)| !association.is_handshaking())
    }

    fn association(&mut self) -> &mut Association {
        &mut self.association.as_mut().unwrap().1
    }
}

/// The desktop's pages for one association.
#[derive(Default)]
struct Writer {
    drain: PathDrain,
    written: u64,
    released: u64,
}

struct Flow {
    desktop: End,
    phone: End,
    writer: Writer,
    received: u64,
}

pub struct Run {
    pub control: CongestionControl,
    /// Associations the file is spread over.
    pub flows: usize,
    pub file_bytes: u64,
    /// A file that crosses first, and how long only small records follow it (or follow the start) before the measured file.
    pub first_bytes: u64,
    pub chat_s: f64,
    /// How often a small record leaves until the measured file starts.
    pub chat_every: Duration,
    /// Another association of this kind sends without end beside the file.
    pub rival: Option<CongestionControl>,
    /// The desktop's timers fire at multiples of this.
    pub timer_ms: f64,
    pub seed: u64,
}

/// 15 MB on a connection that carried nothing yet.
pub const FILE: Run = Run {
    control: CongestionControl::DEFAULT,
    flows: 1,
    file_bytes: 15_000_000,
    first_bytes: 0,
    chat_s: 0.0,
    chat_every: PROBE_EVERY,
    rival: None,
    timer_ms: 1.0,
    seed: 1,
};

/// The same after a file and a minute of pings alone.
pub const AFTER_QUIET: Run = Run { first_bytes: 15_000_000, chat_s: 60.0, chat_every: Duration::from_secs(2), ..FILE };

pub const LTE: Link = Link { mbit: 30.0, ..PLAIN };
pub const WIFI: Link = Link { rtt_ms: 10.0, mbit: 300.0, buffer_ms: 20.0, ..PLAIN };
/// [`WIFI`] until just before [`AFTER_QUIET`]'s file, then [`LTE`]: the same buffer lasts ten times as long.
pub const WIFI_THEN_LTE: Link = Link { steps: &[(60.4, 0.1)], moves: Some((60.4, 60.0)), ..WIFI };
/// The same, moved half a minute before the file.
pub const WIFI_THEN_LTE_EARLY: Link = Link { steps: &[(30.0, 0.1)], moves: Some((30.0, 60.0)), ..WIFI };

#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub seconds: f64,
    /// Payload delivered per second, in MB.
    pub mb_per_s: f64,
    /// Of what the link carries as payload while the file crosses.
    pub share: f64,
    /// Small records on the app channel (typing, a reply) and on the control channel: p50, p95, p99.
    pub app_ms: [f64; 3],
    pub control_ms: [f64; 3],
    pub retransmits: u64,
    pub timeouts: u64,
    pub longest_gap_ms: f64,
    /// Of the time anything was in flight, the share in which nothing waited although more could have left.
    pub dry: f64,
    /// Deepest bottleneck queue, in ms at the rate of the moment.
    pub queue_ms: f64,
    pub rival_mb_per_s: f64,
}

fn percentiles(mut values: Vec<f64>) -> [f64; 3] {
    values.sort_by(f64::total_cmp);
    [0.5, 0.95, 0.99].map(|q| values.get(((values.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(f64::NAN))
}

pub fn run(link: Link, run: &Run) -> Outcome {
    let began = Instant::now();
    let mut now = began;
    let mut down = Way::new(link, link.mbit, began, run.seed);
    let mut up = Way::new(link, link.up_mbit, began, run.seed ^ 0x5555);
    let kinds: Vec<CongestionControl> = std::iter::repeat_n(run.control, run.flows).chain(run.rival).collect();
    let mut flows: Vec<Flow> = kinds
        .iter()
        .enumerate()
        .map(|(n, kind)| {
            let desktop_addr = SocketAddr::from(([127, 0, 0, 1], 5_000 + 2 * n as u16));
            let phone_addr = SocketAddr::from(([127, 0, 0, 1], 5_001 + 2 * n as u16));
            let mut desktop = End::new(desktop_addr, None);
            let config = TransportConfig::default().with_max_receive_buffer_size(PHONE_RECEIVE_WINDOW);
            let phone = End::new(phone_addr, Some(Arc::new(ServerConfig::new(config))));
            let config = TransportConfig::default().with_congestion_control(*kind);
            desktop.association = Some(desktop.endpoint.connect(now, ClientConfig::new(config), phone_addr).unwrap());
            Flow { desktop, phone, writer: Writer::default(), received: 0 }
        })
        .collect();
    let bulk = vec![0x5a; MAX_MESSAGE_BYTES];
    let mut started: Option<Instant> = None;
    let mut last_page: Option<Instant> = None;
    let mut unwritten = run.first_bytes;
    let mut file_at: Option<Instant> = None;
    let mut fresh = true;
    let mut delivered = 0u64;
    let mut next_probe = now;
    let (mut app_ms, mut control_ms) = (Vec::new(), Vec::new());
    let (mut gap, mut queue_ms) = (0.0f64, 0.0f64);
    let mut capacity = 0.0f64;
    let timer = Duration::from_secs_f64(run.timer_ms / 1_000.0);
    let mut timer_at = vec![None::<Instant>; flows.len()];
    loop {
        for (n, flow) in flows.iter_mut().enumerate() {
            let (desktop_addr, phone_addr) = (flow.desktop.addr, flow.phone.addr);
            let is_rival = n >= run.flows;
            flow.desktop.take_in(now, phone_addr);
            if started.is_some() && flow.desktop.established() {
                let writer = &mut flow.writer;
                let association = flow.desktop.association();
                while let Some(event) = association.poll() {
                    if let Event::Stream(StreamEvent::BufferedAmountReleased { id: APP, n_bytes }) = event {
                        writer.released += n_bytes as u64;
                    }
                }
                let ms = now.saturating_duration_since(began).as_secs_f64() * 1_000.0;
                let congestion = association.congestion();
                let srtt = congestion.srtt_ms as f64;
                if writer.drain.due(ms) {
                    let holds = (congestion.control == CongestionControl::DeliveryRate).then_some(congestion.ssthresh);
                    writer.drain.note(ms, writer.released, (srtt > 0.0).then_some(srtt), holds);
                }
                let bound = writer.drain.bound(ms) as u64;
                while (is_rival || unwritten > 0) && writer.written - writer.released <= bound {
                    for _ in 0..PAGE_MESSAGES {
                        let bytes = if is_rival { bulk.len() } else { bulk.len().min(unwritten as usize) };
                        if bytes == 0 {
                            break;
                        }
                        association.stream(APP).unwrap().write_sctp(now, &Bytes::copy_from_slice(&bulk[..bytes]), PayloadProtocolIdentifier::Binary).unwrap();
                        writer.written += bytes as u64;
                        if !is_rival {
                            unwritten -= bytes as u64;
                        }
                    }
                }
                if n == 0 && now >= next_probe {
                    next_probe = now + if fresh { run.chat_every } else { PROBE_EVERY };
                    let mut probe = vec![0xa5; PROBE_BYTES];
                    probe[1..9].copy_from_slice(&(now.saturating_duration_since(began).as_nanos() as u64).to_be_bytes());
                    for stream in [APP, CONTROL] {
                        association.stream(stream).unwrap().write_sctp(now, &Bytes::copy_from_slice(&probe), PayloadProtocolIdentifier::Binary).unwrap();
                    }
                    writer.written += PROBE_BYTES as u64;
                }
            }
            for datagram in flow.desktop.send(now) {
                if let Some(arrives) = down.carry(now, datagram.len()) {
                    flow.phone.inbound.insert(arrives, datagram);
                }
                queue_ms = queue_ms.max(down.free_at.saturating_duration_since(now).as_secs_f64() * 1_000.0);
            }
            flow.phone.take_in(now, desktop_addr);
            if flow.phone.association.is_some() {
                let phone = flow.phone.association();
                while phone.poll().is_some() {}
                while phone.accept_stream().is_some() {}
                for id in [APP, CONTROL] {
                    while let Ok(Some(chunks)) = phone.stream(id).and_then(|mut stream| stream.read_sctp()) {
                        let len = chunks.len();
                        let mut message = vec![0u8; len];
                        chunks.read(&mut message).unwrap();
                        if message[0] == 0xa5 {
                            let sent = Duration::from_nanos(u64::from_be_bytes(message[1..9].try_into().unwrap()));
                            let took = now.saturating_duration_since(began + sent).as_secs_f64() * 1_000.0;
                            if id == APP { &mut app_ms } else { &mut control_ms }.push(took);
                            continue;
                        }
                        flow.received += len as u64;
                        if !is_rival {
                            delivered += len as u64;
                            if let Some(last) = last_page {
                                gap = gap.max(now.saturating_duration_since(last).as_secs_f64() * 1_000.0);
                            }
                            last_page = Some(now);
                        }
                    }
                }
            }
            for datagram in flow.phone.send(now).into_iter().map(as_browser) {
                if let Some(arrives) = up.carry(now, datagram.len()) {
                    flow.desktop.inbound.insert(arrives, datagram);
                }
            }
        }
        if started.is_none() && flows.iter().all(|flow| flow.desktop.established() && flow.phone.established()) {
            for flow in &mut flows {
                for id in [APP, CONTROL] {
                    flow.desktop.association().open_stream(id, PayloadProtocolIdentifier::Binary).unwrap();
                }
            }
            started = Some(now);
            down.began = now;
            next_probe = now;
            continue;
        }
        if fresh
            && let Some(since) = started
            && delivered >= run.first_bytes
        {
            let at = *file_at.get_or_insert(now.max(since) + Duration::from_secs_f64(run.chat_s));
            if now >= at {
                (fresh, unwritten, delivered, started, last_page, gap) = (false, run.file_bytes, 0, Some(now), None, 0.0);
                (app_ms, control_ms, next_probe) = (Vec::new(), Vec::new(), now);
                flows.iter_mut().for_each(|flow| flow.received = 0);
                continue;
            }
        }
        if let Some(started) = started
            && (!fresh && delivered >= run.file_bytes || now - started > GIVE_UP)
        {
            let seconds = (now - started).as_secs_f64();
            let mut at = started;
            while at < now {
                capacity += down.rate_at(at) * 0.01;
                at += Duration::from_millis(10);
            }
            let payload = 1_160.0 / (1_160.0 + 28.0 + OVERHEAD_BYTES as f64);
            let received: u64 = flows.iter().map(|flow| flow.received).sum();
            let (mut retransmits, mut timeouts) = (0, 0);
            for flow in &mut flows[..run.flows] {
                let mut stats = flow.desktop.association().stats();
                retransmits += stats.get_num_retransmits();
                timeouts += stats.get_num_t3timeouts();
            }
            let congestion = flows[0].desktop.association().congestion();
            return Outcome {
                seconds,
                mb_per_s: delivered as f64 / seconds / 1e6,
                share: received as f64 / (capacity * payload),
                app_ms: percentiles(app_ms),
                control_ms: percentiles(control_ms),
                retransmits,
                timeouts,
                longest_gap_ms: gap,
                dry: congestion.dry.as_secs_f64() / congestion.busy.as_secs_f64().max(1e-9),
                queue_ms,
                rival_mb_per_s: (received - delivered) as f64 / seconds / 1e6,
            };
        }
        // The desktop's own timers wait for its tick; arrivals do not.
        let mut next: Option<Instant> = started.map(|_| next_probe).into_iter().chain(file_at.filter(|_| fresh)).min();
        for (n, flow) in flows.iter().enumerate() {
            let due = flow.desktop.association.as_ref().and_then(|(_, association)| association.poll_timeout());
            timer_at[n] = due.map(|at| {
                let ticks = at.saturating_duration_since(began).as_secs_f64() / timer.as_secs_f64();
                began + timer.mul_f64(ticks.ceil())
            });
            let arrivals = flow.desktop.inbound.keys().next().map(|(at, _)| *at);
            next = [next, timer_at[n], arrivals, flow.phone.next_wake()].into_iter().flatten().min();
        }
        now = next.unwrap().max(now + Duration::from_micros(1));
    }
}

const fn lte(name: &'static str, mbit: f64, loss: f64) -> Link {
    Link { name, mbit, loss, frame_ms: 1.0, ..PLAIN }
}

const fn wifi(name: &'static str, rtt_ms: f64, mbit: f64, loss: f64) -> Link {
    Link { name, rtt_ms, mbit, up_mbit: mbit / 2.0, buffer_ms: 100.0, loss, ..PLAIN }
}

pub const LINKS: [Link; 38] = [
    lte("lte 30M 0.1%", 30.0, 0.001),
    lte("lte 30M 0.5%", 30.0, 0.005),
    lte("lte 30M 1%", 30.0, 0.01),
    lte("lte 30M 2%", 30.0, 0.02),
    lte("lte 100M 0.1%", 100.0, 0.001),
    lte("lte 100M 0.5%", 100.0, 0.005),
    lte("lte 100M 1%", 100.0, 0.01),
    lte("lte 100M 2%", 100.0, 0.02),
    wifi("wifi 10ms 300M 0.1%", 10.0, 300.0, 0.001),
    wifi("wifi 10ms 300M 1%", 10.0, 300.0, 0.01),
    wifi("wifi 30ms 100M 0.1%", 30.0, 100.0, 0.001),
    wifi("wifi 30ms 100M 1%", 30.0, 100.0, 0.01),
    lte("lossless 60ms 30M", 30.0, 0.0),
    lte("lossless 60ms 100M", 100.0, 0.0),
    Link { name: "relay 150ms 50M", rtt_ms: 150.0, mbit: 50.0, ..PLAIN },
    Link { name: "relay 150ms 50M 0.5%", rtt_ms: 150.0, mbit: 50.0, loss: 0.005, ..PLAIN },
    Link { name: "burst 8 1% 60ms 50M", mbit: 50.0, loss: 0.01, burst: 8.0, ..PLAIN },
    Link { name: "reorder 2% 15ms 60ms 50M", mbit: 50.0, loss: 0.002, reorder: 0.02, reorder_ms: 15.0, ..PLAIN },
    Link { name: "falls to a quarter at 1s", mbit: 50.0, loss: 0.002, steps: &[(1.0, 0.25)], ..PLAIN },
    Link { name: "falls to a tenth 1-3s", mbit: 50.0, loss: 0.002, steps: &[(1.0, 0.1), (3.0, 1.0)], ..PLAIN },
    Link { name: "rises fourfold at 1s", mbit: 100.0, loss: 0.002, steps: &[(0.0, 0.25), (1.0, 1.0)], ..PLAIN },
    Link { name: "wandering 60ms 50M 0.3%", mbit: 50.0, loss: 0.003, frame_ms: 5.0, buffer_ms: 400.0, wander: true, ..PLAIN },
    Link { name: "shallow 20ms buffer 60ms 50M", mbit: 50.0, loss: 0.001, buffer_ms: 20.0, ..PLAIN },
    Link { name: "shallow 10ms buffer 60ms 100M", mbit: 100.0, loss: 0.001, buffer_ms: 10.0, ..PLAIN },
    Link { name: "deep 1s buffer 60ms 30M", mbit: 30.0, loss: 0.001, buffer_ms: 1_000.0, ..PLAIN },
    Link { name: "loss 5% 60ms 50M", mbit: 50.0, loss: 0.05, ..PLAIN },
    Link { name: "loss 5% 60ms 100M", mbit: 100.0, loss: 0.05, ..PLAIN },
    Link { name: "loss 10% 60ms 50M", mbit: 50.0, loss: 0.10, ..PLAIN },
    Link { name: "reorder 10% 40ms 60ms 50M", mbit: 50.0, loss: 0.002, reorder: 0.10, reorder_ms: 40.0, ..PLAIN },
    Link { name: "nothing for 2s at 1s", mbit: 50.0, loss: 0.002, steps: &[(1.0, 0.0001), (3.0, 1.0)], ..PLAIN },
    Link { name: "narrow uplink 2M", mbit: 100.0, up_mbit: 2.0, loss: 0.005, ..PLAIN },
    Link { name: "falls to a tenth, 1s buffer", mbit: 50.0, buffer_ms: 1_000.0, loss: 0.002, steps: &[(1.0, 0.1)], ..PLAIN },
    Link { name: "slow 3M 1s buffer", mbit: 3.0, up_mbit: 1.0, buffer_ms: 1_000.0, loss: 0.002, ..PLAIN },
    Link { name: "frames of 20ms 60ms 50M", mbit: 50.0, frame_ms: 20.0, loss: 0.003, ..PLAIN },
    Link { name: "frames of 40ms 60ms 50M", mbit: 50.0, frame_ms: 40.0, loss: 0.003, ..PLAIN },
    Link { name: "frames of 20ms 10ms 300M", mbit: 300.0, rtt_ms: 10.0, frame_ms: 20.0, loss: 0.003, ..PLAIN },
    Link { name: "round trip 30 to 120ms at 1s", mbit: 50.0, rtt_ms: 30.0, loss: 0.002, moves: Some((1.0, 120.0)), ..PLAIN },
    Link { name: "round trip 120 to 30ms at 1s", mbit: 50.0, rtt_ms: 120.0, loss: 0.002, moves: Some((1.0, 30.0)), ..PLAIN },
];
