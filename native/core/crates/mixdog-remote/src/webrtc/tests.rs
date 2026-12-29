//! End-to-end checks over loopback UDP: the desktop side is this module's code, the phone side is
//! a plain `webrtc` peer built here (answerer).

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use bytes::BytesMut;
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
    let (frames_tx, mut frames_rx) = mpsc::unbounded_channel::<Option<(u32, u32, bool)>>();
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<String>();
    let mut phone_input: Option<Arc<dyn DataChannel>> = None;
    // Keyframes decoded since the first request for the loss; `None` before it.
    let mut keyframes_since_loss: Option<u32> = None;
    let mut loss_answered = false;
    let mut desktop_input = Vec::new();
    let (mut decoded_frames, mut undecodable) = (0u32, 0u32);

    let outcome = mixdog_rt::time::timeout(BOUND, async {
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
                    LiveViewEvent::PhoneClosed => panic!("the phone closed nothing"),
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
                Some(frame) = frames_rx.recv() => {
                    // The stack here drops media it reads in one batch with the handshake's last flight, so the first keyframe can
                    // be lost: a viewer asks for one whenever a picture does not decode.
                    let Some((w, h, key)) = frame else {
                        undecodable += 1;
                        request_picture_loss(&phone).await;
                        continue;
                    };
                    assert_eq!((w, h), (64, 48), "decoded at the source's size");
                    decoded_frames += 1;
                    if decoded_frames == 1 {
                        assert!(key, "a viewer starts on a keyframe");
                    }
                    // A request brings at most one keyframe, and those of the undecodable pictures may still be on their way: only one
                    // more than they can bring answers the loss.
                    if key && let Some(since) = &mut keyframes_since_loss {
                        *since += 1;
                        loss_answered |= *since > undecodable;
                    }
                    // The feedback goes over UDP, which may drop it: a viewer asks again until its keyframe comes.
                    if decoded_frames % 5 == 0 && !loss_answered {
                        keyframes_since_loss.get_or_insert(0);
                        request_picture_loss(&phone).await;
                    }
                    // The keyframe and the phone's input come in either order.
                    if loss_answered && !desktop_input.is_empty() {
                        break;
                    }
                },
            }
        }
    })
    .await;
    assert!(
        outcome.is_ok(),
        "live view scenario within bound: decoded {decoded_frames}, undecodable {undecodable}, keyframes since the loss {keyframes_since_loss:?}, \
         loss answered {loss_answered}, phone channel {}, desktop input {desktop_input:?}, encoder {:?}",
        phone_input.is_some(),
        live.track_stats()
    );
    assert!(decoded_frames > 5);
    assert_eq!(desktop_input, vec!["{\"type\":\"input\"}".to_owned()]);
    let after = live.track_stats();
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

/// Reassembles VP8 frames from RTP and decodes them with libvpx: `(width, height, keyframe)`, `None` for one that does not decode.
async fn collect_frames(remote: Arc<dyn TrackRemote>, tx: mpsc::UnboundedSender<Option<(u32, u32, bool)>>) {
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
        let decoded = decoder.decode(&frame).ok().and_then(|()| decoder.next_frame().ok().flatten());
        let _ = tx.send(decoded.map(|decoded| (decoded.width() as u32, decoded.height() as u32, key)));
        while let Ok(Some(_)) = decoder.next_frame() {}
        frame.clear();
    }
}

/// A phone that leaves the view closes its channel: that is told as the phone's doing, once, and not as a failure of the connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_that_closes_the_channel_is_told_apart_from_a_failure() {
    let tokens = mixdog_rt::testing::tokens();
    let (_sink, source) = frame_feed(FrameSourceKind::Screen { display: 0 });
    let shared = SharedSource::start(Box::new(source));
    let (live, mut events) = LiveViewConnection::spawn(loopback(), vec!["video/vp8".to_owned()], Arc::clone(&shared), tokens.media_thread).unwrap();
    let mut phone = Phone::new(true).await;
    let mut channel: Option<Arc<dyn DataChannel>> = None;
    let mut open = false;
    mixdog_rt::time::timeout(BOUND, async {
        loop {
            tokio::select! {
                Some(event) = events.recv() => match event {
                    LiveViewEvent::Offer { sdp } => live.answer(phone.answer(sdp).await),
                    LiveViewEvent::Candidate { candidate: Some(candidate) } => {
                        let _ = phone.pc.add_ice_candidate(candidate.into_init()).await;
                    }
                    LiveViewEvent::ChannelOpen => open = true,
                    LiveViewEvent::PhoneClosed => {
                        assert!(open && channel.is_none(), "only after the phone closed it");
                        break;
                    }
                    LiveViewEvent::Failed(fault) => panic!("live view failed: {fault}"),
                    _ => {}
                },
                Some(event) = phone.events.recv() => match event {
                    PhoneEvent::Candidate(init) => live.candidate(Some(to_candidate(init))),
                    PhoneEvent::Channel(arrived) => channel = Some(arrived),
                    PhoneEvent::Track(_) => {}
                },
            }
            if open && let Some(channel) = channel.take() {
                channel.close().await.unwrap();
            }
        }
    })
    .await
    .expect("the phone's close reaches the desktop");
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
