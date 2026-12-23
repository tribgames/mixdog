//! End-to-end checks over loopback UDP: the desktop side is this module's code, the phone side is
//! a plain `webrtc` peer built here (answerer).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use bytes::BytesMut;
use mixdog_core_api::domain::media::EncodingParams;
use mixdog_core_api::domain::media::FrameSourceKind;
use mixdog_core_api::domain::media::PixelFormat;
use mixdog_core_api::domain::media::VideoTrack;
use rtc::ice::mdns::MulticastDnsMode;
use rtc::peer_connection::configuration::media_engine::MIME_TYPE_VP8;
use rtc::peer_connection::sdp::RTCSessionDescription;
use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use rtc::rtp::codec::vp8::Vp8Packet;
use rtc::rtp::packetizer::Depacketizer;
use rtc::rtp_transceiver::rtp_sender::RTCRtpCodec;
use rtc::rtp_transceiver::rtp_sender::RTCRtpCodecParameters;
use rtc::rtp_transceiver::rtp_sender::RtpCodecKind;
use rtc::stun::message::BINDING_REQUEST;
use rtc::stun::message::BINDING_SUCCESS;
use rtc::stun::message::Message as StunMessage;
use rtc::stun::message::Setter;
use rtc::stun::message::TRANSACTION_ID_SIZE;
use rtc::stun::xoraddr::XorMappedAddress;
use tokio::sync::mpsc;
use webrtc::data_channel::DataChannel;
use webrtc::data_channel::DataChannelEvent;
use webrtc::media_stream::track_remote::TrackRemote;
use webrtc::media_stream::track_remote::TrackRemoteEvent;
use webrtc::peer_connection::MediaEngine;
use webrtc::peer_connection::PeerConnection;
use webrtc::peer_connection::PeerConnectionBuilder;
use webrtc::peer_connection::PeerConnectionEventHandler;
use webrtc::peer_connection::RTCConfigurationBuilder;
use webrtc::peer_connection::RTCIceCandidateInit;
use webrtc::peer_connection::RTCPeerConnectionIceEvent;
use webrtc::peer_connection::RTCPeerConnectionState;
use webrtc::peer_connection::SettingEngineBuilder;

use super::capture::SharedSource;
use super::carrier::CarrierChannel;
use super::carrier::CarrierConnection;
use super::carrier::CarrierEvent;
use super::carrier::CarrierItem;
use super::config::Candidate;
use super::config::CandidatePath;
use super::config::IceServer;
use super::config::PeerConfig;
use super::config::PeerFailure;
use super::liveview::LiveViewConnection;
use super::liveview::LiveViewEvent;
use super::sources::frame_feed;
use super::track::Vp8Track;

/// A test bound, not a protocol timer.
const BOUND: Duration = Duration::from_secs(20);

fn loopback() -> PeerConfig {
    let mut config = PeerConfig::new(vec![]);
    config.udp_bind = vec!["127.0.0.1:0".to_owned()];
    config.include_loopback = true;
    config
}

pub(super) enum PhoneEvent {
    Candidate(RTCIceCandidateInit),
    Channel(Arc<dyn DataChannel>),
    Track(Arc<dyn TrackRemote>),
}

pub(super) struct PhoneHandler {
    pub(super) tx: mpsc::UnboundedSender<PhoneEvent>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for PhoneHandler {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        if let Ok(init) = event.candidate.to_json() {
            let _ = self.tx.send(PhoneEvent::Candidate(init));
        }
    }

    async fn on_data_channel(&self, channel: Arc<dyn DataChannel>) {
        let _ = self.tx.send(PhoneEvent::Channel(channel));
    }

    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let _ = self.tx.send(PhoneEvent::Track(track));
    }

    async fn on_connection_state_change(&self, _state: RTCPeerConnectionState) {}
}

pub(super) struct Phone {
    pub(super) pc: Arc<dyn PeerConnection>,
    pub(super) events: mpsc::UnboundedReceiver<PhoneEvent>,
}

impl Phone {
    pub(super) async fn new(with_video: bool) -> Self {
        let (tx, events) = mpsc::unbounded_channel();
        let mut engine = MediaEngine::default();
        if with_video {
            engine
                .register_codec(
                    RTCRtpCodecParameters {
                        rtp_codec: RTCRtpCodec {
                            mime_type: MIME_TYPE_VP8.to_owned(),
                            clock_rate: 90_000,
                            channels: 0,
                            sdp_fmtp_line: String::new(),
                            rtcp_feedback: vec![],
                        },
                        payload_type: 96,
                    },
                    RtpCodecKind::Video,
                )
                .unwrap();
        }
        let registry =
            rtc::peer_connection::configuration::interceptor_registry::register_default_interceptors(webrtc::peer_connection::Registry::new(), &mut engine)
                .unwrap();
        let pc: Arc<dyn PeerConnection> = Arc::new(
            PeerConnectionBuilder::new()
                .with_configuration(RTCConfigurationBuilder::new().build())
                .with_media_engine(engine)
                .with_interceptor_registry(registry)
                .with_setting_engine(
                    // The phone signals IP candidates only (127.0.0.1), so it needs no mDNS socket,
                    // whose multicast join depends on the machine's adapters.
                    SettingEngineBuilder::new().with_include_loopback_candidate(true).with_multicast_dns_mode(MulticastDnsMode::Disabled).build(),
                )
                .with_handler(Arc::new(PhoneHandler { tx }))
                .with_udp_addrs(vec!["127.0.0.1:0".to_owned()])
                .build()
                .await
                .unwrap(),
        );
        Self { pc, events }
    }

    /// Applies the desktop's offer and returns the answer SDP.
    pub(super) async fn answer(&self, offer_sdp: String) -> String {
        self.pc.set_remote_description(RTCSessionDescription::offer(offer_sdp).unwrap()).await.unwrap();
        let answer = self.pc.create_answer(None).await.unwrap();
        self.pc.set_local_description(answer.clone()).await.unwrap();
        self.pc.local_description().await.unwrap().sdp
    }
}

pub(super) fn to_candidate(init: RTCIceCandidateInit) -> Candidate {
    Candidate::from_init(init)
}

/// The open and join of the mDNS socket on a machine that refuses the join, as this PC's adapters
/// are taken to have refused it in the merge run (`os error 10065`, host unreachable).
fn refused_mdns_join() -> std::io::Result<std::net::UdpSocket> {
    Err(std::io::Error::from(std::io::ErrorKind::HostUnreachable))
}

/// The text of the ordinary transport failure [`RefusedTransport`] injects.
const TRANSPORT_REFUSAL: &str = "injected: the connection's UDP transport cannot be wrapped";

/// The crate's Tokio runtime with every ordinary UDP transport (any socket but the mDNS one on
/// port 5353, RFC 6762) refused when the driver wraps it, counted.
#[derive(Debug)]
struct RefusedTransport {
    inner: webrtc::runtime::TokioRuntime,
    refused: std::sync::atomic::AtomicUsize,
}

impl webrtc::runtime::Runtime for RefusedTransport {
    fn spawn(&self, future: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>) -> Box<dyn webrtc::runtime::JoinHandle> {
        self.inner.spawn(future)
    }

    fn spawn_reactor(&self, size: usize, future: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>) -> Box<dyn webrtc::runtime::JoinHandle> {
        self.inner.spawn_reactor(size, future)
    }

    fn wrap_udp_socket(&self, socket: std::net::UdpSocket) -> std::io::Result<Arc<dyn webrtc::runtime::AsyncUdpSocket>> {
        if socket.local_addr()?.port() != 5353 {
            self.refused.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Err(std::io::Error::other(TRANSPORT_REFUSAL));
        }
        self.inner.wrap_udp_socket(socket)
    }

    fn wrap_tcp_listener(&self, listener: std::net::TcpListener) -> std::io::Result<Arc<dyn webrtc::runtime::AsyncTcpListener>> {
        self.inner.wrap_tcp_listener(listener)
    }

    fn connect_tcp<'a>(
        &'a self,
        remote_addr: std::net::SocketAddr,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<Arc<dyn webrtc::runtime::AsyncTcpStream>>> + Send + 'a>> {
        self.inner.connect_tcp(remote_addr)
    }

    fn resolve_host<'a>(
        &'a self,
        host: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<Vec<std::net::SocketAddr>>> + Send + 'a>> {
        self.inner.resolve_host(host)
    }

    fn now(&self) -> std::time::Instant {
        self.inner.now()
    }

    fn sleep(&self, duration: Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        self.inner.sleep(duration)
    }

    fn interval(&self, period: Duration) -> Box<dyn webrtc::runtime::AsyncInterval> {
        self.inner.interval(period)
    }

    fn block_on(&self, future: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + '_>>) {
        self.inner.block_on(future)
    }

    fn yield_now(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        self.inner.yield_now()
    }

    fn name(&self) -> &'static str {
        self.inner.name()
    }
}

/// A machine that refuses the mDNS socket's join still connects the carrier: the connection is
/// built without mDNS, once, and opens over its loopback host candidates, as Node's Chromium
/// peer comes up whatever mDNS can do (`peer::mdns_mode`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_carrier_connects_on_a_machine_that_refuses_the_mdns_socket() {
    mixdog_rt::testing::tokens();
    let mut config = loopback();
    config.hooks.mdns_socket = Some(refused_mdns_join);
    let builds = Arc::clone(&config.hooks.builds);
    let (carrier, mut events) = CarrierConnection::spawn(config);
    let path = mixdog_rt::time::timeout(BOUND, async {
        let mut phone = Phone::new(false).await;
        carrier.offer(false);
        loop {
            tokio::select! {
                Some(event) = events.recv() => match event {
                    CarrierEvent::Offer { sdp } => carrier.answer(phone.answer(sdp).await),
                    CarrierEvent::Candidate { candidate: Some(candidate), .. } => {
                        let _ = phone.pc.add_ice_candidate(candidate.into_init()).await;
                    }
                    CarrierEvent::Open { pair, .. } => break pair.map(|pair| pair.path()),
                    CarrierEvent::Failed(fault) => panic!("carrier failed: {fault}"),
                    _ => {}
                },
                Some(event) = phone.events.recv() => {
                    if let PhoneEvent::Candidate(init) = event {
                        carrier.candidate(Some(to_candidate(init)));
                    }
                }
            }
        }
    })
    .await
    .expect("the phone is built and the carrier opens within the test bound");
    assert_eq!(*builds.lock().unwrap(), vec![MulticastDnsMode::Disabled], "one build, without mDNS");
    assert_eq!(path, Some(CandidatePath::Direct));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_build_that_fails_for_another_reason_fails_once_with_its_own_error() {
    mixdog_rt::testing::tokens();
    let runtime = Arc::new(RefusedTransport { inner: webrtc::runtime::TokioRuntime, refused: Default::default() });
    let mut config = loopback();
    config.hooks.runtime = Some(runtime.clone());
    config.hooks.mdns_socket = Some(refused_mdns_join);
    let builds = Arc::clone(&config.hooks.builds);
    let (carrier, mut events) = CarrierConnection::spawn(config);
    carrier.offer(false);
    let fault = mixdog_rt::time::timeout(BOUND, async {
        loop {
            match events.recv().await.expect("the carrier reports before it ends") {
                CarrierEvent::Failed(fault) => break fault,
                CarrierEvent::Open { .. } => panic!("the carrier opened over a refused transport"),
                _ => {}
            }
        }
    })
    .await
    .expect("the carrier fails within the test bound");
    assert_eq!(fault.reason, PeerFailure::PeerHostUnavailable);
    assert!(fault.detail.as_deref().is_some_and(|detail| detail.contains(TRANSPORT_REFUSAL)), "the build's own error: {fault}");
    assert_eq!(*builds.lock().unwrap(), vec![MulticastDnsMode::Disabled], "one build");
    assert_eq!(runtime.refused.load(std::sync::atomic::Ordering::SeqCst), 1, "the transport was refused once");
}

/// A stand-in STUN server: answers a Binding request with `mapped` as the address it saw, unless the request's
/// transaction id is all zeros. RFC 8489 §5 requires a random id, and the deployment's path leaves such a request
/// unanswered.
async fn answer_bindings(server: tokio::net::UdpSocket, mapped: SocketAddr) {
    let mut buf = [0u8; 1500];
    while let Ok((n, from)) = server.recv_from(&mut buf).await {
        let mut request = StunMessage::new();
        request.raw = buf[..n].to_vec();
        if request.decode().is_err() || request.typ != BINDING_REQUEST || request.transaction_id.0 == [0; TRANSACTION_ID_SIZE] {
            continue;
        }
        let response = {
            let parts: Vec<Box<dyn Setter>> =
                vec![Box::new(request.transaction_id), Box::new(BINDING_SUCCESS), Box::new(XorMappedAddress { ip: mapped.ip(), port: mapped.port() })];
            let mut response = StunMessage::new();
            response.build(&parts).unwrap();
            response.raw
        };
        let _ = server.send_to(&response, from).await;
    }
}

/// The desktop signals the address a STUN server saw it at as a server-reflexive candidate. Its Binding request
/// used to carry the all-zero transaction id, which the stand-in, like the deployment's path, never answers: the
/// gathering then ended with host candidates only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stun_server_that_answers_only_random_transaction_ids_yields_a_server_reflexive_candidate() {
    mixdog_rt::testing::tokens();
    let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let url = format!("stun:{}", server.local_addr().unwrap());
    // Not the desktop's own address, as behind a NAT: a candidate equal to its base is redundant (RFC 8445 §5.1.3).
    let mapped: SocketAddr = "203.0.113.7:40000".parse().unwrap();
    let responder = tokio::spawn(answer_bindings(server, mapped));
    let mut config = loopback();
    config.ice_servers = vec![IceServer { urls: vec![url], username: None, credential: None }];
    config.hooks.mdns_socket = Some(refused_mdns_join);
    let (carrier, mut events) = CarrierConnection::spawn(config);
    carrier.offer(false);
    let srflx = mixdog_rt::time::timeout(BOUND, async {
        loop {
            match events.recv().await.expect("the carrier reports before it ends") {
                CarrierEvent::Candidate { candidate: Some(candidate), .. } if candidate.candidate.contains(" typ srflx") => break candidate.candidate,
                CarrierEvent::Candidate { candidate: None, .. } => panic!("the gathering ended without a server-reflexive candidate"),
                CarrierEvent::Failed(fault) => panic!("carrier failed: {fault}"),
                _ => {}
            }
        }
    })
    .await
    .expect("a server-reflexive candidate within the test bound");
    responder.abort();
    assert!(srflx.contains(" 203.0.113.7 40000 typ srflx "), "the address the server saw: {srflx}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn carrier_connects_orders_events_and_moves_binary_both_ways() {
    mixdog_rt::testing::tokens();
    let (carrier, mut events) = CarrierConnection::spawn(loopback());
    let mut phone = Phone::new(false).await;
    carrier.offer(false);

    // Phone-side channel pumps: label → received binary messages.
    let (message_tx, mut message_rx) = mpsc::unbounded_channel::<(String, Vec<u8>)>();
    let mut phone_channels: Vec<(String, Arc<dyn DataChannel>)> = Vec::new();

    let mut log: Vec<&'static str> = Vec::new();
    let mut messages_on_carrier: Vec<(CarrierChannel, Bytes)> = Vec::new();
    let mut offered = false;
    let result = mixdog_rt::time::timeout(BOUND, async {
        let mut opened = false;
        let mut written = false;
        loop {
            tokio::select! {
                Some(event) = events.recv() => match event {
                    CarrierEvent::Offer { sdp } => {
                        offered = true;
                        let answer = phone.answer(sdp).await;
                        carrier.answer(answer);
                    }
                    CarrierEvent::Candidate { candidate, .. } => {
                        if let Some(candidate) = candidate {
                            let _ = phone.pc.add_ice_candidate(candidate.into_init()).await;
                        }
                    }
                    CarrierEvent::Connected { remote_certificate } => {
                        assert!(remote_certificate.is_some_and(|c| c.fingerprint_algorithm.starts_with("sha-")));
                        log.push("connected");
                    }
                    CarrierEvent::Open { pair, max_message_size } => {
                        assert_eq!(pair.map(|pair| pair.path()), Some(CandidatePath::Direct));
                        assert!(max_message_size.is_some_and(|size| size > 0));
                        log.push("open");
                        opened = true;
                    }
                    CarrierEvent::Message { channel, data } => {
                        assert!(opened, "no message before open");
                        messages_on_carrier.push((channel, data));
                    }
                    CarrierEvent::Sent { .. } | CarrierEvent::Buffered { .. } => log.push("report"),
                    CarrierEvent::PairRtt { .. } | CarrierEvent::Window { .. } => {}
                    CarrierEvent::Moved { pair } => panic!("a direct path moved: {pair:?}"),
                    CarrierEvent::Failed(fault) => panic!("carrier failed: {fault}"),
                },
                Some(event) = phone.events.recv() => match event {
                    PhoneEvent::Candidate(init) => carrier.candidate(Some(to_candidate(init))),
                    PhoneEvent::Channel(channel) => {
                        let label = channel.label().await.unwrap();
                        phone_channels.push((label.clone(), Arc::clone(&channel)));
                        let tx = message_tx.clone();
                        tokio::spawn(async move {
                            while let Some(event) = channel.poll().await {
                                if let DataChannelEvent::OnMessage(m) = event {
                                    let _ = tx.send((label.clone(), m.data.to_vec()));
                                }
                            }
                        });
                    }
                    PhoneEvent::Track(_) => {}
                },
                else => break,
            }
            // Once the carrier is open and the phone has seen both channels, each side writes.
            if opened && !written && phone_channels.len() == 2 {
                written = true;
                carrier.send(vec![
                    CarrierItem { channel: CarrierChannel::App, data: Bytes::from_static(b"down-app") },
                    CarrierItem { channel: CarrierChannel::Control, data: Bytes::from_static(b"down-control") },
                    CarrierItem { channel: CarrierChannel::App, data: Bytes::from_static(b"down-app-2") },
                ]);
                for (_, channel) in &phone_channels {
                    channel.send(BytesMut::from(&b"up"[..])).await.unwrap();
                }
            }
            if messages_on_carrier.len() == 2 && log.contains(&"report") {
                break;
            }
        }
        // The phone received the three desktop messages, in order per channel.
        let mut received: Vec<(String, Vec<u8>)> = Vec::new();
        while received.len() < 3 {
            received.push(message_rx.recv().await.unwrap());
        }
        received
    })
    .await
    .expect("carrier scenario within bound");
    assert!(offered);
    let position = |what| log.iter().position(|entry| *entry == what);
    assert!(position("connected") < position("open"), "connected precedes open");
    let app: Vec<_> = result.iter().filter(|(l, _)| l == "mixdog-transport").map(|(_, d)| d.clone()).collect();
    assert_eq!(app, vec![b"down-app".to_vec(), b"down-app-2".to_vec()]);
    assert!(result.iter().any(|(l, d)| l == "mixdog-transport-control" && d == b"down-control"));
    let channels: std::collections::HashSet<_> = messages_on_carrier.iter().map(|(c, _)| *c).collect();
    assert_eq!(channels.len(), 2, "one inbound message per channel");
    assert!(messages_on_carrier.iter().all(|(_, d)| d.as_ref() == b"up"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_view_streams_vp8_that_decodes_answers_picture_loss_and_carries_input() {
    let tokens = mixdog_rt::testing::tokens();
    let (mut sink, source) = frame_feed(FrameSourceKind::Screen { display: 0 });
    let shared = SharedSource::start(Box::new(source));
    // A producer that keeps painting a moving picture.
    let producer = tokio::spawn(async move {
        let mut shift = 0u8;
        loop {
            let mut data = vec![0u8; 64 * 48 * 4];
            for (n, px) in data.chunks_mut(4).enumerate() {
                px[0] = shift.wrapping_add((n % 64) as u8 * 3);
                px[1] = (n / 64) as u8 * 4;
                px[2] = 90;
            }
            if sink.push(PixelFormat::Bgrx, 64, 48, 256, Bytes::from(data)).is_err() {
                break;
            }
            shift = shift.wrapping_add(7);
            mixdog_rt::time::sleep(Duration::from_millis(33)).await;
        }
    });

    let (live, mut events) = LiveViewConnection::spawn(loopback(), vec!["video/vp8".to_owned()], Arc::clone(&shared), tokens.media_thread).unwrap();
    let mut phone = Phone::new(true).await;
    let (frames_tx, mut frames_rx) = mpsc::unbounded_channel::<(u32, u32, bool)>();
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<String>();
    let mut phone_input: Option<Arc<dyn DataChannel>> = None;
    let mut keyframes_before_loss = None;
    let mut loss_answered = false;
    let mut desktop_input = Vec::new();

    let outcome = mixdog_rt::time::timeout(BOUND, async {
        let mut decoded_frames = 0;
        loop {
            tokio::select! {
                Some(event) = events.recv() => match event {
                    LiveViewEvent::Offer { sdp } => {
                        assert!(sdp.contains("VP8"), "the offer carries VP8");
                        assert!(!sdp.contains("H264"), "and only VP8");
                        let answer = phone.answer(sdp).await;
                        live.answer(answer);
                    }
                    LiveViewEvent::Candidate { candidate } => {
                        if let Some(candidate) = candidate {
                            let _ = phone.pc.add_ice_candidate(candidate.into_init()).await;
                        }
                    }
                    LiveViewEvent::Connected { remote_certificate } => assert!(remote_certificate.is_some()),
                    LiveViewEvent::ChannelOpen => {
                        live.channel_send("hello phone".to_owned());
                    }
                    LiveViewEvent::Channel { text, received_at_ms } => {
                        assert!(received_at_ms > 0);
                        desktop_input.push(text);
                    }
                    LiveViewEvent::Failed(fault) => panic!("live view failed: {fault}"),
                },
                Some(event) = phone.events.recv() => match event {
                    PhoneEvent::Candidate(init) => live.candidate(Some(to_candidate(init))),
                    PhoneEvent::Channel(channel) => {
                        assert_eq!(channel.label().await.unwrap(), "mixdog-input");
                        phone_input = Some(Arc::clone(&channel));
                        let tx = input_tx.clone();
                        tokio::spawn(async move {
                            while let Some(event) = channel.poll().await {
                                if let DataChannelEvent::OnMessage(m) = event {
                                    let _ = tx.send(String::from_utf8(m.data.to_vec()).unwrap());
                                }
                            }
                        });
                    }
                    PhoneEvent::Track(remote) => {
                        let tx = frames_tx.clone();
                        tokio::spawn(async move { collect_frames(remote, tx).await });
                    }
                },
                Some(text) = input_rx.recv() => {
                    // The desktop's push reached the phone; the phone answers with input.
                    assert_eq!(text, "hello phone");
                    phone_input.as_ref().unwrap().send_text("{\"type\":\"input\"}").await.unwrap();
                },
                Some((w, h, key)) = frames_rx.recv() => {
                    assert_eq!((w, h), (64, 48), "decoded at the source's size");
                    decoded_frames += 1;
                    if decoded_frames == 1 {
                        assert!(key, "a viewer starts on a keyframe");
                    }
                    // The feedback goes over UDP, which may drop it: a viewer asks again until its keyframe comes.
                    if decoded_frames % 5 == 0 && !loss_answered {
                        keyframes_before_loss.get_or_insert(live.track_stats().keyframes);
                        request_picture_loss(&phone).await;
                    }
                    // The keyframe and the phone's input come in either order.
                    loss_answered |= key && keyframes_before_loss.is_some_and(|before| live.track_stats().keyframes > before);
                    if loss_answered && !desktop_input.is_empty() {
                        break;
                    }
                },
            }
        }
        decoded_frames
    })
    .await
    .expect("live view scenario within bound");
    assert!(outcome > 5);
    assert_eq!(desktop_input, vec!["{\"type\":\"input\"}".to_owned()]);
    let after = live.track_stats();
    assert!(after.keyframes > keyframes_before_loss.unwrap(), "picture loss produced a keyframe: {after:?}");
    assert_eq!((after.width, after.height), (64, 48));
    // The selected candidate pair is reported by the stack a moment after media flows.
    let last = std::sync::Mutex::new(String::new());
    let stats = mixdog_rt::time::timeout(BOUND, async {
        loop {
            let stats = live.stats().await.unwrap();
            if stats.candidate_pair.is_some() && stats.bytes_sent > 0 {
                return stats;
            }
            *last.lock().unwrap() = format!("{stats:?}");
            mixdog_rt::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("sender stats report a candidate pair: {}", last.lock().unwrap()));
    assert_eq!(stats.codec, "video/VP8");
    assert!(stats.frames_encoded > 0);
    assert_eq!(stats.candidate_pair.map(|p| p.path()), Some(CandidatePath::Direct));
    producer.abort();
    shared.stop();
}

async fn request_picture_loss(phone: &Phone) {
    for receiver in phone.pc.get_receivers().await {
        let remote = receiver.track();
        if let Some(ssrc) = remote.ssrcs().await.first() {
            let pli = PictureLossIndication { sender_ssrc: 0, media_ssrc: *ssrc };
            remote.write_rtcp(vec![Box::new(pli)]).await.unwrap();
        }
    }
}

/// Reassembles VP8 frames from RTP and decodes them with libvpx: `(width, height, keyframe)`.
async fn collect_frames(remote: Arc<dyn TrackRemote>, tx: mpsc::UnboundedSender<(u32, u32, bool)>) {
    let mut decoder = shiguredo_libvpx::Decoder::new(shiguredo_libvpx::DecoderConfig::new(shiguredo_libvpx::DecoderCodec::Vp8)).unwrap();
    let mut frame = Vec::new();
    let mut depacketizer = Vp8Packet::default();
    while let Some(event) = remote.poll().await {
        let TrackRemoteEvent::OnRtpPacket(packet) = event else {
            continue;
        };
        let payload = depacketizer.depacketize(&packet.payload).unwrap();
        frame.extend_from_slice(&payload);
        if !packet.header.marker {
            continue;
        }
        let key = frame.first().is_some_and(|b| b & 1 == 0);
        if decoder.decode(&frame).is_ok()
            && let Ok(Some(decoded)) = decoder.next_frame()
        {
            let _ = tx.send((decoded.width() as u32, decoded.height() as u32, key));
        }
        while let Ok(Some(_)) = decoder.next_frame() {}
        frame.clear();
    }
}

fn push_shade(sink: &mut super::sources::FrameSink, shade: u8) {
    sink.push(PixelFormat::Bgrx, 64, 48, 256, Bytes::from(vec![shade; 64 * 48 * 4])).unwrap();
}

/// A phone starts to watch `shared` and `change` makes the next picture once the first arrived: the step of their RTP stamps, in seconds.
async fn step_to_the_next_picture(shared: &Arc<SharedSource>, change: impl AsyncFnOnce()) -> f64 {
    let media = mixdog_rt::testing::tokens().media_thread;
    let (live, mut events) = LiveViewConnection::spawn(loopback(), vec!["video/vp8".to_owned()], Arc::clone(shared), media).unwrap();
    let mut phone = Phone::new(true).await;
    let (stamps_tx, mut stamps_rx) = mpsc::unbounded_channel::<u32>();
    let mut change = Some(change);
    let mut stamps = Vec::new();
    mixdog_rt::time::timeout(BOUND, async {
        while stamps.len() < 2 {
            tokio::select! {
                Some(event) = events.recv() => match event {
                    LiveViewEvent::Offer { sdp } => live.answer(phone.answer(sdp).await),
                    LiveViewEvent::Candidate { candidate: Some(candidate) } => {
                        let _ = phone.pc.add_ice_candidate(candidate.into_init()).await;
                    }
                    LiveViewEvent::Failed(fault) => panic!("live view failed: {fault}"),
                    _ => {}
                },
                Some(event) = phone.events.recv() => match event {
                    PhoneEvent::Candidate(init) => live.candidate(Some(to_candidate(init))),
                    PhoneEvent::Channel(_) => {}
                    PhoneEvent::Track(remote) => {
                        let tx = stamps_tx.clone();
                        tokio::spawn(async move {
                            while let Some(event) = remote.poll().await {
                                if let TrackRemoteEvent::OnRtpPacket(packet) = event
                                    && packet.header.marker
                                {
                                    let _ = tx.send(packet.header.timestamp);
                                }
                            }
                        });
                    }
                },
                Some(stamp) = stamps_rx.recv() => {
                    stamps.push(stamp);
                    if let Some(change) = change.take() {
                        change().await;
                    }
                },
            }
        }
    })
    .await
    .expect("two pictures within the bound");
    f64::from(stamps[1].wrapping_sub(stamps[0])) / 90_000.0
}

/// The step to the first change after a pause is the pause itself, not the step before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_after_a_pause_is_stamped_with_its_own_time() {
    const PAUSE: Duration = Duration::from_millis(300);
    mixdog_rt::testing::tokens();
    let (mut sink, source) = frame_feed(FrameSourceKind::Screen { display: 0 });
    let shared = SharedSource::start(Box::new(source));
    push_shade(&mut sink, 0);
    let step = step_to_the_next_picture(&shared, async || {
        mixdog_rt::time::sleep(PAUSE).await;
        push_shade(&mut sink, 200);
    })
    .await;
    assert!(step >= PAUSE.as_secs_f64(), "{step} s");
    shared.stop();
}

/// The picture a late viewer starts on may be old; its age is no part of the stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stamps_of_a_viewer_that_joins_a_still_screen_never_run_ahead_of_the_clock() {
    /// Longer than the connection takes to come up, which the bound below includes.
    const STILL: Duration = Duration::from_secs(1);
    mixdog_rt::testing::tokens();
    let (mut sink, source) = frame_feed(FrameSourceKind::Screen { display: 0 });
    let shared = SharedSource::start(Box::new(source));
    let mut other = shared.subscribe();
    push_shade(&mut sink, 0);
    other.changed().await.unwrap();
    mixdog_rt::time::sleep(STILL).await;
    let joined = std::time::Instant::now();
    let step = step_to_the_next_picture(&shared, async || push_shade(&mut sink, 200)).await;
    let clock = joined.elapsed().as_secs_f64();
    assert!(step <= clock, "{step} s of stamps in {clock} s");
    shared.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_without_vp8_gets_no_offer() {
    let tokens = mixdog_rt::testing::tokens();
    let (_sink, source) = frame_feed(FrameSourceKind::Screen { display: 0 });
    let shared = SharedSource::start(Box::new(source));
    let (_live, mut events) = LiveViewConnection::spawn(loopback(), vec!["video/H264".to_owned()], Arc::clone(&shared), tokens.media_thread).unwrap();
    let event = mixdog_rt::time::timeout(BOUND, events.recv()).await.unwrap().unwrap();
    match event {
        LiveViewEvent::Failed(fault) => {
            assert_eq!(fault.reason, PeerFailure::Unsupported);
            assert_eq!(fault.detail.as_deref(), Some("no common video codec"));
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    shared.stop();
}

/// Paused clock: the runtime advances it only when idle, so the setup deadline passes without a
/// wall-clock wait. The phone never answers the offer.
#[tokio::test(start_paused = true)]
async fn a_carrier_whose_peer_never_answers_fails_at_the_setup_budget() {
    mixdog_rt::testing::tokens();
    let (carrier, mut events) = CarrierConnection::spawn(loopback());
    carrier.offer(false);
    let started = tokio::time::Instant::now();
    let fault = mixdog_rt::time::timeout(Duration::from_secs(120), async {
        loop {
            if let CarrierEvent::Failed(fault) = events.recv().await.expect("the carrier reports before it ends") {
                break fault;
            }
        }
    })
    .await
    .expect("the carrier fails instead of waiting for ever");
    assert_eq!(fault.reason, PeerFailure::IceFailed);
    assert_eq!(fault.detail.as_deref(), Some("setup timed out"));
    assert!(started.elapsed() >= super::peer::SETUP_BUDGET);
}

/// The frame-rate cap is judged against the time the source actually ran (measured), never an
/// absolute frame count: sleeps overshoot under load, the cap's bound does not move.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn max_framerate_and_bitrate_bind_the_encoder() {
    let tokens = mixdog_rt::testing::tokens();
    let (mut sink, source) = frame_feed(FrameSourceKind::Screen { display: 0 });
    let shared = SharedSource::start(Box::new(source));
    let track = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
    let mut viewer = track.subscribe();
    let drain = tokio::spawn(async move { while viewer.next().await.is_some() {} });
    // Paints for `ms` of source time at about 30 fps; returns (frames pushed, seconds run).
    async fn run(sink: &mut super::sources::FrameSink, ms: u64) -> (u64, f64) {
        let start = std::time::Instant::now();
        let mut pushed = 0u8;
        let mut count = 0;
        while start.elapsed() < Duration::from_millis(ms) {
            pushed = pushed.wrapping_add(9);
            sink.push(PixelFormat::Bgrx, 64, 48, 256, Bytes::from(vec![pushed; 64 * 48 * 4])).unwrap();
            count += 1;
            mixdog_rt::time::sleep(Duration::from_millis(33)).await;
        }
        (count, start.elapsed().as_secs_f64())
    }
    let (pushed, _) = run(&mut sink, 1000).await;
    let free = mixdog_rt::time::timeout(BOUND, track.wait_settled()).await.expect("free encoder settles");
    assert!(free.frames_encoded * 2 >= pushed, "unconstrained keeps most frames: {free:?}");
    track
        .set_encoding(mixdog_core_api::domain::media::EncodingParams { max_bitrate_bps: Some(200_000), max_framerate: Some(10), maintain_resolution: true })
        .unwrap();
    let before = mixdog_rt::time::timeout(BOUND, track.wait_settled()).await.expect("encoder settles").frames_encoded;
    let (_, seconds) = run(&mut sink, 2000).await;
    let limited = mixdog_rt::time::timeout(BOUND, track.wait_settled()).await.expect("limited encoder settles");
    let encoded = (limited.frames_encoded - before) as f64;
    assert!(encoded <= seconds * 10.0 + 2.0, "10 fps cap over {seconds:.2}s ({encoded})");
    assert!(encoded >= 3.0, "the cap does not starve the stream ({encoded})");
    assert_eq!(limited.bitrate_bps, 200_000);
    drain.abort();
    track.stop();
    shared.stop();
}
/// Pushes `count` frames at about 30 fps from the one shared source.
async fn feed(sink: &mut super::sources::FrameSink, count: u32) {
    for n in 0..count {
        let v = (n as u8).wrapping_mul(7);
        sink.push(PixelFormat::Bgrx, 64, 48, 256, Bytes::from(vec![v; 64 * 48 * 4])).unwrap();
        mixdog_rt::time::sleep(Duration::from_millis(33)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_viewers_of_one_source_each_get_their_own_rate() {
    let tokens = mixdog_rt::testing::tokens();
    let (mut sink, source) = frame_feed(FrameSourceKind::Screen { display: 0 });
    let shared = SharedSource::start(Box::new(source));
    let slow = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
    let fast = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
    let (mut a, mut b) = (slow.subscribe(), fast.subscribe());
    let drains = [tokio::spawn(async move { while a.next().await.is_some() {} }), tokio::spawn(async move { while b.next().await.is_some() {} })];
    slow.set_encoding(EncodingParams { max_bitrate_bps: Some(150_000), max_framerate: Some(5), maintain_resolution: true }).unwrap();
    fast.set_encoding(EncodingParams { max_bitrate_bps: Some(900_000), max_framerate: None, maintain_resolution: true }).unwrap();
    let start = std::time::Instant::now();
    feed(&mut sink, 90).await;
    let seconds = start.elapsed().as_secs_f64();
    let (s, f) = mixdog_rt::time::timeout(BOUND, async { tokio::join!(slow.wait_settled(), fast.wait_settled()) }).await.expect("both viewers settle");
    assert!(s.frames_encoded as f64 <= seconds * 5.0 + 2.0, "slow viewer capped at 5 fps: {s:?}");
    assert!(f.frames_encoded > s.frames_encoded * 2, "the other viewer is not held to that cap: {f:?} vs {s:?}");
    assert_eq!((s.bitrate_bps, f.bitrate_bps), (150_000, 900_000));
    assert_eq!(slow.encoding().max_framerate, Some(5));
    assert_eq!(fast.encoding().max_framerate, None);
    drains.iter().for_each(|d| d.abort());
    slow.stop();
    fast.stop();
    shared.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_keyframe_request_reaches_only_its_own_viewer() {
    let tokens = mixdog_rt::testing::tokens();
    let (mut sink, source) = frame_feed(FrameSourceKind::Screen { display: 0 });
    let shared = SharedSource::start(Box::new(source));
    let one = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
    let two = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
    let (mut a, mut b) = (one.subscribe(), two.subscribe());
    let mut seq = 0u8;
    let push_one = |sink: &mut super::sources::FrameSink, seq: &mut u8| {
        *seq = seq.wrapping_add(7);
        sink.push(PixelFormat::Bgrx, 64, 48, 256, Bytes::from(vec![*seq; 64 * 48 * 4])).unwrap();
    };
    for _ in 0..5 {
        push_one(&mut sink, &mut seq);
        mixdog_rt::time::timeout(BOUND, async {
            let (ra, rb) = tokio::join!(a.next(), b.next());
            assert!(ra.is_some() && rb.is_some());
        })
        .await
        .expect("both viewers encode the pushed frame");
    }
    let (one_before, two_before) = (one.stats().keyframes, two.stats().keyframes);
    one.request_keyframe();
    let keyframe = mixdog_rt::time::timeout(BOUND, a.next()).await.expect("requester receives keyframe").expect("stream open");
    assert!(keyframe.keyframe, "the requester got a keyframe");
    for _ in 0..6 {
        push_one(&mut sink, &mut seq);
        mixdog_rt::time::timeout(BOUND, async {
            let (ra, rb) = tokio::join!(a.next(), b.next());
            assert!(ra.is_some() && rb.is_some());
        })
        .await
        .expect("both viewers encode subsequent frames");
    }
    assert_eq!(one.stats().keyframes, one_before + 1, "the requester got its keyframe");
    assert_eq!(two.stats().keyframes, two_before, "the other viewer did not");
    one.stop();
    two.stop();
    shared.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_viewer_that_never_reads_does_not_slow_the_other() {
    let tokens = mixdog_rt::testing::tokens();
    let (mut sink, source) = frame_feed(FrameSourceKind::Screen { display: 0 });
    let shared = SharedSource::start(Box::new(source));
    let stalled = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
    let healthy = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
    // The stalled viewer subscribes and never reads: its ring overflows.
    let _never_read = stalled.subscribe();
    let mut reader = healthy.subscribe();
    let mut delivered = 0u64;
    mixdog_rt::time::timeout(BOUND, async {
        let mut n = 0u32;
        while healthy.stats().frames_encoded < 20 || stalled.stats().frames_encoded < 20 {
            let v = (n as u8).wrapping_mul(7);
            n = n.wrapping_add(1);
            sink.push(PixelFormat::Bgrx, 64, 48, 256, Bytes::from(vec![v; 64 * 48 * 4])).unwrap();
            assert!(reader.next().await.is_some(), "healthy viewer receives each frame");
            delivered += 1;
        }
    })
    .await
    .expect("both encoders keep running while one viewer never reads");
    let healthy_stats = mixdog_rt::time::timeout(BOUND, healthy.wait_settled()).await.expect("the healthy encoder settles");
    assert!(healthy_stats.frames_encoded >= 20, "{healthy_stats:?}");
    assert!(stalled.stats().frames_encoded >= 20, "its own encoder keeps running too");
    assert!(delivered >= healthy_stats.frames_encoded.saturating_sub(4), "the healthy viewer got its pictures ({delivered})");
    healthy.stop();
    stalled.stop();
    shared.stop();
}
