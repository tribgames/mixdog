//! Bulk throughput of the direct carrier over an impaired path, by measurement.
//!
//! The desktop end is this crate's [`CarrierConnection`], fed as the transport session feeds it: 64 KiB carrier messages on
//! the app channel while the channels' load stays under the high mark less the control reserve, and while the MXT window
//! (each record charged at least one carrier message) has room; the phone end is a plain `webrtc` peer that reads them and
//! acks on the control channel after two records or 25 ms, as the phone's transport does. Between the two, a UDP shim on a
//! thread of its own delays, drops and reorders every datagram, each direction alike, by a seeded generator. Each row
//! reports the sustained rate after a warm-up, the gaps longer than 200 ms between messages at the phone, how long the
//! desktop's small control messages written during the bulk took to arrive (one never arriving counts as the slowest), what
//! the association held unsent on average, and the desktop association's own counters.
//!
//! [`sim`] drives the associations alone on a virtual clock over more links than there is time for here.
//!
//! Ignored by default: a timing measurement needs the machine to itself. From `native/core`:
//! `cargo nextest run -p mixdog-remote --lib -E 'test(/bulk_bench/)' --run-ignored only --no-capture`

mod sim;

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::net::SocketAddr;
use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use bytes::Bytes;
use bytes::BytesMut;
use rtc::ice::mdns::MulticastDnsMode;
use rtc::peer_connection::sdp::RTCSessionDescription;
use tokio::sync::mpsc;
use webrtc::data_channel::DataChannel;
use webrtc::data_channel::DataChannelEvent;
use webrtc::peer_connection::PeerConnection;
use webrtc::peer_connection::PeerConnectionBuilder;
use webrtc::peer_connection::RTCConfigurationBuilder;
use webrtc::peer_connection::SettingEngineBuilder;

use super::carrier::CarrierChannel;
use super::carrier::CarrierConnection;
use super::carrier::CarrierEvent;
use super::carrier::CarrierItem;
use super::config::Candidate;
use super::config::PeerConfig;
use super::config::SctpStats;
use super::config::TRANSPORT_CHANNEL_LABEL;
use super::config::TRANSPORT_CONTROL_CHANNEL_LABEL;
use super::tests::PhoneEvent;
use crate::transport::consts::ACK_ELICITING_THRESHOLD;
use crate::transport::consts::BUFFER_HIGH_BYTES;
use crate::transport::consts::BULK_OUTSTANDING_BYTES;
use crate::transport::consts::CONTROL_RESERVE_BYTES;
use crate::transport::consts::MAX_ACK_DELAY_MS;
use crate::transport::consts::MAX_MESSAGE_BYTES;
use crate::transport::consts::record_charge;

/// Chromium's dcSCTP advertises 5 MiB (`DcSctpOptions::max_receiver_window_buffer_size`): the phone end advertises the same,
/// so the desktop's sender meets the window a browser gives it.
const PHONE_RECEIVE_WINDOW: u32 = 5 * 1024 * 1024;
const WARM_UP: Duration = Duration::from_secs(2);
const MEASURE: Duration = Duration::from_secs(12);
const STALL: Duration = Duration::from_millis(200);
const STATS_INTERVAL: Duration = Duration::from_millis(100);
/// How often the desktop writes a control probe during the bulk: a stand-in for the acks, pings and small replies the
/// control channel carries.
const PROBE_INTERVAL: Duration = Duration::from_millis(250);
/// How long after the measured span the probes written within it may still arrive; one later is counted as lost.
const PROBE_GRACE: Duration = Duration::from_secs(5);
/// How long the session may take to reach the direct path, from its start and again from the offer: what production allows from
/// offer to channel-open.
const SETUP_BOUND: Duration = Duration::from_millis(crate::transport::consts::NEGOTIATION_TIMEOUT_MS);

/// One network the user's phone reaches the PC over. `rtt_ms` is the round trip the shim adds; a reordered datagram is
/// held `reorder_ms` longer than the rest.
#[derive(Clone, Copy, Debug)]
pub(super) struct Impairment {
    pub name: &'static str,
    pub rtt_ms: f64,
    pub loss: f64,
    pub reorder: f64,
    pub reorder_ms: f64,
    pub link: Link,
}

/// What a real link adds to delay and single losses. All zero: datagrams cross as fast as they come.
#[derive(Clone, Copy, Debug)]
pub(super) struct Link {
    /// Mbit/s each way; 0: no limit.
    pub mbit: f64,
    /// What the link's buffer holds, in ms of its rate; a datagram that finds it full is dropped.
    pub queue_ms: f64,
    /// The mean length of a run of lost datagrams (the share lost stays `loss`); 1 and below: each by its own.
    pub burst: f64,
    /// The rate falls to this share of `mbit` for the last three of every eight seconds; 0: it never does.
    pub dip: f64,
}

const OPEN: Link = Link { mbit: 0.0, queue_ms: 0.0, burst: 0.0, dip: 0.0 };
const LTE: Link = Link { mbit: 30.0, queue_ms: 100.0, burst: 0.0, dip: 0.0 };

/// The links one file is timed on. `0.1%` is what the losses and the windows of a phone's session in daemon.log amount to.
const FILE_LINKS: [Impairment; 7] = [
    Impairment { name: "lossless 60ms 30Mbit", rtt_ms: 60.0, loss: 0.0, reorder: 0.0, reorder_ms: 0.0, link: LTE },
    Impairment { name: "lte 60ms 1% 30Mbit", rtt_ms: 60.0, loss: 0.01, reorder: 0.005, reorder_ms: 15.0, link: LTE },
    Impairment { name: "lte 60ms 0.1% 30Mbit", rtt_ms: 60.0, loss: 0.001, reorder: 0.0, reorder_ms: 0.0, link: LTE },
    Impairment {
        name: "wifi 5ms 0.5% 100Mbit",
        rtt_ms: 5.0,
        loss: 0.005,
        reorder: 0.01,
        reorder_ms: 3.0,
        link: Link { mbit: 100.0, queue_ms: 50.0, burst: 0.0, dip: 0.0 },
    },
    Impairment { name: "lte 60ms 1% in bursts of 8", rtt_ms: 60.0, loss: 0.01, reorder: 0.005, reorder_ms: 15.0, link: Link { burst: 8.0, ..LTE } },
    Impairment { name: "lte 60ms 0.1% falling to 6Mbit", rtt_ms: 60.0, loss: 0.001, reorder: 0.0, reorder_ms: 0.0, link: Link { dip: 0.2, ..LTE } },
    Impairment { name: "lte 60ms 0.1% reordered 2%", rtt_ms: 60.0, loss: 0.001, reorder: 0.02, reorder_ms: 15.0, link: LTE },
];

pub(super) const MATRIX: [Impairment; 10] = [
    Impairment { name: "lan 1ms 0%", rtt_ms: 1.0, loss: 0.0, reorder: 0.0, reorder_ms: 0.0, link: OPEN },
    Impairment { name: "wifi 5ms 0.5%", rtt_ms: 5.0, loss: 0.005, reorder: 0.01, reorder_ms: 3.0, link: OPEN },
    Impairment { name: "wifi 5ms 2%", rtt_ms: 5.0, loss: 0.02, reorder: 0.01, reorder_ms: 3.0, link: OPEN },
    Impairment { name: "cell 60ms 1%", rtt_ms: 60.0, loss: 0.01, reorder: 0.005, reorder_ms: 15.0, link: OPEN },
    Impairment { name: "poor 150ms 3%", rtt_ms: 150.0, loss: 0.03, reorder: 0.005, reorder_ms: 30.0, link: OPEN },
    Impairment { name: "cell 60ms 0%", rtt_ms: 60.0, loss: 0.0, reorder: 0.0, reorder_ms: 0.0, link: OPEN },
    Impairment { name: "lte 60ms 0.5% 30Mbit", rtt_ms: 60.0, loss: 0.005, reorder: 0.0, reorder_ms: 0.0, link: Link { queue_ms: 200.0, ..LTE } },
    Impairment { name: "lte 60ms 0.5% 100Mbit", rtt_ms: 60.0, loss: 0.005, reorder: 0.0, reorder_ms: 0.0, link: Link { mbit: 100.0, queue_ms: 200.0, ..LTE } },
    Impairment { name: "wifi 10ms 0.5% 300Mbit", rtt_ms: 10.0, loss: 0.005, reorder: 0.0, reorder_ms: 0.0, link: Link { mbit: 300.0, ..LTE } },
    Impairment { name: "relay 150ms 0% 50Mbit", rtt_ms: 150.0, loss: 0.0, reorder: 0.0, reorder_ms: 0.0, link: Link { mbit: 50.0, queue_ms: 200.0, ..LTE } },
];

/// Receive and send buffer of every loopback socket in the bench: a burst of a full congestion window (megabytes) fits, so
/// the shim's dice are the only loss. With the system's default (64 KiB here) a 0% row lost tens of datagrams per second
/// at the sockets.
const SOCKET_BUFFER_BYTES: usize = 16 * 1024 * 1024;

fn size_buffers(socket: &UdpSocket) {
    let socket = socket2::SockRef::from(socket);
    socket.set_recv_buffer_size(SOCKET_BUFFER_BYTES).unwrap();
    socket.set_send_buffer_size(SOCKET_BUFFER_BYTES).unwrap();
}

/// The crate's Tokio runtime with every UDP socket's buffers sized by [`size_buffers`].
#[derive(Debug)]
struct BigBuffers(webrtc::runtime::TokioRuntime);

impl webrtc::runtime::Runtime for BigBuffers {
    fn spawn(&self, future: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>) -> Box<dyn webrtc::runtime::JoinHandle> {
        self.0.spawn(future)
    }

    fn spawn_reactor(&self, size: usize, future: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>) -> Box<dyn webrtc::runtime::JoinHandle> {
        self.0.spawn_reactor(size, future)
    }

    fn wrap_udp_socket(&self, socket: UdpSocket) -> std::io::Result<Arc<dyn webrtc::runtime::AsyncUdpSocket>> {
        size_buffers(&socket);
        self.0.wrap_udp_socket(socket)
    }

    fn wrap_tcp_listener(&self, listener: std::net::TcpListener) -> std::io::Result<Arc<dyn webrtc::runtime::AsyncTcpListener>> {
        self.0.wrap_tcp_listener(listener)
    }

    fn connect_tcp<'a>(
        &'a self,
        remote_addr: SocketAddr,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<Arc<dyn webrtc::runtime::AsyncTcpStream>>> + Send + 'a>> {
        self.0.connect_tcp(remote_addr)
    }

    fn resolve_host<'a>(&'a self, host: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<Vec<SocketAddr>>> + Send + 'a>> {
        self.0.resolve_host(host)
    }

    fn now(&self) -> Instant {
        self.0.now()
    }

    fn sleep(&self, duration: Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        self.0.sleep(duration)
    }

    fn interval(&self, period: Duration) -> Box<dyn webrtc::runtime::AsyncInterval> {
        self.0.interval(period)
    }

    fn block_on(&self, future: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + '_>>) {
        self.0.block_on(future)
    }

    fn yield_now(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        self.0.yield_now()
    }

    fn name(&self) -> &'static str {
        self.0.name()
    }
}

/// xorshift64*: the same impairment sequence on every run of a row.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[derive(Default, Debug, Clone, Copy)]
struct ShimCounts {
    down: u64,
    down_dropped: u64,
    up: u64,
    up_dropped: u64,
}

/// Two loopback sockets: `desktop_side` is the phone's address as the desktop is told it, `phone_side` the desktop's as
/// the phone is told it. A datagram in on one leaves by the other once its delay is up; the delivery thread spins, so a
/// 0.5 ms delay is 0.5 ms and not a timer tick.
struct Shim {
    desktop_side: SocketAddr,
    phone_side: SocketAddr,
    desktop: Arc<Mutex<Option<SocketAddr>>>,
    phone: Arc<Mutex<Option<SocketAddr>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<ShimCounts>>,
}

impl Shim {
    fn start(path: Impairment, seed: u64) -> Self {
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        for socket in [&a, &b] {
            socket.set_nonblocking(true).unwrap();
            size_buffers(socket);
        }
        let (desktop_side, phone_side) = (a.local_addr().unwrap(), b.local_addr().unwrap());
        let desktop = Arc::new(Mutex::new(None));
        let phone = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (desktop, phone, stop) = (Arc::clone(&desktop), Arc::clone(&phone), Arc::clone(&stop));
            std::thread::Builder::new().name("bulk-bench-shim".to_owned()).spawn(move || shim_loop(path, seed, a, b, desktop, phone, stop)).unwrap()
        };
        Self { desktop_side, phone_side, desktop, phone, stop, thread: Some(thread) }
    }

    fn finish(mut self) -> ShimCounts {
        self.stop.store(true, Ordering::Release);
        self.thread.take().map(|thread| thread.join().unwrap()).unwrap_or_default()
    }
}

impl Drop for Shim {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[allow(clippy::too_many_arguments)]
fn shim_loop(
    path: Impairment,
    seed: u64,
    desktop_side: UdpSocket,
    phone_side: UdpSocket,
    desktop: Arc<Mutex<Option<SocketAddr>>>,
    phone: Arc<Mutex<Option<SocketAddr>>>,
    stop: Arc<AtomicBool>,
) -> ShimCounts {
    // (due, order, toward the phone, datagram)
    let mut held: BinaryHeap<Reverse<(Instant, u64, bool, Vec<u8>)>> = BinaryHeap::new();
    let mut dice = Dice(seed.max(1));
    let mut counts = ShimCounts::default();
    let mut order = 0u64;
    let mut buf = vec![0u8; 65_536];
    let one_way = Duration::from_secs_f64(path.rtt_ms / 2_000.0);
    let extra = Duration::from_secs_f64(path.reorder_ms / 1_000.0);
    let started = Instant::now();
    // When the link has sent all it took so far, and whether a run of losses goes on; up, down.
    let (mut free, mut losing) = ([started; 2], [false; 2]);
    while !stop.load(Ordering::Acquire) {
        let mut busy = false;
        for (socket, down) in [(&desktop_side, true), (&phone_side, false)] {
            while let Ok((n, _from)) = socket.recv_from(&mut buf) {
                busy = true;
                let (sent, dropped) = if down { (&mut counts.down, &mut counts.down_dropped) } else { (&mut counts.up, &mut counts.up_dropped) };
                *sent += 1;
                let run = path.link.burst.max(1.0);
                let lost = &mut losing[usize::from(down)];
                *lost = if *lost && run > 1.0 { dice.roll() >= 1.0 / run } else { dice.roll() < path.loss / run };
                if *lost {
                    *dropped += 1;
                    continue;
                }
                let mut leaves = Instant::now();
                if path.link.mbit > 0.0 {
                    let low = path.link.dip > 0.0 && started.elapsed().as_secs_f64() % 8.0 >= 5.0;
                    let rate = path.link.mbit * 1e6 / 8.0 * if low { path.link.dip } else { 1.0 };
                    let free = &mut free[usize::from(down)];
                    if free.saturating_duration_since(leaves).as_secs_f64() * 1_000.0 > path.link.queue_ms {
                        *dropped += 1;
                        continue;
                    }
                    leaves = leaves.max(*free) + Duration::from_secs_f64(n as f64 / rate);
                    *free = leaves;
                }
                let delay = if dice.roll() < path.reorder { one_way + extra } else { one_way };
                order += 1;
                held.push(Reverse((leaves + delay, order, down, buf[..n].to_vec())));
            }
        }
        let now = Instant::now();
        while held.peek().is_some_and(|Reverse((due, ..))| *due <= now) {
            let Some(Reverse((_, _, down, datagram))) = held.pop() else { break };
            busy = true;
            let (socket, to) = if down { (&phone_side, *phone.lock().unwrap()) } else { (&desktop_side, *desktop.lock().unwrap()) };
            if let Some(to) = to {
                let _ = socket.send_to(&datagram, to);
            }
        }
        if !busy {
            std::thread::yield_now();
        }
    }
    counts
}

/// `candidate` with its loopback UDP host address replaced by `port`, and the address it named; `None` for anything else.
fn through_shim(candidate: &str, port: u16) -> Option<(String, SocketAddr)> {
    let mut parts: Vec<String> = candidate.split_whitespace().map(str::to_owned).collect();
    if parts.len() < 8 || !parts[2].eq_ignore_ascii_case("udp") || parts[4] != "127.0.0.1" || parts[7] != "host" {
        return None;
    }
    let real: SocketAddr = format!("127.0.0.1:{}", parts[5]).parse().ok()?;
    parts[5] = port.to_string();
    Some((parts.join(" "), real))
}

/// `sdp` without the candidates gathered into it, and how many there were: every candidate goes through the shim, trickled, so no
/// pair can bypass it.
fn without_candidates(sdp: &str) -> (String, usize) {
    let kept: Vec<&str> = sdp.split_inclusive('\n').filter(|line| !line.starts_with("a=candidate:")).collect();
    let removed = sdp.split_inclusive('\n').count() - kept.len();
    (kept.concat(), removed)
}

/// The desktop's peer: loopback sockets with the bench's buffers, no mDNS, its counters read every [`STATS_INTERVAL`].
fn desktop_config(ice_servers: Vec<super::config::IceServer>) -> PeerConfig {
    let mut config = PeerConfig::new(ice_servers);
    config.udp_bind = vec!["127.0.0.1:0".to_owned()];
    config.include_loopback = true;
    config.hooks.mdns_socket = Some(|| Err(std::io::Error::from(std::io::ErrorKind::HostUnreachable)));
    config.hooks.stats_interval = Some(STATS_INTERVAL);
    config.hooks.runtime = Some(Arc::new(BigBuffers(webrtc::runtime::TokioRuntime)));
    config
}

struct Phone {
    pc: Arc<dyn PeerConnection>,
    events: mpsc::UnboundedReceiver<PhoneEvent>,
}

async fn phone() -> Phone {
    let (tx, events) = mpsc::unbounded_channel();
    let settings = SettingEngineBuilder::new()
        .with_include_loopback_candidate(true)
        .with_multicast_dns_mode(MulticastDnsMode::Disabled)
        .with_sctp_max_receive_buffer_size(PHONE_RECEIVE_WINDOW)
        .build();
    let pc: Arc<dyn PeerConnection> = Arc::new(
        PeerConnectionBuilder::new()
            .with_configuration(RTCConfigurationBuilder::new().build())
            .with_setting_engine(settings)
            .with_handler(Arc::new(super::tests::PhoneHandler { tx }))
            .with_runtime(Arc::new(BigBuffers(webrtc::runtime::TokioRuntime)))
            .with_udp_addrs(vec!["127.0.0.1:0".to_owned()])
            .build()
            .await
            .unwrap(),
    );
    Phone { pc, events }
}

/// What the phone saw of the app channel: when each message arrived and its size.
type Arrivals = mpsc::UnboundedReceiver<(Instant, usize)>;

/// Each of the desktop's control probes as it reached the phone: when, the stamp it carried and how long it took, in
/// microseconds.
type Probes = mpsc::UnboundedReceiver<(Instant, u64, u64)>;

/// Reads the app channel, acks on `control` as the phone's transport does: after [`ACK_ELICITING_THRESHOLD`] records,
/// or [`MAX_ACK_DELAY_MS`] after the first one not yet acked. Reads the control channel too: each message there is a probe
/// stamped with the microseconds since `epoch` it was handed to the carrier.
fn phone_reader(app: Arc<dyn DataChannel>, control: Arc<dyn DataChannel>, epoch: Instant) -> (Arrivals, Probes) {
    let (tx, arrivals) = mpsc::unbounded_channel();
    let (probe_tx, probes) = mpsc::unbounded_channel();
    let probe_channel = Arc::clone(&control);
    tokio::spawn(async move {
        while let Some(event) = probe_channel.poll().await {
            if let DataChannelEvent::OnMessage(message) = event {
                let sent = u64::from_be_bytes(message.data[..8].try_into().unwrap());
                let _ = probe_tx.send((Instant::now(), sent, (epoch.elapsed().as_micros() as u64).saturating_sub(sent)));
            }
        }
    });
    tokio::spawn(async move {
        let (mut through, mut unacked, mut deadline) = (0u64, 0u64, None::<tokio::time::Instant>);
        loop {
            let event = tokio::select! {
                event = app.poll() => event,
                () = async { tokio::time::sleep_until(deadline.unwrap()).await }, if deadline.is_some() => {
                    deadline = None;
                    unacked = 0;
                    if control.send(BytesMut::from(&through.to_be_bytes()[..])).await.is_err() {
                        return;
                    }
                    continue;
                }
            };
            let Some(event) = event else { return };
            let DataChannelEvent::OnMessage(message) = event else { continue };
            let _ = tx.send((Instant::now(), message.data.len()));
            through = u64::from_be_bytes(message.data[..8].try_into().unwrap());
            unacked += 1;
            if unacked >= ACK_ELICITING_THRESHOLD {
                deadline = None;
                unacked = 0;
                if control.send(BytesMut::from(&through.to_be_bytes()[..])).await.is_err() {
                    return;
                }
            } else if deadline.is_none() {
                deadline = Some(tokio::time::Instant::now() + Duration::from_millis(MAX_ACK_DELAY_MS));
            }
        }
    });
    (arrivals, probes)
}

/// The desktop's side of the session's accounting (`session.rs` `Peer::load`, the sender's window).
#[derive(Default)]
struct Desktop {
    queued: usize,
    buffered: [usize; 2],
    next: u64,
    /// Charge of each record not yet acked, by sequence.
    outstanding: std::collections::VecDeque<(u64, usize)>,
    window: usize,
    /// The carrier's last `Window`: bulk is written only while the app channel holds at most this (the coordinator's
    /// admission); `None`, before or without a report.
    bulk_bound: Option<usize>,
}

impl Desktop {
    fn fill(&mut self, carrier: &CarrierConnection, payload: &[u8]) {
        let charge = record_charge(MAX_MESSAGE_BYTES);
        while self.queued + self.buffered[0] + self.buffered[1] + MAX_MESSAGE_BYTES <= BUFFER_HIGH_BYTES - CONTROL_RESERVE_BYTES
            && self.bulk_bound.is_none_or(|bound| self.queued + self.buffered[CarrierChannel::App as usize] <= bound)
            && self.window + charge <= BULK_OUTSTANDING_BYTES
        {
            self.next += 1;
            let mut data = payload.to_vec();
            data[..8].copy_from_slice(&self.next.to_be_bytes());
            self.queued += data.len();
            self.window += charge;
            self.outstanding.push_back((self.next, charge));
            carrier.send(vec![CarrierItem { channel: CarrierChannel::App, data: Bytes::from(data) }]);
        }
    }

    fn acked(&mut self, through: u64) {
        while self.outstanding.front().is_some_and(|(sequence, _)| *sequence <= through) {
            let (_, charge) = self.outstanding.pop_front().unwrap();
            self.window -= charge;
        }
    }
}

pub(super) struct Row {
    pub path: Impairment,
    pub mb_per_s: f64,
    pub stalls: usize,
    pub longest_stall_ms: u128,
    pub sctp: Option<SctpStats>,
    /// The congestion window's mean over the measured span, from the samples.
    pub mean_cwnd: f64,
    pub min_cwnd: u32,
    pub shim: ShimSummary,
    /// How long a control message the desktop wrote during the measured span took to reach the phone, in ms, at the 50th
    /// and 95th percentile and the longest; infinite where the probes at that rank never arrived.
    pub control_ms: [f64; 3],
    /// Probes written during the measured span, and how many of them arrived.
    pub probes_sent: usize,
    pub probes_arrived: usize,
    /// What the association held unsent (`bytes_pending`), mean over the samples of the measured span.
    pub mean_pending: f64,
}

#[derive(Debug)]
pub(super) struct ShimSummary {
    pub down_loss: f64,
    pub up_loss: f64,
}

pub(super) async fn run_direct(path: Impairment, seed: u64) -> Row {
    let shim = Shim::start(path, seed);
    let (carrier, mut events) = CarrierConnection::spawn(desktop_config(vec![]));
    let mut phone = phone().await;
    carrier.offer(false);

    let mut channels: Vec<(String, Arc<dyn DataChannel>)> = Vec::new();
    let mut opened = false;
    let mut arrivals = None;
    let mut bulk_bound = None;
    let epoch = Instant::now();
    mixdog_rt::time::timeout(SETUP_BOUND, async {
        while arrivals.is_none() {
            tokio::select! {
                Some(event) = events.recv() => match event {
                    CarrierEvent::Offer { sdp } => {
                        phone.pc.set_remote_description(RTCSessionDescription::offer(sdp).unwrap()).await.unwrap();
                        let answer = phone.pc.create_answer(None).await.unwrap();
                        phone.pc.set_local_description(answer).await.unwrap();
                        carrier.answer(phone.pc.local_description().await.unwrap().sdp);
                    }
                    CarrierEvent::Candidate { candidate: Some(candidate), .. } => {
                        if let Some((line, real)) = through_shim(&candidate.candidate, shim.phone_side.port()) {
                            *shim.desktop.lock().unwrap() = Some(real);
                            let _ = phone.pc.add_ice_candidate(Candidate { candidate: line, ..candidate }.into_init()).await;
                        }
                    }
                    CarrierEvent::Open { .. } => opened = true,
                    CarrierEvent::Window { bulk_bound: bound } => bulk_bound = Some(bound),
                    CarrierEvent::Failed(fault) => panic!("carrier failed: {fault}"),
                    _ => {}
                },
                Some(event) = phone.events.recv() => match event {
                    PhoneEvent::Candidate(init) => {
                        if let Some((line, real)) = through_shim(&init.candidate, shim.desktop_side.port()) {
                            *shim.phone.lock().unwrap() = Some(real);
                            carrier.candidate(Some(Candidate::from_init(webrtc::peer_connection::RTCIceCandidateInit { candidate: line, ..init })));
                        }
                    }
                    PhoneEvent::Channel(channel) => channels.push((channel.label().await.unwrap(), channel)),
                    PhoneEvent::Track(_) => {}
                },
            }
            if opened && channels.len() == 2 {
                let get = |label: &str| channels.iter().find(|(l, _)| l == label).map(|(_, c)| Arc::clone(c)).unwrap();
                arrivals = Some(phone_reader(get(TRANSPORT_CHANNEL_LABEL), get(TRANSPORT_CONTROL_CHANNEL_LABEL), epoch));
            }
        }
    })
    .await
    .expect("the carrier opens through the shim within the bound");
    let (mut arrivals, mut probes) = arrivals.unwrap();
    let mut probe = tokio::time::interval(PROBE_INTERVAL);
    // Each probe written within the measured span, by its stamp, and its delay once it arrived.
    let mut written: std::collections::HashMap<u64, Option<u64>> = std::collections::HashMap::new();

    let payload = vec![0x5a; MAX_MESSAGE_BYTES];
    let mut desktop = Desktop { bulk_bound, ..Desktop::default() };
    desktop.fill(&carrier, &payload);
    let started = Instant::now();
    let (from, until) = (started + WARM_UP, started + WARM_UP + MEASURE);
    let (mut bytes, mut last, mut stalls, mut longest) = (0usize, None::<Instant>, 0usize, Duration::ZERO);
    let mut sctp: SctpStats;
    let (mut cwnd_sum, mut cwnd_samples, mut min_cwnd, mut pending_sum) = (0f64, 0u64, u32::MAX, 0f64);
    let (mut ending, mut grace_over) = (false, false);
    loop {
        tokio::select! {
            Some(event) = events.recv() => match event {
                CarrierEvent::Sent { channel, bytes: sent, buffered_amount } => {
                    desktop.queued = desktop.queued.saturating_sub(sent);
                    desktop.buffered[channel as usize] = buffered_amount;
                }
                CarrierEvent::Buffered { channel, buffered_amount } => desktop.buffered[channel as usize] = buffered_amount,
                CarrierEvent::Window { bulk_bound } => desktop.bulk_bound = Some(bulk_bound),
                CarrierEvent::Message { channel: CarrierChannel::Control, data } => desktop.acked(u64::from_be_bytes(data[..8].try_into().unwrap())),
                CarrierEvent::PairRtt { sctp: Some(stats), .. } => {
                    let now = Instant::now();
                    if now >= from && now <= until {
                        cwnd_sum += f64::from(stats.cwnd);
                        pending_sum += stats.bytes_pending as f64;
                        cwnd_samples += 1;
                        min_cwnd = min_cwnd.min(stats.cwnd);
                    }
                    sctp = stats;
                    if ending && (grace_over || written.values().all(Option::is_some)) {
                        break;
                    }
                }
                CarrierEvent::Failed(fault) => panic!("carrier failed: {fault}"),
                _ => {}
            },
            Some((at, len)) = arrivals.recv() => {
                if at >= from && at <= until {
                    bytes += len;
                    if let Some(last) = last {
                        let gap = at - last;
                        if gap > STALL {
                            stalls += 1;
                        }
                        longest = longest.max(gap);
                    }
                    last = Some(at);
                }
            }
            Some((_, stamp, delay)) = probes.recv() => {
                if let Some(arrived) = written.get_mut(&stamp) {
                    *arrived = Some(delay);
                }
            }
            _ = probe.tick(), if !ending => {
                let stamp = epoch.elapsed().as_micros() as u64;
                let now = Instant::now();
                if now >= from && now <= until {
                    written.insert(stamp, None);
                }
                desktop.queued += 8;
                carrier.send(vec![CarrierItem { channel: CarrierChannel::Control, data: Bytes::copy_from_slice(&stamp.to_be_bytes()) }]);
            }
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(until)), if !ending => ending = true,
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(until + PROBE_GRACE)), if !grace_over => grace_over = true,
        }
        // The bulk keeps flowing while the last probes are awaited, so they arrive under the load they were written in.
        desktop.fill(&carrier, &payload);
    }
    drop(carrier);
    let _ = phone.pc.close().await;
    let counts = shim.finish();
    let mut delays: Vec<u64> = written.values().map(|delay| delay.unwrap_or(u64::MAX)).collect();
    delays.sort_unstable();
    let control_ms = |q: f64| {
        delays.get(((delays.len() as f64 - 1.0) * q).round() as usize).map_or(f64::NAN, |us| if *us == u64::MAX { f64::INFINITY } else { *us as f64 / 1_000.0 })
    };
    Row {
        control_ms: [control_ms(0.5), control_ms(0.95), control_ms(1.0)],
        probes_sent: written.len(),
        probes_arrived: written.values().filter(|delay| delay.is_some()).count(),
        mean_pending: if cwnd_samples > 0 { pending_sum / cwnd_samples as f64 } else { 0.0 },
        path,
        mb_per_s: bytes as f64 / MEASURE.as_secs_f64() / 1e6,
        stalls,
        longest_stall_ms: longest.as_millis(),
        sctp: Some(sctp),
        mean_cwnd: if cwnd_samples > 0 { cwnd_sum / cwnd_samples as f64 } else { 0.0 },
        min_cwnd: if min_cwnd == u32::MAX { 0 } else { min_cwnd },
        shim: ShimSummary { down_loss: counts.down_dropped as f64 / counts.down.max(1) as f64, up_loss: counts.up_dropped as f64 / counts.up.max(1) as f64 },
    }
}

pub(super) fn print_header() {
    println!(
        "| path | MB/s | stalls>200ms | longest gap ms | control p50/p95/max ms | probes arrived/sent | mean unsent KiB | rtx | fast-rtx | t3 | mean cwnd KiB | min cwnd KiB | end cwnd KiB | ssthresh KiB | rwnd KiB | rto ms | srtt ms | shim loss down/up |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
}

pub(super) fn print_row(row: &Row) {
    let s = row.sctp.unwrap_or_default();
    let [p50, p95, max] = row.control_ms.map(|ms| if ms.is_infinite() { "lost".to_owned() } else { format!("{ms:.0}") });
    println!(
        "| {} | {:.2} | {} | {} | {p50}/{p95}/{max} | {}/{} | {:.0} | {} | {} | {} | {:.0} | {:.1} | {:.0} | {:.0} | {:.0} | {} | {} | {:.2}%/{:.2}% |",
        row.path.name,
        row.mb_per_s,
        row.stalls,
        row.longest_stall_ms,
        row.probes_arrived,
        row.probes_sent,
        row.mean_pending / 1024.0,
        s.retransmits,
        s.fast_retransmits,
        s.timeouts,
        row.mean_cwnd / 1024.0,
        f64::from(row.min_cwnd) / 1024.0,
        f64::from(s.cwnd) / 1024.0,
        f64::from(s.ssthresh) / 1024.0,
        f64::from(s.rwnd) / 1024.0,
        s.rto_ms,
        s.srtt_ms,
        row.shim.down_loss * 100.0,
        row.shim.up_loss * 100.0
    );
}

/// The relay path: the desktop's real [`TransportSession`] (records split, sealed and windowed as in production, written by
/// its relay writer), a pipe that hands each relay frame to the phone `rtt / 2` later and each of the phone's frames back
/// the same, and a phone that takes the records into the transport's own [`Receiver`] and acks as it says. The relay's
/// sockets are TCP, so the pipe loses nothing; its rate is not limited, so the row is what the transport's own window, ack
/// cadence and writer allow at that round trip.
/// `relay 2ms` is no network at all: what the desktop's side produces per second in this (unoptimized) build.
pub(super) const RELAY_ROUND_TRIPS: [(&str, f64); 3] = [("relay 2ms", 2.0), ("relay 80ms", 80.0), ("relay 200ms", 200.0)];

struct NoSources;

#[async_trait::async_trait]
impl crate::media::MediaSources for NoSources {
    async fn gallery(&self, _: &str, _: &str) -> Result<Option<Box<dyn crate::media::ByteSource>>, crate::media::SourceFailure> {
        Ok(None)
    }

    async fn download(&self, _: &str, _: &str) -> Option<Box<dyn crate::media::ByteSource>> {
        None
    }
}

type Pipe = mpsc::UnboundedSender<(tokio::time::Instant, Vec<u8>)>;

struct RelayEnv {
    to_phone: Pipe,
    one_way: Duration,
}

impl crate::transport::session::SessionEnv for RelayEnv {
    fn relay_write(&self, _: &str, message: Vec<u8>) -> futures::future::BoxFuture<'static, bool> {
        let _ = self.to_phone.send((tokio::time::Instant::now() + self.one_way, message));
        Box::pin(async { true })
    }

    fn deliver(&self, _: &str, _: String) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn ended(&self, _: &str, reason: &str) {
        panic!("the session ended: {reason}");
    }

    fn resolve_ice(&self) -> futures::future::BoxFuture<'static, Vec<super::config::IceServer>> {
        Box::pin(std::future::pending())
    }

    fn ice_in_hand(&self) -> Option<Vec<super::config::IceServer>> {
        None
    }

    fn live(&self, _: &str) {}

    fn background(&self, _: &str) {}

    fn media_sources(&self) -> Arc<dyn crate::media::MediaSources> {
        Arc::new(NoSources)
    }

    fn pack_lane(&self) -> mixdog_rt::CpuBulk {
        mixdog_rt::testing::tokens().cpu_bulk
    }
}

/// A download reply as the core writes one: 1 MiB of file bytes, base64 in JSON.
fn download_reply() -> String {
    format!(r#"{{"id":1,"result":{{"data":"{}"}}}}"#, file_bytes(1024 * 1024))
}

/// `len` bytes of a file that does not compress, in standard base64.
fn file_bytes(len: usize) -> String {
    use base64::Engine;
    let mut dice = Dice(0x51_7cc1_b727_220a);
    let bytes: Vec<u8> = (0..len).map(|_| (dice.roll() * 256.0) as u8).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The phone's download reads one page per `transfer/readRange` call and keeps this many in flight
/// (`apps/desktop/src/renderer/remote-protocol-files.ts` `DOWNLOAD_RPC_PAGE_BYTES`, `DOWNLOAD_RPC_PAGES_IN_FLIGHT`).
const DOWNLOAD_PAGE_BYTES: usize = 180 * 1024;
const DOWNLOAD_PAGES_IN_FLIGHT: u64 = 6;

pub(super) async fn run_relay(name: &'static str, rtt_ms: f64) -> (&'static str, f64, usize, u128) {
    use crate::e2ee::Challenge;
    use crate::e2ee::ClientHandshakeOptions;
    use crate::e2ee::ControlLane;
    use crate::e2ee::ServerIdentity;
    use crate::transport::frame::Message;

    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&["binaryFrames", "transportWebrtc", "mediaE2ee", "binaryRecords", "deflate"]);
    let options = ClientHandshakeOptions { transport: true, binary_records: true, ..Default::default() };
    let (hello, mut phone) = crate::e2ee::create_client_handshake(&identity.pairing(), &challenge, options).unwrap();
    let pc = crate::e2ee::accept_client_hello(&identity, &challenge, &hello).unwrap();
    let ready = serde_json::json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation().unwrap() });
    phone.confirm_handshake(&ready).unwrap();

    let one_way = Duration::from_secs_f64(rtt_ms / 2_000.0);
    let (to_phone, mut at_phone) = mpsc::unbounded_channel();
    let (to_desktop, mut at_desktop) = mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
    let session =
        crate::transport::session::TransportSession::open(Arc::new(RelayEnv { to_phone, one_way }), "client-1", "cred-1".to_owned(), challenge.challenge(), pc);
    session.send(&ready.to_string(), false).await.unwrap();

    let desktop_in = {
        let session = Arc::clone(&session);
        tokio::spawn(async move {
            while let Some((due, message)) = at_desktop.recv().await {
                tokio::time::sleep_until(due).await;
                session.receive_relay(&message);
            }
        })
    };
    let (arrived, mut arrivals) = mpsc::unbounded_channel::<(Instant, usize)>();
    let phone_task = tokio::spawn(async move {
        let started = Instant::now();
        let mut receiver = crate::transport::receiver::Receiver::new();
        let mut tick = tokio::time::interval(Duration::from_millis(5));
        loop {
            tokio::select! {
                next = at_phone.recv() => {
                    let Some((due, raw)) = next else { return };
                    tokio::time::sleep_until(due).await;
                    let now = started.elapsed().as_millis() as u64;
                    if let Ok(Message::Record(record)) = crate::transport::frame::decode_message(&raw) {
                        receiver.accept(&record, now);
                        while let Some((sequence, len)) = receiver.next().map(|(sequence, bytes)| (sequence, bytes.len())) {
                            receiver.commit(sequence, now).unwrap();
                            let _ = arrived.send((Instant::now(), len));
                        }
                    }
                }
                _ = tick.tick() => {}
            }
            let now = started.elapsed().as_millis() as u64;
            if let Some(ack) = receiver.ack_due(now) {
                let sealed = phone.seal_control(crate::transport::control::ack_json(ack.through, &ack.ranges).as_bytes(), &ControlLane::Relay).unwrap();
                let message = crate::transport::frame::encode_control(&sealed).unwrap();
                receiver.ack_sent(ack.through);
                let _ = to_desktop.send((tokio::time::Instant::now() + one_way, message));
            }
        }
    });

    let reply = download_reply();
    let sender = {
        let session = Arc::clone(&session);
        tokio::spawn(async move {
            loop {
                if session.send(&reply, false).await.is_err() {
                    return;
                }
            }
        })
    };
    let started = Instant::now();
    let (from, until) = (started + WARM_UP, started + WARM_UP + MEASURE);
    let (mut bytes, mut last, mut stalls, mut longest) = (0usize, None::<Instant>, 0usize, Duration::ZERO);
    while let Some((at, len)) = arrivals.recv().await {
        if at > until {
            break;
        }
        if at >= from {
            bytes += len;
            if let Some(last) = last {
                let gap = at - last;
                stalls += usize::from(gap > STALL);
                longest = longest.max(gap);
            }
            last = Some(at);
        }
    }
    sender.abort();
    phone_task.abort();
    desktop_in.abort();
    drop(session);
    (name, bytes as f64 / MEASURE.as_secs_f64() / 1e6, stalls, longest.as_millis())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a timing measurement: run by hand on an idle machine"]
async fn bulk_bench_relay() {
    mixdog_rt::testing::tokens();
    println!("| path | MB/s (sealed record bytes) | stalls>200ms | longest gap ms |");
    println!("|---|---|---|---|");
    for (name, rtt_ms) in RELAY_ROUND_TRIPS {
        let (name, mb_per_s, stalls, longest) = run_relay(name, rtt_ms).await;
        println!("| {name} | {mb_per_s:.2} | {stalls} | {longest} |");
    }
}

/// `BULK_BENCH_ROWS` (comma-separated indexes into [`MATRIX`], e.g. `2,4`) runs those rows only.
fn selected_rows() -> impl Iterator<Item = (usize, &'static Impairment)> {
    let rows: Option<Vec<usize>> = std::env::var("BULK_BENCH_ROWS").ok().map(|rows| rows.split(',').map(|row| row.trim().parse().unwrap()).collect());
    MATRIX.iter().enumerate().filter(move |(index, _)| rows.as_ref().is_none_or(|rows| rows.contains(index)))
}

/// Each row with its own seed; see [`selected_rows`].
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a timing measurement: run by hand on an idle machine"]
async fn bulk_bench_direct_matrix() {
    mixdog_rt::testing::tokens();
    print_header();
    for (index, path) in selected_rows() {
        let row = run_direct(*path, 0x9E37_79B9_7F4A_7C15 ^ index as u64).await;
        print_row(&row);
    }
}

/// The direct path end to end: the desktop's real [`TransportSession`] opens its own direct carrier through the shim (the
/// relay, a pipe with no delay, carries the signals and the records before the direct path opens), answers the phone's
/// `transfer/readRange` calls (a few in flight, as a download keeps them) with 1 MiB each, which the session carries as an
/// attached message as it does a real download's, and every [`PROBE_INTERVAL`] sends a small one-record message
/// (`{"probe":n}`, a stand-in for a streaming delta, a call, a cancel). The phone takes the records into the transport's own
/// [`Receiver`](crate::transport::receiver::Receiver), acks and answers pings on the direct control channel as the phone's
/// transport does, and opens only the small records, to find the probes.
struct DirectEnv {
    to_phone: mpsc::UnboundedSender<Vec<u8>>,
    /// The phone's messages as the session hands them to the core.
    delivered: mpsc::UnboundedSender<String>,
}

impl crate::transport::session::SessionEnv for DirectEnv {
    fn relay_write(&self, _: &str, message: Vec<u8>) -> futures::future::BoxFuture<'static, bool> {
        let _ = self.to_phone.send(message);
        Box::pin(async { true })
    }

    fn deliver(&self, _: &str, text: String) -> futures::future::BoxFuture<'static, ()> {
        let _ = self.delivered.send(text);
        Box::pin(async {})
    }

    fn ended(&self, _: &str, reason: &str) {
        panic!("the session ended: {reason}");
    }

    fn resolve_ice(&self) -> futures::future::BoxFuture<'static, Vec<super::config::IceServer>> {
        Box::pin(std::future::pending())
    }

    fn ice_in_hand(&self) -> Option<Vec<super::config::IceServer>> {
        Some(Vec::new())
    }

    fn live(&self, _: &str) {}

    fn background(&self, _: &str) {}

    fn media_sources(&self) -> Arc<dyn crate::media::MediaSources> {
        Arc::new(NoSources)
    }

    fn peer_config(&self, ice_servers: Vec<super::config::IceServer>) -> PeerConfig {
        desktop_config(ice_servers)
    }

    fn pack_lane(&self) -> mixdog_rt::CpuBulk {
        mixdog_rt::testing::tokens().cpu_bulk
    }
}

/// A record under this many sealed bytes is one the phone opens to see whether it is a probe: a probe's record is about a
/// hundred bytes, every part of the download reply tens of KiB.
const SMALL_RECORD_BYTES: usize = 1024;

/// What the phone tells the bench.
enum Seen {
    /// The desktop's offer came.
    Offer,
    /// The first record that came on the direct path: the session carries on it from now on.
    Direct,
    /// A record of the reply, by its sealed bytes, and whether it came on the relay.
    Bulk(Instant, usize, bool),
    /// Probe `n` was delivered.
    Probe(Instant, u64),
    /// The last byte of a [`FileRead`] came.
    Read(Instant),
}

/// Calls made one after another as answers come, `in_flight` at once, before the next step's: `lens` are the bytes each asks for, 0 a
/// call answered with a few fields.
#[derive(Clone)]
struct Step {
    in_flight: usize,
    lens: Vec<usize>,
}

/// One file read by a phone's page.
type FileRead = Vec<Step>;

/// A [`FileRead`] on its way.
#[derive(Default)]
struct Reading {
    steps: std::collections::VecDeque<Step>,
    /// The bytes each call out still waits for.
    out: std::collections::VecDeque<usize>,
}

/// The phone's transport, as much of it as the direct path needs.
struct SessionPhone {
    channel: crate::e2ee::Channel,
    session: Arc<crate::transport::session::TransportSession>,
    pc: Arc<dyn PeerConnection>,
    receiver: crate::transport::receiver::Receiver,
    started: Instant,
    /// The offer read, and the control lane of its connection.
    offer: Option<(crate::transport::signal::SignalRef, crate::e2ee::ControlLane)>,
    control: Option<Arc<dyn DataChannel>>,
    /// Where the direct channels' messages go, in arrival order.
    inputs: mpsc::UnboundedSender<Bytes>,
    seen: mpsc::UnboundedSender<Seen>,
    direct_seen: bool,
    app: Option<Arc<dyn DataChannel>>,
    /// The id of the download's next call.
    calls: u64,
    /// The file being read; `None` for the endless download.
    reading: Option<Reading>,
    /// It reads files ([`FileRead`]), not the endless download.
    files: bool,
    shim_desktop: Arc<Mutex<Option<SocketAddr>>>,
    shim_phone: Arc<Mutex<Option<SocketAddr>>>,
    desktop_side: u16,
    phone_side: u16,
    /// What the setup did, in order, for a setup that fails: told apart from a product negotiation failure by it.
    setup: SetupLog,
}

/// Lines of the setup, each with its time since the session opened.
#[derive(Clone)]
struct SetupLog(Arc<Mutex<Vec<String>>>, Instant);

impl SetupLog {
    fn note(&self, what: impl std::fmt::Display) {
        let line = format!("{:>6} ms  {what}", self.1.elapsed().as_millis());
        self.0.lock().unwrap().push(line);
    }

    fn lines(&self) -> String {
        self.0.lock().unwrap().join("\n")
    }
}

impl SessionPhone {
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Seals `text` for the direct lane once the direct control channel is open, else for the relay.
    async fn send_control(&mut self, text: &str) {
        use crate::transport::frame::encode_control;
        match (&self.control, &self.offer) {
            (Some(control), Some((_, lane))) => {
                let raw = encode_control(&self.channel.seal_control(text.as_bytes(), lane).unwrap()).unwrap();
                let _ = control.send(BytesMut::from(&raw[..])).await;
            }
            _ => {
                let raw = encode_control(&self.channel.seal_control(text.as_bytes(), &crate::e2ee::ControlLane::Relay).unwrap()).unwrap();
                self.session.receive_relay(&raw);
            }
        }
    }

    /// Calls for the next page of the download, on the relay (a pipe with no delay).
    fn call(&mut self) {
        let n = self.calls;
        self.calls += 1;
        let text = format!(r#"{{"id":{n},"method":"transfer/readRange","params":{{}}}}"#);
        let packed = crate::e2ee::pack_plaintext(text.as_bytes(), false).unwrap();
        let crate::e2ee::Sealed::Binary(sealed) = self.channel.seal_packed(&packed, true).unwrap() else { unreachable!() };
        for raw in crate::transport::frame::encode_record(&sealed).unwrap() {
            self.session.receive_relay(&raw);
        }
    }

    /// Asks for `len` bytes over the direct channel, as the page does.
    async fn ask(&mut self, len: usize) {
        let n = self.calls;
        self.calls += 1;
        let text = format!(r#"{{"id":{n},"method":"transfer/readRange","params":{{"len":{len}}}}}"#);
        let packed = crate::e2ee::pack_plaintext(text.as_bytes(), false).unwrap();
        let crate::e2ee::Sealed::Binary(sealed) = self.channel.seal_packed(&packed, true).unwrap() else { unreachable!() };
        for raw in crate::transport::frame::encode_record(&sealed).unwrap() {
            let _ = self.app.as_ref().unwrap().send(BytesMut::from(&raw[..])).await;
        }
    }

    /// `got` bytes of the oldest call out came: the calls the page makes then.
    async fn read_on(&mut self, got: usize) {
        let mut asks = Vec::new();
        {
            let Some(reading) = self.reading.as_mut() else { return };
            if let Some(left) = reading.out.front_mut() {
                *left = left.saturating_sub(got);
                if *left > 0 {
                    return;
                }
                reading.out.pop_front();
            }
            while reading.out.is_empty() && reading.steps.front().is_some_and(|step| step.lens.is_empty()) {
                reading.steps.pop_front();
            }
            match reading.steps.front_mut() {
                None if reading.out.is_empty() => {
                    self.reading = None;
                    let _ = self.seen.send(Seen::Read(Instant::now()));
                    return;
                }
                None => {}
                Some(step) => {
                    while reading.out.len() < step.in_flight && !step.lens.is_empty() {
                        let len = step.lens.remove(0);
                        reading.out.push_back(len.max(1));
                        asks.push(len);
                    }
                }
            }
        }
        for len in asks {
            self.ask(len).await;
        }
    }

    async fn ack(&mut self) {
        if let Some(due) = self.receiver.ack_due(self.now()) {
            self.receiver.ack_sent(due.through);
            self.send_control(&crate::transport::control::ack_json(due.through, &due.ranges)).await;
        }
    }

    async fn message(&mut self, raw: &[u8], direct: bool) {
        use crate::transport::frame::Message;
        match crate::transport::frame::decode_message(raw) {
            Ok(Message::Record(record)) => {
                if direct && !self.direct_seen {
                    self.direct_seen = true;
                    self.setup.note("the first record on the direct path");
                    let _ = self.seen.send(Seen::Direct);
                }
                let now = self.now();
                self.receiver.accept(&record, now);
                while let Some((sequence, bytes)) = self.receiver.next().map(|(sequence, bytes)| (sequence, bytes.to_vec())) {
                    self.receiver.commit(sequence, now).unwrap();
                    if bytes.len() >= SMALL_RECORD_BYTES {
                        let _ = self.seen.send(Seen::Bulk(Instant::now(), bytes.len(), !direct));
                        if self.reading.is_some() {
                            // The page opens what it reads.
                            let _ = self.channel.open(crate::e2ee::Wire::Binary(&bytes)).unwrap();
                            self.read_on(bytes.len()).await;
                        } else if !self.files {
                            // A page came: the download asks for the next.
                            self.call();
                        }
                        continue;
                    }
                    let text = self.channel.open(crate::e2ee::Wire::Binary(&bytes)).unwrap();
                    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&text) else { continue };
                    if let Some(n) = value["probe"].as_u64() {
                        let _ = self.seen.send(Seen::Probe(Instant::now(), n));
                    } else if value["result"]["fields"].is_number() {
                        self.read_on(1).await;
                    }
                }
                self.ack().await;
            }
            Ok(Message::Control { box_bytes }) => {
                let lane = match (&self.offer, direct) {
                    (Some((_, lane)), true) => lane.clone(),
                    _ => crate::e2ee::ControlLane::Relay,
                };
                let Ok(crate::e2ee::ControlOpen::Fresh { value, .. }) = self.channel.open_control(&box_bytes, &lane) else { return };
                let Ok(value) = serde_json::from_slice::<serde_json::Value>(&value) else { return };
                if value["t"] == "ping" {
                    if !self.direct_seen {
                        self.setup.note(format_args!("ping {} on the {} answered", value["id"], if direct { "direct path" } else { "relay" }));
                    }
                    self.send_control(&crate::transport::control::pong_json(value["id"].as_u64().unwrap())).await;
                } else if let Ok(signal) = crate::transport::signal::parse_signal(&value, crate::transport::signal::Role::Desktop) {
                    self.signal(signal).await;
                }
            }
            Err(_) => {}
        }
    }

    async fn signal(&mut self, signal: crate::transport::signal::Signal) {
        use crate::transport::signal::Signal;
        match signal {
            Signal::Offer { at, sdp, .. } => {
                let (sdp, removed) = without_candidates(&sdp);
                self.setup.note(format_args!("offer of {}: {removed} candidates kept out of its SDP", at.connection_id));
                let _ = self.seen.send(Seen::Offer);
                self.pc.set_remote_description(RTCSessionDescription::offer(sdp).unwrap()).await.unwrap();
                let answer = self.pc.create_answer(None).await.unwrap();
                self.pc.set_local_description(answer).await.unwrap();
                let (sdp, removed) = without_candidates(&self.pc.local_description().await.unwrap().sdp);
                self.setup.note(format_args!("answer sent: {removed} candidates kept out of its SDP"));
                let lane = crate::e2ee::ControlLane::direct(at.generation, &at.connection_id).unwrap();
                self.channel.register_control_lane(&lane).unwrap();
                let fingerprints = super::signal::sdp_fingerprints(&sdp).unwrap();
                let answer = Signal::Answer { at: at.clone(), sdp, fingerprints };
                self.offer = Some((at, lane));
                self.send_control(&answer.to_json().to_string()).await;
            }
            Signal::Candidate { candidate: Some(candidate), .. } => match through_shim(&candidate.candidate, self.phone_side) {
                Some((line, real)) => {
                    *self.shim_desktop.lock().unwrap() = Some(real);
                    let added = self.pc.add_ice_candidate(Candidate { candidate: line.clone(), ..candidate }.into_init()).await;
                    self.setup.note(format_args!("desktop candidate through the shim ({real}): {line}: {added:?}"));
                }
                None => self.setup.note(format_args!("desktop candidate not passed (not a loopback UDP host): {}", candidate.candidate)),
            },
            other => self.setup.note(format_args!("signal {other:?}")),
        }
    }

    async fn event(&mut self, event: PhoneEvent) {
        match event {
            PhoneEvent::Candidate(init) => {
                let (Some((line, real)), Some((at, _))) = (through_shim(&init.candidate, self.desktop_side), self.offer.clone()) else {
                    self.setup.note(format_args!("phone candidate not passed (not a loopback UDP host, or before the offer): {}", init.candidate));
                    return;
                };
                self.setup.note(format_args!("phone candidate through the shim ({real}): {line}"));
                *self.shim_phone.lock().unwrap() = Some(real);
                let candidate = Candidate::from_init(webrtc::peer_connection::RTCIceCandidateInit { candidate: line, ..init });
                let signal = crate::transport::signal::Signal::Candidate { at, candidate: Some(candidate) };
                self.send_control(&signal.to_json().to_string()).await;
            }
            PhoneEvent::Channel(channel) => {
                let label = channel.label().await.unwrap();
                self.setup.note(format_args!("channel {label} announced"));
                if label == TRANSPORT_CONTROL_CHANNEL_LABEL {
                    self.control = Some(Arc::clone(&channel));
                } else {
                    self.app = Some(Arc::clone(&channel));
                }
                let (inputs, setup) = (self.inputs.clone(), self.setup.clone());
                tokio::spawn(async move {
                    while let Some(event) = channel.poll().await {
                        match event {
                            DataChannelEvent::OnMessage(message) => {
                                if inputs.send(message.data.freeze()).is_err() {
                                    return;
                                }
                            }
                            DataChannelEvent::OnOpen => setup.note(format_args!("channel {label} open")),
                            DataChannelEvent::OnError => setup.note(format_args!("channel {label} error")),
                            DataChannelEvent::OnClose => setup.note(format_args!("channel {label} closed")),
                            _ => {}
                        }
                    }
                });
            }
            PhoneEvent::Track(_) => {}
        }
    }
}

/// Runs the phone: the relay's messages, the direct channels' and the peer's events, the download once it is told to start
/// and the delayed ack.
async fn run_session_phone(
    mut phone: SessionPhone,
    mut events: mpsc::UnboundedReceiver<PhoneEvent>,
    mut relay: mpsc::UnboundedReceiver<Vec<u8>>,
    mut start: mpsc::UnboundedReceiver<Option<FileRead>>,
) {
    let (inputs, mut direct) = mpsc::unbounded_channel();
    phone.inputs = inputs;
    let mut tick = tokio::time::interval(Duration::from_millis(MAX_ACK_DELAY_MS));
    loop {
        tokio::select! {
            Some(read) = start.recv() => match read {
                None => (0..DOWNLOAD_PAGES_IN_FLIGHT).for_each(|_| phone.call()),
                Some(steps) => {
                    phone.files = true;
                    phone.reading = Some(Reading { steps: steps.into(), ..Reading::default() });
                    phone.read_on(0).await;
                }
            },
            Some(raw) = relay.recv() => phone.message(&raw, false).await,
            Some(raw) = direct.recv() => phone.message(&raw, true).await,
            Some(event) = events.recv() => phone.event(event).await,
            _ = tick.tick() => phone.ack().await,
        }
    }
}

pub(super) struct SessionRow {
    pub path: Impairment,
    pub mb_per_s: f64,
    pub stalls: usize,
    pub longest_stall_ms: u128,
    /// How long a probe took from `send` to its delivery at the phone, in ms: 50th and 95th percentile and the longest,
    /// infinite where the probes at that rank never arrived.
    pub probe_ms: [f64; 3],
    pub probes_sent: usize,
    pub probes_arrived: usize,
    /// Records of the reply that came on the relay after the direct path carried: the direct path failed during the run.
    pub relay_records: usize,
}

/// A session that carries on its direct path through the shim.
struct LiveSession {
    session: Arc<crate::transport::session::TransportSession>,
    phone_pc: Arc<dyn PeerConnection>,
    phone_task: tokio::task::JoinHandle<()>,
    start: mpsc::UnboundedSender<Option<FileRead>>,
    seen: mpsc::UnboundedReceiver<Seen>,
    delivered: mpsc::UnboundedReceiver<String>,
    shim: Shim,
}

async fn open_session(path: Impairment, seed: u64) -> LiveSession {
    use crate::e2ee::Challenge;
    use crate::e2ee::ClientHandshakeOptions;
    use crate::e2ee::ServerIdentity;

    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&["binaryFrames", "transportWebrtc", "mediaE2ee", "binaryRecords", "deflate"]);
    let options = ClientHandshakeOptions { transport: true, binary_records: true, ..Default::default() };
    let (hello, mut channel) = crate::e2ee::create_client_handshake(&identity.pairing(), &challenge, options).unwrap();
    let pc = crate::e2ee::accept_client_hello(&identity, &challenge, &hello).unwrap();
    let ready = serde_json::json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation().unwrap() });
    channel.confirm_handshake(&ready).unwrap();

    let shim = Shim::start(path, seed);
    let (to_phone, relay) = mpsc::unbounded_channel();
    let (delivered_tx, delivered) = mpsc::unbounded_channel();
    let env = DirectEnv { to_phone, delivered: delivered_tx };
    let session = crate::transport::session::TransportSession::open(Arc::new(env), "client-1", "cred-1".to_owned(), challenge.challenge(), pc);
    session.send(&ready.to_string(), false).await.unwrap();
    let Phone { pc: phone_pc, events } = phone().await;
    let (seen_tx, mut seen) = mpsc::unbounded_channel();
    let setup = SetupLog(Arc::default(), Instant::now());
    let phone = SessionPhone {
        channel,
        session: Arc::clone(&session),
        pc: Arc::clone(&phone_pc),
        receiver: crate::transport::receiver::Receiver::new(),
        started: Instant::now(),
        offer: None,
        control: None,
        inputs: mpsc::unbounded_channel().0,
        seen: seen_tx,
        direct_seen: false,
        app: None,
        calls: 1,
        reading: None,
        files: false,
        shim_desktop: Arc::clone(&shim.desktop),
        shim_phone: Arc::clone(&shim.phone),
        desktop_side: shim.desktop_side.port(),
        phone_side: shim.phone_side.port(),
        setup: setup.clone(),
    };
    let (start, start_rx) = mpsc::unbounded_channel();
    let phone_task = tokio::spawn(run_session_phone(phone, events, relay, start_rx));

    // Small records until one comes on the direct path: from then on the session carries on it. The offer has the bound from the
    // session's start, the direct path from the offer.
    let mut deadline = tokio::time::Instant::now() + SETUP_BOUND;
    loop {
        session.send(r#"{"warm":1}"#, false).await.unwrap();
        tokio::select! {
            Some(event) = seen.recv() => match event {
                Seen::Direct => break,
                Seen::Offer => deadline = tokio::time::Instant::now() + SETUP_BOUND,
                _ => {}
            },
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
            () = tokio::time::sleep_until(deadline) => {
                panic!("the session did not carry on the direct path within {SETUP_BOUND:?} ({}); the setup:\n{}", path.name, setup.lines())
            }
        }
    }

    LiveSession { session, phone_pc, phone_task, start, seen, delivered, shim }
}

pub(super) async fn run_session(path: Impairment, seed: u64) -> SessionRow {
    let LiveSession { session, phone_pc, phone_task, start, mut seen, mut delivered, shim } = open_session(path, seed).await;
    // The core answers each call on a task of its own.
    let page: Arc<str> = file_bytes(DOWNLOAD_PAGE_BYTES).into();
    let bulk = {
        let session = Arc::clone(&session);
        tokio::spawn(async move {
            while let Some(text) = delivered.recv().await {
                let Some(id) = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|call| call["id"].as_u64()) else { continue };
                let (session, page) = (Arc::clone(&session), Arc::clone(&page));
                tokio::spawn(async move { session.send(&format!(r#"{{"id":{id},"result":{{"data":"{page}"}}}}"#), false).await });
            }
        })
    };
    let _ = start.send(None);
    let mut probe = tokio::time::interval(PROBE_INTERVAL);
    // When each probe was sent, and whether within the measured span; when each arrived.
    let mut sent: Vec<(Instant, bool)> = Vec::new();
    let mut arrived: std::collections::HashMap<u64, Instant> = std::collections::HashMap::new();
    let started = Instant::now();
    let (from, until) = (started + WARM_UP, started + WARM_UP + MEASURE);
    let (mut bytes, mut last, mut stalls, mut longest, mut relay_records) = (0usize, None::<Instant>, 0usize, Duration::ZERO, 0usize);
    let mut ending = false;
    let waiting = |sent: &[(Instant, bool)], arrived: &std::collections::HashMap<u64, Instant>| {
        sent.iter().enumerate().any(|(n, (_, measured))| *measured && !arrived.contains_key(&(n as u64)))
    };
    loop {
        tokio::select! {
            Some(event) = seen.recv() => match event {
                Seen::Bulk(at, len, on_relay) => {
                    relay_records += usize::from(on_relay);
                    if at >= from && at <= until {
                        bytes += len;
                        if let Some(last) = last {
                            let gap = at - last;
                            stalls += usize::from(gap > STALL);
                            longest = longest.max(gap);
                        }
                        last = Some(at);
                    }
                }
                Seen::Probe(at, n) => {
                    arrived.insert(n, at);
                    if ending && !waiting(&sent, &arrived) {
                        break;
                    }
                }
                Seen::Offer | Seen::Direct | Seen::Read(_) => {}
            },
            _ = probe.tick(), if !ending => {
                let now = Instant::now();
                let n = sent.len();
                sent.push((now, now >= from && now <= until));
                let session = Arc::clone(&session);
                tokio::spawn(async move { session.send(&format!(r#"{{"probe":{n}}}"#), false).await });
            }
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(until)), if !ending => {
                ending = true;
                if !waiting(&sent, &arrived) {
                    break;
                }
            }
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(until + PROBE_GRACE)) => break,
        }
    }
    bulk.abort();
    phone_task.abort();
    let _ = phone_pc.close().await;
    drop(session);
    shim.finish();
    let mut delays: Vec<f64> = sent
        .iter()
        .enumerate()
        .filter(|(_, (_, measured))| *measured)
        .map(|(n, (at, _))| arrived.get(&(n as u64)).map_or(f64::INFINITY, |arrived| (*arrived - *at).as_secs_f64() * 1_000.0))
        .collect();
    delays.sort_by(f64::total_cmp);
    let rank = |q: f64| delays.get(((delays.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(f64::NAN);
    SessionRow {
        path,
        mb_per_s: bytes as f64 / MEASURE.as_secs_f64() / 1e6,
        stalls,
        longest_stall_ms: longest.as_millis(),
        probe_ms: [rank(0.5), rank(0.95), rank(1.0)],
        probes_sent: delays.len(),
        probes_arrived: delays.iter().filter(|delay| delay.is_finite()).count(),
        relay_records,
    }
}

/// Each row with its own seed; see [`selected_rows`].
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a timing measurement: run by hand on an idle machine"]
async fn bulk_bench_session_matrix() {
    mixdog_rt::testing::tokens();
    println!(
        "| path | MB/s (sealed record bytes) | stalls>200ms | longest gap ms | app record p50/p95/max ms | probes arrived/sent | reply records on the relay |"
    );
    println!("|---|---|---|---|---|---|---|");
    for (index, path) in selected_rows() {
        let row = run_session(*path, 0x9E37_79B9_7F4A_7C15 ^ index as u64).await;
        let [p50, p95, max] = row.probe_ms.map(|ms| if ms.is_infinite() { "lost".to_owned() } else { format!("{ms:.0}") });
        println!(
            "| {} | {:.2} | {} | {} | {p50}/{p95}/{max} | {}/{} | {} |",
            row.path.name, row.mb_per_s, row.stalls, row.longest_stall_ms, row.probes_arrived, row.probes_sent, row.relay_records
        );
    }
}

const RANGE_BYTES: usize = 1024 * 1024;

/// How the panel read a file of `len` bytes (`remote-file-preview.ts` `readPane`): its fields, its first range alone, then three at once.
fn ranges_read(len: usize) -> FileRead {
    let mut lens: Vec<usize> = (0..len.div_ceil(RANGE_BYTES)).map(|n| RANGE_BYTES.min(len - n * RANGE_BYTES)).collect();
    let rest = lens.split_off(1);
    vec![Step { in_flight: 1, lens: vec![0] }, Step { in_flight: 1, lens }, Step { in_flight: 3, lens: rest }]
}

/// The same over the media lane (`sw-media.js`): the fields, the probe of the lane with its one segment, then one window after another.
fn lane_read(len: usize) -> FileRead {
    let windows = (0..len.div_ceil(RANGE_BYTES)).map(|n| RANGE_BYTES.min(len - n * RANGE_BYTES)).collect();
    vec![Step { in_flight: 1, lens: vec![0] }, Step { in_flight: 1, lens: vec![64 * 1024] }, Step { in_flight: 1, lens: windows }]
}

/// The fields and the file in one answer.
fn one_answer(len: usize) -> FileRead {
    vec![Step { in_flight: 1, lens: vec![len] }]
}

const KB: usize = 1_000;
const BETWEEN_FILES: Duration = Duration::from_millis(1_500);

/// Times each of `reads` on one session, one after another as a user opens them, while a small message goes out every
/// [`PROBE_INTERVAL`]: from the tap to the first bytes and to the last.
async fn run_files(path: Impairment, seed: u64, reads: &[(String, FileRead)]) {
    let LiveSession { session, phone_pc, phone_task, start, mut seen, mut delivered, shim } = open_session(path, seed).await;
    let answers = {
        let session = Arc::clone(&session);
        tokio::spawn(async move {
            let mut pages: std::collections::HashMap<usize, Arc<str>> = std::collections::HashMap::new();
            while let Some(text) = delivered.recv().await {
                let Ok(call) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                let (Some(id), Some(len)) = (call["id"].as_u64(), call["params"]["len"].as_u64()) else { continue };
                let page = Arc::clone(pages.entry(len as usize).or_insert_with(|| file_bytes(len as usize).into()));
                let session = Arc::clone(&session);
                let answer =
                    if len == 0 { format!(r#"{{"id":{id},"result":{{"fields":1}}}}"#) } else { format!(r#"{{"id":{id},"result":{{"data":"{page}"}}}}"#) };
                tokio::spawn(async move { session.send(&answer, false).await });
            }
        })
    };
    let (mut sent, mut arrived): (Vec<Instant>, std::collections::HashMap<u64, Instant>) = Default::default();
    let mut probe = tokio::time::interval(PROBE_INTERVAL);
    let mut spans = Vec::new();
    for (name, read) in reads {
        let resume = tokio::time::Instant::now() + BETWEEN_FILES;
        let (mut tapped, mut first, mut last) = (None::<Instant>, None::<Instant>, None::<Instant>);
        while last.is_none() {
            tokio::select! {
                () = tokio::time::sleep_until(resume), if tapped.is_none() => {
                    tapped = Some(Instant::now());
                    let _ = start.send(Some(read.clone()));
                }
                Some(event) = seen.recv() => match event {
                    Seen::Bulk(at, ..) if tapped.is_some() => { first.get_or_insert(at); }
                    Seen::Read(at) => last = Some(at),
                    Seen::Probe(at, n) => { arrived.insert(n, at); }
                    _ => {}
                },
                _ = probe.tick() => {
                    let n = sent.len();
                    sent.push(Instant::now());
                    let session = Arc::clone(&session);
                    tokio::spawn(async move { session.send(&format!(r#"{{"probe":{n}}}"#), false).await });
                }
            }
        }
        spans.push((tapped.unwrap(), last.unwrap()));
        let ms = |at: Option<Instant>| at.unwrap().duration_since(tapped.unwrap()).as_millis();
        println!("| {} | {name} | {} | {} |", path.name, ms(first), ms(last));
    }
    let grace = tokio::time::Instant::now() + PROBE_GRACE;
    while arrived.len() < sent.len() {
        tokio::select! {
            Some(event) = seen.recv() => if let Seen::Probe(at, n) = event { arrived.insert(n, at); },
            () = tokio::time::sleep_until(grace) => break,
        }
    }
    let mut delays: Vec<f64> = sent
        .iter()
        .enumerate()
        .filter(|(_, at)| spans.iter().any(|(from, to)| *at >= from && *at <= to))
        .map(|(n, at)| arrived.get(&(n as u64)).map_or(f64::INFINITY, |arrived| (*arrived - *at).as_secs_f64() * 1_000.0))
        .collect();
    delays.sort_by(f64::total_cmp);
    let rank = |q: f64| delays.get(((delays.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(f64::NAN);
    println!("| {} | small message p50/p95/p99 of {} | {:.0} / {:.0} | {:.0} |", path.name, delays.len(), rank(0.5), rank(0.95), rank(0.99));
    answers.abort();
    phone_task.abort();
    let _ = phone_pc.close().await;
    drop(session);
    shim.finish();
}

/// A file from the tap to its last byte. `BULK_BENCH_ROWS` picks links ([`FILE_LINKS`]), `BULK_BENCH_SEEDS` how many runs of each.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a timing measurement: run by hand on an idle machine"]
async fn bulk_bench_files() {
    mixdog_rt::testing::tokens();
    let rows: Option<Vec<usize>> = std::env::var("BULK_BENCH_ROWS").ok().map(|rows| rows.split(',').map(|row| row.trim().parse().unwrap()).collect());
    let seeds: u64 = std::env::var("BULK_BENCH_SEEDS").ok().map_or(1, |seeds| seeds.parse().unwrap());
    let mut reads: Vec<(String, FileRead)> = Vec::new();
    for (label, len) in [("200 KB", 200 * KB), ("2 MB", 2_000 * KB), ("20 MB", 20_000 * KB)] {
        reads.push((format!("{label} ranges"), ranges_read(len)));
        reads.push((format!("{label} lane"), lane_read(len)));
    }
    reads.push(("100 KB one answer".to_owned(), one_answer(100 * KB)));
    println!("| link | read | first bytes ms | last byte ms |\n|---|---|---|---|");
    for (index, path) in FILE_LINKS.iter().enumerate().filter(|(index, _)| rows.as_ref().is_none_or(|rows| rows.contains(index))) {
        for seed in 0..seeds {
            run_files(*path, 0x9E37_79B9_7F4A_7C15 ^ ((index as u64) | (seed << 8)), &reads).await;
        }
    }
}

/// Each link of [`sim::LINKS`] on a virtual clock, upstream's congestion control beside the one in use: `BULK_BENCH_ROWS` picks
/// links, `BULK_BENCH_MB` sizes (default 2, 15 and 100), `BULK_BENCH_SEEDS` how many runs each figure is the mean of.
#[test]
#[ignore = "a table to read, not a check"]
fn bulk_bench_links() {
    use rtc::sctp::CongestionControl;
    let list = |name: &str| std::env::var(name).ok().map(|value| value.split(',').map(|part| part.trim().parse::<usize>().unwrap()).collect::<Vec<_>>());
    let (rows, sizes) = (list("BULK_BENCH_ROWS"), list("BULK_BENCH_MB").unwrap_or_else(|| vec![2, 15, 100]));
    let seeds = list("BULK_BENCH_SEEDS").map_or(3, |seeds| seeds[0] as u64);
    println!(
        "| link | MB | control | seconds | MB/s | of the link | app record p50/p95/p99 ms | control message p50/p95/p99 ms | deepest queue ms | longest silence ms | sent again | timeouts | dry |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    for (_, link) in sim::LINKS.iter().enumerate().filter(|(index, _)| rows.as_ref().is_none_or(|rows| rows.contains(index))) {
        for &mb in &sizes {
            for control in [CongestionControl::NewReno, CongestionControl::DEFAULT] {
                let runs: Vec<sim::Outcome> =
                    (1..=seeds).map(|seed| sim::run(*link, &sim::Run { control, file_bytes: mb as u64 * 1_000_000, seed, ..sim::FILE })).collect();
                let mean = |figure: &dyn Fn(&sim::Outcome) -> f64| runs.iter().map(figure).sum::<f64>() / runs.len() as f64;
                let delays = |of: &dyn Fn(&sim::Outcome) -> [f64; 3]| [0, 1, 2].map(|at| format!("{:.0}", mean(&|run| of(run)[at]))).join("/");
                println!(
                    "| {} | {mb} | {} | {:.2} | {:.2} | {:.0}% | {} | {} | {:.0} | {:.0} | {:.0} | {:.1} | {:.0}% |",
                    link.name,
                    control.name(),
                    mean(&|run| run.seconds),
                    mean(&|run| run.mb_per_s),
                    100.0 * mean(&|run| run.share),
                    delays(&|run| run.app_ms),
                    delays(&|run| run.control_ms),
                    mean(&|run| run.queue_ms),
                    mean(&|run| run.longest_gap_ms),
                    mean(&|run| run.retransmits as f64),
                    mean(&|run| run.timeouts as f64),
                    100.0 * mean(&|run| run.dry)
                );
            }
        }
    }
}

/// 15 MB after a minute of pings alone, on the path of before and on one the phone moved to, each beside a new connection.
#[test]
#[ignore = "a table to read, not a check"]
fn bulk_bench_after_quiet() {
    println!("| case | seconds | MB/s | app record p95 ms | control message p95 ms |\n|---|---|---|---|---|");
    for (name, link, run) in [
        ("LTE 30 Mbit 60 ms, new", sim::LTE, sim::FILE),
        ("Wi-Fi 300 Mbit 10 ms, quiet, LTE at the file", sim::WIFI_THEN_LTE, sim::AFTER_QUIET),
        ("Wi-Fi 300 Mbit 10 ms, quiet, LTE half a minute before", sim::WIFI_THEN_LTE_EARLY, sim::AFTER_QUIET),
        ("Wi-Fi 300 Mbit 10 ms, new", sim::WIFI, sim::FILE),
        ("Wi-Fi 300 Mbit 10 ms, quiet", sim::WIFI, sim::AFTER_QUIET),
        ("100 Mbit 60 ms, new", sim::PLAIN, sim::FILE),
        ("100 Mbit 60 ms, quiet", sim::PLAIN, sim::AFTER_QUIET),
    ] {
        let run = sim::run(link, &run);
        println!("| {name} | {:.2} | {:.2} | {:.0} | {:.0} |", run.seconds, run.mb_per_s, run.app_ms[1], run.control_ms[1]);
    }
}

/// 20 MB that a phone reads over a relay of 40 MB/s.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Beside {
    /// A file over the media lane.
    Media,
    /// The answer of a localhost page (docs/remote-web-page.md).
    Page,
}

const BESIDE_BYTES: usize = 20_000_000;
const BESIDE_BYTES_PER_S: f64 = 40e6;

struct BesideEnv {
    to_phone: mpsc::Sender<Vec<u8>>,
    /// When the relay's socket has taken what it was given.
    free: Mutex<tokio::time::Instant>,
    pages: Arc<crate::web_page::WebPages>,
}

impl crate::transport::session::SessionEnv for BesideEnv {
    fn relay_write(&self, _: &str, message: Vec<u8>) -> futures::future::BoxFuture<'static, bool> {
        let free = {
            let mut free = self.free.lock().unwrap();
            let now = tokio::time::Instant::now();
            *free = (*free).max(now) + Duration::from_secs_f64(message.len() as f64 / BESIDE_BYTES_PER_S);
            // Windows' timer ticks every 15 ms: the socket takes that much ahead, not a wait for each small message.
            (*free > now + Duration::from_millis(20)).then_some(*free)
        };
        let to_phone = self.to_phone.clone();
        Box::pin(async move {
            if let Some(free) = free {
                mixdog_rt::time::sleep_until(free).await;
            }
            to_phone.send(message).await.is_ok()
        })
    }

    fn deliver(&self, _: &str, _: String) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn ended(&self, _: &str, reason: &str) {
        panic!("the session ended: {reason}");
    }

    fn resolve_ice(&self) -> futures::future::BoxFuture<'static, Vec<super::config::IceServer>> {
        Box::pin(std::future::pending())
    }

    fn ice_in_hand(&self) -> Option<Vec<super::config::IceServer>> {
        None
    }

    fn live(&self, _: &str) {}

    fn background(&self, _: &str) {}

    fn media_sources(&self) -> Arc<dyn crate::media::MediaSources> {
        Arc::new(BesideSources)
    }

    fn pack_lane(&self) -> mixdog_rt::CpuBulk {
        mixdog_rt::testing::tokens().cpu_bulk
    }

    fn web_pages(&self) -> Option<Arc<crate::web_page::WebPages>> {
        Some(Arc::clone(&self.pages))
    }
}

struct BesideSources;

#[async_trait::async_trait]
impl crate::media::MediaSources for BesideSources {
    async fn gallery(&self, _: &str, _: &str) -> Result<Option<Box<dyn crate::media::ByteSource>>, crate::media::SourceFailure> {
        Ok(None)
    }

    async fn download(&self, _: &str, _: &str) -> Option<Box<dyn crate::media::ByteSource>> {
        Some(Box::new(BesideSources))
    }
}

#[async_trait::async_trait]
impl crate::media::ByteSource for BesideSources {
    fn size(&self) -> u64 {
        BESIDE_BYTES as u64
    }

    fn mime(&self) -> String {
        "application/octet-stream".to_owned()
    }

    async fn read(&mut self, _: u64, length: usize) -> std::io::Result<Vec<u8>> {
        Ok(vec![7; length])
    }
}

#[async_trait::async_trait]
impl crate::web_page::PageGuard for BesideSources {
    async fn admits(&self, _: SocketAddr, _: SocketAddr) -> bool {
        true
    }
}

/// How many bytes of the file reached the phone between each small message's `send` and its arrival, sorted.
async fn small_records_beside(beside: Beside) -> Vec<usize> {
    use crate::e2ee::Challenge;
    use crate::e2ee::ClientHandshakeOptions;
    use crate::e2ee::ControlLane;
    use crate::e2ee::Sealed;
    use crate::e2ee::ServerIdentity;
    use crate::e2ee::Wire;
    use crate::transport::frame::Message;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    let identity = ServerIdentity::generate();
    // No deflate: the file's bytes weigh what they are.
    let challenge = Challenge::create(&["binaryFrames", "transportWebrtc", "mediaE2ee", "binaryRecords"]);
    let options = ClientHandshakeOptions { transport: true, binary_records: true, ..Default::default() };
    let (hello, mut phone) = crate::e2ee::create_client_handshake(&identity.pairing(), &challenge, options).unwrap();
    let pc = crate::e2ee::accept_client_hello(&identity, &challenge, &hello).unwrap();
    let ready = serde_json::json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation().unwrap() });
    phone.confirm_handshake(&ready).unwrap();
    let pages = Arc::new(crate::web_page::WebPages::default());
    pages.set_guard(Arc::new(BesideSources));
    let (to_phone, mut at_phone) = mpsc::channel(1);
    let env = BesideEnv { to_phone, free: Mutex::new(tokio::time::Instant::now()), pages };
    let session = crate::transport::session::TransportSession::open(Arc::new(env), "client-1", "cred-1".to_owned(), challenge.challenge(), pc);
    // It settles only once the phone reads.
    let readying = Arc::clone(&session);
    tokio::spawn(async move { readying.send(&ready.to_string(), false).await });

    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let serving = tokio::spawn(async move {
        while let Ok((mut stream, _)) = server.accept().await {
            // The opening's connection asks nothing.
            if stream.read(&mut [0; 4096]).await.is_ok_and(|read| read > 0) {
                stream.write_all(format!("HTTP/1.1 200 OK\r\ncontent-length: {BESIDE_BYTES}\r\n\r\n").as_bytes()).await.unwrap();
                stream.write_all(&vec![7; BESIDE_BYTES]).await.unwrap();
            }
        }
    });

    let says = |phone: &mut crate::e2ee::Channel, message: serde_json::Value| {
        let Sealed::Binary(sealed) = phone.seal_packed(message.to_string().as_bytes(), true).unwrap() else { unreachable!() };
        for raw in crate::transport::frame::encode_record(&sealed).unwrap() {
            session.receive_relay(&raw);
        }
    };
    let window = |from: usize| {
        serde_json::json!({ "type": "transport-media", "op": "request", "id": format!("m{from}"), "assetId": "cccccccc-0001", "variant": "download",
            "range": format!("bytes={from}-"), "enc": crate::media::crypto::MEDIA_SCHEME })
    };
    let open = serde_json::json!({ "type": "web-page", "op": "open", "v": 1, "page": "p", "address": format!("http://127.0.0.1:{port}"), "userAgent": "",
        "language": "" });

    let mut receiver = crate::transport::receiver::Receiver::new();
    let mut probe = mixdog_rt::time::interval(Duration::from_millis(20));
    let (mut bytes, mut windows, mut sent, mut waits) = (0usize, 0usize, Vec::new(), Vec::new());
    let mut idle = tokio::time::Instant::now() + PROBE_GRACE;
    let mut over = false;
    while !over {
        let raw = tokio::select! {
            raw = at_phone.recv() => raw.expect("the session writes"),
            _ = probe.tick(), if bytes > 0 => {
                let (session, n) = (Arc::clone(&session), sent.len());
                sent.push(bytes);
                tokio::spawn(async move { session.send(&format!(r#"{{"probe":{n}}}"#), false).await });
                continue;
            }
            () = mixdog_rt::time::sleep_until(idle) => panic!("{beside:?}: no record comes after {bytes} bytes, {windows} windows and {} of {} probes", waits.len(), sent.len()),
        };
        let Ok(Message::Record(record)) = crate::transport::frame::decode_message(&raw) else { continue };
        receiver.accept(&record, 0);
        while let Some((sequence, sealed)) = receiver.next().map(|(sequence, sealed)| (sequence, sealed.to_vec())) {
            receiver.commit(sequence, 0).unwrap();
            let plain = phone.open(Wire::Binary(&sealed)).unwrap();
            let ack = phone.seal_control(crate::transport::control::ack_json(sequence, &[]).as_bytes(), &ControlLane::Relay).unwrap();
            session.receive_relay(&crate::transport::frame::encode_control(&ack).unwrap());
            // Of the page's records, the bytes of its body: what the phone gives back as credit.
            let body = match plain[0] {
                _ if beside == Beside::Media => 0,
                crate::transport::split::PAGE_TAG => plain.len() - 3 - plain[2] as usize,
                crate::transport::attach::ATTACHED_TAG => plain.len() - 16 - u32::from_be_bytes(plain[12..16].try_into().unwrap()) as usize,
                _ => 0,
            };
            if plain.len() >= SMALL_RECORD_BYTES {
                bytes += plain.len();
                idle = tokio::time::Instant::now() + PROBE_GRACE;
            }
            if body > 0 {
                says(&mut phone, serde_json::json!({ "type": "web-page", "op": "credit", "id": "w1", "bytes": body }));
            }
            let Ok(message) = serde_json::from_slice::<serde_json::Value>(&plain) else { continue };
            if let Some(n) = message["probe"].as_u64() {
                waits.push(bytes - sent[n as usize]);
            }
            if message["type"] == "e2ee-ready" {
                says(&mut phone, if beside == Beside::Page { open.clone() } else { window(0) });
            }
            match message["op"].as_str() {
                Some("opened") => says(
                    &mut phone,
                    serde_json::json!({ "type": "web-page", "op": "request", "page": "p", "id": "w1", "method": "GET", "path": "/", "headers": [], "dest": "",
                        "mode": "", "referer": "", "cookie": "", "length": 0, "end": true }),
                ),
                Some("end") => {
                    windows += 1;
                    let from = windows * crate::media::range::DOWNLOAD_WINDOW_MAX_BYTES as usize;
                    over = beside == Beside::Page || from >= BESIDE_BYTES;
                    if !over {
                        says(&mut phone, window(from));
                    }
                }
                Some("error" | "refused" | "closed") => panic!("{message}"),
                _ => {}
            }
        }
    }
    serving.abort();
    assert!(bytes >= BESIDE_BYTES, "{beside:?}: the whole file came: {bytes}");
    waits.sort_unstable();
    waits
}

/// The answer of a localhost page is bulk as a media stream is: what a small message finds before it is no more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_small_record_waits_no_longer_beside_a_page_than_beside_a_media_stream() {
    mixdog_rt::testing::tokens();
    // What a phone has not acknowledged of one media stream, and the record that went in first.
    let most = crate::transport::consts::MEDIA_STREAM_CREDIT_BYTES + crate::transport::consts::MEDIA_RECORD_MAX_BYTES;
    for beside in [Beside::Media, Beside::Page] {
        let waits = small_records_beside(beside).await;
        assert!(waits.len() >= 10, "small messages crossed during it: {beside:?} {waits:?}");
        println!("{beside:?}: bytes before a small message, at the middle {} and at most {}", waits[waits.len() / 2], waits[waits.len() - 1]);
        assert!(waits[waits.len() - 1] <= most, "{beside:?}: {waits:?}");
    }
}

/// What a phone's link does to the sender: losses that are not congestion must not hold a file back, and a rate that falls or
/// is shared must neither stop the file nor leave small records behind a queue of seconds.
#[test]
fn a_file_uses_a_lossy_link_and_small_records_pass_it_when_the_link_falls_or_is_shared() {
    use rtc::sctp::CongestionControl;
    let link = sim::Link { mbit: 30.0, loss: 0.01, ..sim::PLAIN };
    let lossy = sim::run(link, &sim::FILE);
    assert!(lossy.share > 0.7, "a link that loses one packet in a hundred is used: {lossy:?}");
    assert!(lossy.app_ms[1] < 500.0, "a small record crosses beside the file: {lossy:?}");
    let falls = sim::run(sim::Link { steps: &[(1.0, 0.1)], buffer_ms: 1_000.0, ..link }, &sim::Run { file_bytes: 6_000_000, ..sim::FILE });
    assert!(falls.share > 0.7, "the file goes on at a tenth of the rate: {falls:?}");
    assert!(falls.control_ms[1] < 1_500.0, "the old rate's queue is not kept up: {falls:?}");
    let shared = sim::run(sim::Link { loss: 0.0, ..link }, &sim::Run { rival: Some(CongestionControl::NewReno), ..sim::FILE });
    assert!(shared.mb_per_s > 0.6, "another transfer's queue does not starve the file: {shared:?}");
    assert!(shared.rival_mb_per_s > 0.2, "nor the file it: {shared:?}");
}
