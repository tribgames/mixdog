use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::future::BoxFuture;
use mixdog_app_protocol::limits::{CloseCode, Limits};
use mixdog_app_server_transport::ConnectionHub;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::sink::{ConnectionSink, LaneRecovery, Reservation};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::local::{Accept, LocalDialer};
use super::{Bridge, DialError, Dialer, Frame, PhoneSink, Settling, TO_PHONE_BYTES, ToPhone, UpEvent, Upstream};
use crate::e2ee::{Challenge, Channel, ClientHandshakeOptions, ControlLane, ServerIdentity, Wire, accept_client_hello, create_client_handshake};
use crate::media::{ByteSource, MediaSources, SourceFailure};
use crate::registry::DeviceRegistry;
use crate::transport::consts::PING_MS;
use crate::transport::control::ack_json;
use crate::transport::coordinator::EndReason;
use crate::transport::frame::{Message, RecordMessage, decode_message, encode_control};
use crate::transport::receiver::Receiver;
use crate::transport::session::{SessionEnv, TransportSession};
use crate::webrtc::config::IceServer;

/// A phone whose stream takes nothing until it is `back`: each frame gets its place and stays unsettled, as on a transport session
/// kept for the phone's return. `handed` counts the core's frames, `closed` the closes, `gone` the ends of the core connection told.
struct AwayPhone {
    handed: watch::Sender<usize>,
    closed: watch::Sender<usize>,
    gone: watch::Sender<usize>,
    back: watch::Receiver<bool>,
}

#[async_trait]
impl PhoneSink for AwayPhone {
    async fn deliver(&self, message: ToPhone) {
        if let Some(rest) = self.hand_over(message).await {
            rest.await;
        }
    }

    async fn hand_over(&self, message: ToPhone) -> Option<Settling> {
        let counter = if matches!(message, ToPhone::Frame { .. }) { &self.handed } else { &self.closed };
        counter.send_modify(|count| *count += 1);
        let mut back = self.back.clone();
        Some(Box::pin(async move {
            let _ = back.wait_for(|back| *back).await;
        }))
    }

    fn core_not_live(&self, _peer_id: &str, _generation: u64) {
        self.gone.send_modify(|count| *count += 1);
    }
}

/// A bridge to the in-process core over `hub` for an away phone, and the core's side of each connection it dials.
struct Rig {
    bridge: Bridge,
    accepted: Arc<Mutex<Vec<mixdog_app_server_transport::AcceptedConnection>>>,
    dialed: watch::Receiver<usize>,
    handed: watch::Receiver<usize>,
    closed: watch::Receiver<usize>,
    gone: watch::Receiver<usize>,
    back: watch::Sender<bool>,
}

fn rig(hub: &ConnectionHub) -> Rig {
    let accepted = Arc::new(Mutex::new(Vec::new()));
    let (dialed_tx, dialed) = watch::channel(0);
    let accept: Accept = {
        let accepted = accepted.clone();
        Arc::new(move |connection| {
            accepted.lock().unwrap().push(connection);
            dialed_tx.send_modify(|dialed| *dialed += 1);
        })
    };
    let dialer = Arc::new(LocalDialer::new(hub.clone(), accept, Arc::new(DeviceRegistry::default())));
    let (handed_tx, handed) = watch::channel(0);
    let (closed_tx, closed) = watch::channel(0);
    let (gone_tx, gone) = watch::channel(0);
    let (back, back_rx) = watch::channel(false);
    let bridge = Bridge::new(dialer, Arc::new(AwayPhone { handed: handed_tx, closed: closed_tx, gone: gone_tx, back: back_rx }));
    Rig { bridge, accepted, dialed, handed, closed, gone, back }
}

/// An answer of about 4 MiB as the core sends a download's read.
fn answer(id: u32) -> Bytes {
    Bytes::from(format!(r#"{{"id":{id},"result":{{"data":"{}"}}}}"#, "A".repeat((4 << 20) / 3 * 4)))
}

/// A download's three 4 MiB reads answered to a phone on its leg that takes nothing yet, under the production limits (the core's
/// control reserve takes one answer the socket has not taken, of any size): each is sent once the one before it was read. The first
/// answer takes most of the peer's room, the second waits for the rest of it, the third waits in the core. Through ten minutes and
/// more of the core's heartbeat ticks the bridge reads nothing more and the core keeps the connection; once the phone takes frames
/// the other two answers reach it over the same connection.
#[tokio::test(start_paused = true)]
async fn a_bridge_waiting_for_a_slow_phone_keeps_its_core_connection_through_ten_minutes() {
    mixdog_rt::testing::tokens();
    let limits = Limits::default();
    let tick = Duration::from_millis(limits.heartbeat_tick_ms);
    let hub = ConnectionHub::new(limits).expect("valid limits");
    let Rig { bridge, accepted, mut dialed, mut handed, closed, gone, back } = rig(&hub);
    let generation = bridge.client_open("p1");

    dialed.wait_for(|dialed| *dialed == 1).await.expect("dialed");
    let sink = accepted.lock().unwrap()[0].sink.clone();
    assert!(2 * answer(1).len() > TO_PHONE_BYTES as usize, "two answers do not fit the room together");
    sink.send_control(answer(1)).expect("queued");
    handed.wait_for(|handed| *handed == 1).await.expect("the first answer has its place");
    sink.send_control(answer(2)).expect("queued");
    while !bridge.stalled("p1", generation) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    sink.send_control(answer(3)).expect("queued in the core");

    let window = Duration::from_secs(10 * 60);
    for _ in 0..window.as_millis() / tick.as_millis() + 4 {
        tokio::time::sleep(tick).await;
        hub.heartbeat_tick();
    }
    assert!(!sink.is_closed(), "the core closed the connection: {:?}", sink.close_code());
    assert_eq!((*handed.borrow(), *closed.borrow(), *gone.borrow()), (1, 0, 0), "the bridge read nothing past its room");

    back.send_replace(true);
    tokio::time::timeout(tick, handed.wait_for(|handed| *handed == 3)).await.expect("the other answers reach the phone").expect("open");
    assert!(!sink.is_closed() && *closed.borrow() == 0, "the transfer goes on over the same connection");
}

/// The same slow phone under the production limits, its bridge holding an answer it has no room for, so it reads nothing of the
/// core's connection: when that connection begins to end, the bridge sees it at once from the connection's own end, not at a
/// heartbeat tick and not by reading what the phone has not made room for, and from then on the connection no longer counts as live.
#[tokio::test(start_paused = true)]
async fn a_bridge_waiting_for_a_slow_phone_sees_its_core_connection_end_at_once() {
    mixdog_rt::testing::tokens();
    let limits = Limits::default();
    let tick = Duration::from_millis(limits.heartbeat_tick_ms);
    let hub = ConnectionHub::new(limits).expect("valid limits");
    let Rig { bridge, accepted, mut dialed, mut handed, closed, mut gone, back: _back } = rig(&hub);
    let generation = bridge.client_open("p1");

    dialed.wait_for(|dialed| *dialed == 1).await.expect("dialed");
    let sink = accepted.lock().unwrap()[0].sink.clone();
    sink.send_control(answer(1)).expect("queued");
    handed.wait_for(|handed| *handed == 1).await.expect("the first answer has its place");
    sink.send_control(answer(2)).expect("queued");
    let stalled = async {
        while !bridge.stalled("p1", generation) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(tick / 2, stalled).await.expect("the second answer waits for room");
    assert!(bridge.core_live("p1", generation), "unread, a connection with an end of its own still counts as live");

    sink.close(CloseCode::GoingAway);
    assert!(!bridge.core_live("p1", generation), "its end counts at once");
    tokio::time::timeout(tick / 2, gone.wait_for(|gone| *gone == 1)).await.expect("told before any heartbeat tick").expect("open");
    assert_eq!((*handed.borrow(), *closed.borrow()), (1, 0), "told with nothing more read: the close waits behind the held answer");
}

/// A phone that is away (its session kept, its stream taking nothing) is never made the core's to wait on, under the production
/// limits: each answer is read as the core sends it and handed to the session, its place in the room given back, so a second large
/// answer (which the core's reserve would hold back while the first sat unread, with every serialized request behind it) finds the
/// reserve free. Through the ten-minute window and more of the core's heartbeat ticks the connection stays, and once the phone is
/// back the answers settle over it.
#[tokio::test(start_paused = true)]
async fn an_away_phones_core_connection_is_read_on_through_the_window() {
    mixdog_rt::testing::tokens();
    let limits = Limits::default();
    let tick = Duration::from_millis(limits.heartbeat_tick_ms);
    let hub = ConnectionHub::new(limits).expect("valid limits");
    let Rig { bridge, accepted, mut dialed, mut handed, closed, gone, back } = rig(&hub);
    let generation = bridge.client_open("p1");
    dialed.wait_for(|dialed| *dialed == 1).await.expect("dialed");
    let sink = accepted.lock().unwrap()[0].sink.clone();
    while !bridge.core_live("p1", generation) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    bridge.set_away("p1", generation, true);

    for id in 1..=3 {
        sink.send_control(answer(id)).expect("the core's reserve is free");
        tokio::time::timeout(tick, handed.wait_for(|handed| *handed == id as usize)).await.expect("read at once").expect("open");
    }
    assert!(!bridge.stalled("p1", generation), "the room is free: three answers past it were handed over");
    let window = Duration::from_secs(10 * 60);
    for _ in 0..window.as_millis() / tick.as_millis() + 4 {
        tokio::time::sleep(tick).await;
        hub.heartbeat_tick();
    }
    assert!(!sink.is_closed(), "the core closed the connection: {:?}", sink.close_code());
    assert_eq!((*closed.borrow(), *gone.borrow()), (0, 0));
    assert!(bridge.core_live("p1", generation));

    bridge.set_away("p1", generation, false);
    back.send_replace(true);
    sink.send_control(answer(4)).expect("queued");
    tokio::time::timeout(tick, handed.wait_for(|handed| *handed == 4)).await.expect("the transfer goes on").expect("open");
    assert!(!sink.is_closed() && *closed.borrow() == 0, "over the same connection");
}

struct NoRecovery;

impl LaneRecovery for NoRecovery {
    fn recover(&self, _: SubscriptionId, _: Reservation) {}
}

/// The core connection of a phone is told that its phone is away and back: a thread's frames stay in the core meanwhile, answers are
/// read on, and the frames follow at the phone's return. A phone that left while the dial was still out counts the same.
#[tokio::test(start_paused = true)]
async fn an_away_phones_threads_wait_in_the_core_until_its_return() {
    mixdog_rt::testing::tokens();
    for left_before_the_dial in [false, true] {
        let hub = ConnectionHub::new(Limits::default()).expect("valid limits");
        let Rig { bridge, accepted, mut dialed, mut handed, closed: _closed, gone: _gone, back: _back } = rig(&hub);
        let generation = bridge.client_open("p1");
        if left_before_the_dial {
            bridge.set_away("p1", generation, true);
        }
        dialed.wait_for(|dialed| *dialed == 1).await.expect("dialed");
        while !bridge.core_live("p1", generation) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        if !left_before_the_dial {
            bridge.set_away("p1", generation, true);
        }
        let sink = accepted.lock().unwrap()[0].sink.clone();
        let (thread, release) = sink.open_lane(SubscriptionId::from("t"), Arc::new(NoRecovery)).expect("open");
        thread.snapshot_is(1_000);
        sink.send_control_release(Bytes::from_static(b"{}"), release).expect("queued");
        handed.wait_for(|handed| *handed == 1).await.expect("the answer is read on");

        let frame = Bytes::from_static(br#"{"method":"item/completed"}"#);
        let missed = frame.len() as u64;
        thread.push(thread.try_reserve(frame.len()).expect("room"), frame);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(*handed.borrow(), 1, "left_before_the_dial={left_before_the_dial}: the thread waits in the core");
        assert_eq!((bridge.queued_bytes("p1", generation), bridge.held_bytes("p1", generation)), (0, missed), "counted as held for the phone");
        bridge.set_away("p1", generation, false);
        handed.wait_for(|handed| *handed == 2).await.expect("it follows at the return");
        assert_eq!(bridge.held_bytes("p1", generation), 0);
    }
}

/// When a frame for an away phone still finds no room (frames it was handed before it went away fill it), the bridge would stop
/// reading and leave the core waiting on that phone: instead the connection stops counting as live at once and the sink is told, so
/// the kept session is closed. Going away with the room already held up does the same.
#[tokio::test(start_paused = true)]
async fn an_away_phone_that_would_leave_its_core_waiting_stops_counting_as_live() {
    mixdog_rt::testing::tokens();
    for away_first in [true, false] {
        let limits = Limits::default();
        let tick = Duration::from_millis(limits.heartbeat_tick_ms);
        let hub = ConnectionHub::new(limits).expect("valid limits");
        let Rig { bridge, accepted, mut dialed, mut handed, closed: _closed, mut gone, back: _back } = rig(&hub);
        let generation = bridge.client_open("p1");
        dialed.wait_for(|dialed| *dialed == 1).await.expect("dialed");
        let sink = accepted.lock().unwrap()[0].sink.clone();
        // Handed while the phone was still on its leg: it keeps its place until the stream takes it.
        sink.send_control(answer(1)).expect("queued");
        handed.wait_for(|handed| *handed == 1).await.expect("the first answer has its place");
        if away_first {
            bridge.set_away("p1", generation, true);
            assert_eq!(*gone.borrow(), 0, "nothing waits yet");
            sink.send_control(answer(2)).expect("queued");
        } else {
            sink.send_control(answer(2)).expect("queued");
            while !bridge.stalled("p1", generation) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert!(bridge.core_live("p1", generation), "a slow phone on its leg still counts");
            bridge.set_away("p1", generation, true);
        }
        tokio::time::timeout(tick / 2, gone.wait_for(|gone| *gone == 1)).await.expect("told at once").expect("open");
        assert!(!bridge.core_live("p1", generation), "away_first={away_first}: it no longer counts");
    }
}

/// A core whose every connection the test drives, with an end signal of its own as the in-process one has, counting what the bridge
/// read of it.
struct ScriptedCore {
    dialed: tokio::sync::mpsc::UnboundedSender<tokio::sync::mpsc::UnboundedSender<UpEvent>>,
    read: Arc<AtomicUsize>,
}

struct Scripted {
    events: tokio::sync::mpsc::UnboundedReceiver<UpEvent>,
    read: Arc<AtomicUsize>,
    end: CancellationToken,
}

#[async_trait]
impl Upstream for Scripted {
    async fn send(&mut self, _: Frame) -> Result<(), DialError> {
        Ok(())
    }

    async fn recv(&mut self) -> Option<UpEvent> {
        let event = self.events.recv().await;
        self.read.fetch_add(1, Ordering::SeqCst);
        event
    }

    async fn close(&mut self, _: u16) {}

    fn end_signal(&self) -> Option<CancellationToken> {
        Some(self.end.clone())
    }
}

#[async_trait]
impl Dialer for ScriptedCore {
    async fn dial(&self, _: &str) -> Result<Box<dyn Upstream>, DialError> {
        let (script, events) = tokio::sync::mpsc::unbounded_channel();
        let _ = self.dialed.send(script);
        Ok(Box::new(Scripted { events, read: self.read.clone(), end: CancellationToken::new() }))
    }
}

/// Hands each core frame to the phone's transport session, as the runtime's sink does.
#[derive(Default)]
struct ToSession(OnceLock<Arc<TransportSession>>);

#[async_trait]
impl PhoneSink for ToSession {
    async fn deliver(&self, message: ToPhone) {
        if let Some(rest) = self.hand_over(message).await {
            rest.await;
        }
    }

    async fn hand_over(&self, message: ToPhone) -> Option<Settling> {
        let ToPhone::Frame { frame: Frame::Text(text), .. } = message else { return None };
        let sent = self.0.get()?.send(&text, false);
        Some(Box::pin(async move {
            let _ = sent.await;
        }))
    }
}

struct NoSources;

#[async_trait]
impl MediaSources for NoSources {
    async fn gallery(&self, _: &str, _: &str) -> Result<Option<Box<dyn ByteSource>>, SourceFailure> {
        Ok(None)
    }

    async fn download(&self, _: &str, _: &str) -> Option<Box<dyn ByteSource>> {
        None
    }
}

/// What the PC's session wrote on the relay, in order; `changed` counts the writes.
struct Written {
    messages: Mutex<Vec<Vec<u8>>>,
    changed: watch::Sender<usize>,
}

struct RelayEnv(Arc<Written>);

impl SessionEnv for RelayEnv {
    fn relay_write(&self, _: &str, message: Vec<u8>) -> BoxFuture<'static, bool> {
        self.0.messages.lock().unwrap().push(message);
        self.0.changed.send_modify(|count| *count += 1);
        Box::pin(async { true })
    }

    fn deliver(&self, _: &str, _: String) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn ended(&self, _: &str, reason: &str) {
        panic!("the session ended: {reason}");
    }

    fn resolve_ice(&self) -> BoxFuture<'static, Vec<IceServer>> {
        Box::pin(async { Vec::new() })
    }

    fn ice_in_hand(&self) -> Option<Vec<IceServer>> {
        Some(Vec::new())
    }

    fn live(&self, _: &str) {}

    fn background(&self, _: &str) {}

    fn media_sources(&self) -> Arc<dyn MediaSources> {
        Arc::new(NoSources)
    }

    fn pack_lane(&self) -> mixdog_rt::CpuBulk {
        mixdog_rt::testing::tokens().cpu_bulk
    }
}

/// The phone's end of the stream: what it has taken of the PC's relay messages, and every message it opened, in order.
struct Phone {
    channel: Channel,
    receiver: Receiver,
    taken: usize,
    seen: Vec<Value>,
}

impl Phone {
    /// Takes the relay messages from where it stopped up to `upto` and opens every record now complete, in order.
    fn take(&mut self, written: &Written, upto: Option<usize>) {
        let messages = written.messages.lock().unwrap().clone();
        let upto = upto.unwrap_or(messages.len());
        for raw in &messages[self.taken..upto] {
            if let Message::Record(record) = decode_message(raw).expect("a conforming message") {
                self.receiver.accept(&record, 0);
            }
        }
        self.taken = upto;
        while let Some((sequence, box_bytes)) = self.receiver.next().map(|(sequence, bytes)| (sequence, bytes.to_vec())) {
            let plain = self.channel.open(Wire::Binary(&box_bytes)).expect("the box opens");
            self.receiver.commit(sequence, 0).expect("in order");
            let message: Value = serde_json::from_slice(&plain).expect("JSON");
            if message["type"] == "e2ee-ready" {
                self.channel.confirm_handshake(&message).expect("the handshake is confirmed");
            }
            self.seen.push(message);
        }
    }

    /// Its resume point on a new leg: the ack of what it holds.
    fn resume_ack(&mut self) -> Vec<u8> {
        self.receiver.carrier_changed(0);
        let due = self.receiver.ack_due(0).expect("an ack is due at a carrier change");
        self.receiver.ack_sent(due.through);
        let boxed = self.channel.seal_control(ack_json(due.through, &due.ranges).as_bytes(), &ControlLane::Relay).expect("sealed");
        encode_control(&boxed).expect("a control message")
    }
}

/// `len` base64 characters no compression shrinks much.
fn noise(len: usize) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            char::from(ALPHABET[(state >> 58) as usize])
        })
        .collect()
}

/// The relay messages of record `sequence` written so far, at their indices, and how many make it whole.
fn parts_of(written: &Written, sequence: u64) -> (Vec<usize>, usize) {
    let messages = written.messages.lock().unwrap();
    let mut at = Vec::new();
    let mut count = 0;
    for (index, raw) in messages.iter().enumerate() {
        if let Ok(Message::Record(record)) = decode_message(raw)
            && record.sequence() == sequence
        {
            at.push(index);
            count = match record {
                RecordMessage::Chunk { count, .. } => count as usize,
                RecordMessage::App { .. } => 1,
            };
        }
    }
    (at, count)
}

/// Waits, a write at a time, until `done` holds.
async fn until(changes: &mut watch::Receiver<usize>, mut done: impl FnMut() -> bool) {
    let waiting = async {
        while !done() {
            changes.changed().await.expect("the session writes on");
        }
    };
    tokio::time::timeout(Duration::from_secs(30), waiting).await.expect("it came");
}

/// The phone's view of a scripted core: a large reply, then an approval request and a transcript update. With `away`, the phone's
/// leg ends while the reply is in flight (it got only the first half of the reply's record), the session is kept, the core sends the
/// approval request and the transcript update meanwhile (read on and held by the kept session, nothing of them written), and the
/// phone takes the session up on a new leg with its resume ack.
async fn phone_sees(away: bool) -> Vec<Value> {
    mixdog_rt::testing::tokens();
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&["binaryFrames", "transportWebrtc", "mediaE2ee"]);
    let options = ClientHandshakeOptions { transport: true, ..Default::default() };
    let (hello, channel) = create_client_handshake(&identity.pairing(), &challenge, options).unwrap();
    let pc = accept_client_hello(&identity, &challenge, &hello).unwrap();
    let ready = json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation().unwrap() });
    let written = Arc::new(Written { messages: Mutex::new(Vec::new()), changed: watch::channel(0).0 });
    let mut changes = written.changed.subscribe();
    let session = TransportSession::open(Arc::new(RelayEnv(written.clone())), "p1", "cred-1".to_owned(), challenge.challenge(), pc);
    session.send(&ready.to_string(), false).await.unwrap();

    let (dialed, mut connections) = tokio::sync::mpsc::unbounded_channel();
    let read = Arc::new(AtomicUsize::new(0));
    let sink = Arc::new(ToSession::default());
    let _ = sink.0.set(session.clone());
    let bridge = Bridge::new(Arc::new(ScriptedCore { dialed, read: read.clone() }), sink);
    const OPEN: u64 = 7;
    bridge.client_open_as("p1", OPEN);
    let core = tokio::time::timeout(Duration::from_secs(5), connections.recv()).await.expect("dialed").unwrap();

    let mut phone = Phone { channel, receiver: Receiver::new(), taken: 0, seen: Vec::new() };
    until(&mut changes, || parts_of(&written, 1).0.len() == 1).await;
    phone.take(&written, None);

    let reply = format!(r#"{{"jsonrpc":"2.0","id":1,"result":{{"data":"{}"}}}}"#, noise(600 << 10));
    core.send(UpEvent::Frame(Frame::Text(reply))).unwrap();
    until(&mut changes, || {
        let (at, count) = parts_of(&written, 2);
        count > 1 && at.len() == count
    })
    .await;
    let approval = r#"{"jsonrpc":"2.0","id":"approval-1","method":"approval/request","params":{"threadId":"t1","tool":"shell"}}"#;
    let update = r#"{"jsonrpc":"2.0","method":"thread/event","feed":{"id":"t1","epoch":"e1","seq":7},"params":{"text":"done"}}"#;

    if away {
        let (at, count) = parts_of(&written, 2);
        phone.take(&written, Some(at[count / 2]));
        assert_eq!(phone.seen.len(), 1, "the reply did not reach the phone whole before its leg ended");
        session.relay_detached();
        bridge.set_away("p1", OPEN, true);
        let (reads, held, sent) =
            (read.load(Ordering::SeqCst), session.held_bytes() as u64 + bridge.queued_bytes("p1", OPEN), written.messages.lock().unwrap().len());
        for frame in [approval, update] {
            core.send(UpEvent::Frame(Frame::Text(frame.to_owned()))).unwrap();
        }
        let read_on = async {
            while read.load(Ordering::SeqCst) < reads + 2 || bridge.queued_bytes("p1", OPEN) > 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), read_on).await.expect("what the core sent while the phone was away was read on");
        assert!(session.held_bytes() as u64 > held, "the kept session holds it");
        assert_eq!(written.messages.lock().unwrap().len(), sent, "nothing was written while kept");
        assert!(bridge.core_live("p1", OPEN), "the same core connection stays");

        session.relay_attached();
        bridge.set_away("p1", OPEN, false);
        phone.taken = sent;
        session.receive_relay(&phone.resume_ack());
    } else {
        for frame in [approval, update] {
            core.send(UpEvent::Frame(Frame::Text(frame.to_owned()))).unwrap();
        }
    }
    until(&mut changes, || {
        phone.take(&written, None);
        phone.seen.len() >= 4
    })
    .await;
    session.close(EndReason::SessionEnded);
    phone.seen
}

/// A resume after the session was kept shows the phone exactly what an uninterrupted session shows, each message once and in order:
/// the reply that was in flight when its leg ended (replayed from the phone's resume ack under the same sequence), then the approval
/// request and the transcript update the core sent while the phone was away.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_session_shows_the_phone_what_an_uninterrupted_one_shows() {
    let uninterrupted = phone_sees(false).await;
    let kinds: Vec<Value> = uninterrupted.iter().map(|message| json!([message["type"], message["id"], message["method"]])).collect();
    assert_eq!(
        kinds,
        [json!(["e2ee-ready", null, null]), json!([null, 1, null]), json!([null, "approval-1", "approval/request"]), json!([null, null, "thread/event"])]
    );
    // Each run is its own E2EE session: its `e2ee-ready` names its own transcript.
    let resumed = phone_sees(true).await;
    assert_eq!(resumed[0]["type"], "e2ee-ready");
    assert_eq!(resumed[1..], uninterrupted[1..], "the resumed session shows the same messages, once each, in order");
}

/// A session with nothing to time rests between its pings, two seconds apart, instead of waking every 25 ms.
#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_session_is_not_woken_between_its_pings() {
    mixdog_rt::testing::tokens();
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&["binaryFrames", "transportWebrtc", "mediaE2ee"]);
    let options = ClientHandshakeOptions { transport: true, ..Default::default() };
    let (hello, channel) = create_client_handshake(&identity.pairing(), &challenge, options).unwrap();
    let pc = accept_client_hello(&identity, &challenge, &hello).unwrap();
    let ready = json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation().unwrap() });
    let written = Arc::new(Written { messages: Mutex::new(Vec::new()), changed: watch::channel(0).0 });
    let mut changes = written.changed.subscribe();
    let session = TransportSession::open(Arc::new(RelayEnv(written.clone())), "p1", "cred-1".to_owned(), challenge.challenge(), pc);
    session.send(&ready.to_string(), false).await.unwrap();
    let mut phone = Phone { channel, receiver: Receiver::new(), taken: 0, seen: Vec::new() };
    until(&mut changes, || parts_of(&written, 1).0.len() == 1).await;
    phone.take(&written, None);
    session.receive_relay(&phone.resume_ack());

    let before = session.ticker_wakes();
    let began = std::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let woke = session.ticker_wakes() - before;
    // A loaded machine may hold the sleep past further pings, each of which wakes the session.
    let pings = began.elapsed().as_millis() as u64 / PING_MS;
    assert!(woke <= 3 + 2 * pings, "woken {woke} times in {:?}", began.elapsed());
    session.close(EndReason::SessionEnded);
}

/// A phone sink whose hand-over completes only once `open` is set, as a session busy taking the frame before it.
struct SlowHandOver {
    open: watch::Receiver<bool>,
    handing: watch::Sender<usize>,
}

#[async_trait]
impl PhoneSink for SlowHandOver {
    async fn deliver(&self, message: ToPhone) {
        if let Some(rest) = self.hand_over(message).await {
            rest.await;
        }
    }

    async fn hand_over(&self, _: ToPhone) -> Option<Settling> {
        self.handing.send_modify(|count| *count += 1);
        let _ = self.open.clone().wait_for(|open| *open).await;
        None
    }
}

/// A frame the bridge read counts as queued there until its session has taken it: while the hand-over is under way the bridge still
/// counts it, so what a kept session holds is never out of both counts.
#[tokio::test]
async fn a_frame_counts_in_the_bridge_until_its_session_took_it() {
    mixdog_rt::testing::tokens();
    let (open, open_rx) = watch::channel(false);
    let (handing_tx, mut handing) = watch::channel(0);
    let (dialed, mut connections) = tokio::sync::mpsc::unbounded_channel();
    let read = Arc::new(AtomicUsize::new(0));
    let bridge = Bridge::new(Arc::new(ScriptedCore { dialed, read }), Arc::new(SlowHandOver { open: open_rx, handing: handing_tx }));
    let generation = bridge.client_open("p1");
    let core = tokio::time::timeout(Duration::from_secs(5), connections.recv()).await.expect("dialed").unwrap();
    let frame = r#"{"jsonrpc":"2.0","method":"thread/event","params":{"text":"done"}}"#;
    core.send(UpEvent::Frame(Frame::Text(frame.to_owned()))).unwrap();
    tokio::time::timeout(Duration::from_secs(5), handing.wait_for(|handing| *handing == 1)).await.expect("handed over").expect("open");
    assert_eq!(bridge.queued_bytes("p1", generation), frame.len() as u64, "counted while its hand-over is under way");
    open.send_replace(true);
    let taken = async {
        while bridge.queued_bytes("p1", generation) > 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), taken).await.expect("no longer the bridge's once its session took it");
}

/// A message handed to a kept session counts in what it holds from the moment it is handed over, through its packing off the
/// runtime, until it is in the session's queue: at no point in between is it out of the count. One runtime thread: each yield lets
/// the packing go on a step, and the count is read between every two.
#[tokio::test]
async fn a_kept_session_counts_a_message_while_it_is_packed() {
    mixdog_rt::testing::tokens();
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&["binaryFrames", "transportWebrtc", "mediaE2ee"]);
    let options = ClientHandshakeOptions { transport: true, ..Default::default() };
    let (hello, _channel) = create_client_handshake(&identity.pairing(), &challenge, options).unwrap();
    let pc = accept_client_hello(&identity, &challenge, &hello).unwrap();
    let written = Arc::new(Written { messages: Mutex::new(Vec::new()), changed: watch::channel(0).0 });
    let session = TransportSession::open(Arc::new(RelayEnv(written)), "p1", "cred-1".to_owned(), challenge.challenge(), pc);
    session.relay_detached();
    let before = session.held_bytes();
    let message = format!(r#"{{"jsonrpc":"2.0","id":1,"result":{{"data":"{}"}}}}"#, noise(1 << 20));
    let _sent = session.send(&message, false);
    for _ in 0..64 {
        assert!(session.held_bytes() >= before + message.len() / 2, "the message is counted at every step");
        tokio::task::yield_now().await;
    }
}
