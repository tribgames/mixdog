//! The E2EE channel is a stand-in (see the fixture's `convention`): the boxes are `magic | u64 sequence | 12 zero bytes | JSON |
//! 16 zero bytes`, control messages boxed as canonical JSON. The phone's inputs are the recorded bytes.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use base64::Engine;
use mixdog_remote::e2ee::ControlLane;
use mixdog_remote::e2ee::ControlOpen;
use mixdog_remote::transport::coordinator::Coordinator;
use mixdog_remote::transport::coordinator::Ended;
use mixdog_remote::transport::coordinator::Host;
use mixdog_remote::transport::coordinator::LocalOffer;
use mixdog_remote::transport::coordinator::PeerChannel;
use mixdog_remote::transport::coordinator::PeerInit;
use mixdog_remote::transport::coordinator::SealFault;
use mixdog_remote::transport::coordinator::SendError;
use mixdog_remote::transport::coordinator::SendOptions;
use mixdog_remote::transport::coordinator::SendResult;
use mixdog_remote::transport::coordinator::Sent;
use mixdog_remote::transport::coordinator::Settle;
use mixdog_remote::transport::coordinator::StreamChannel;
use mixdog_remote::transport::coordinator::Timer;
use mixdog_remote::transport::coordinator::prepare_send;
use mixdog_remote::transport::signal::CloseReason;
use mixdog_remote::transport::split::AssemblyPool;
use mixdog_remote::transport::split::RecordFormat;
use mixdog_remote::webrtc::config::Candidate;
use mixdog_remote::webrtc::signal::Fingerprint;
use mixdog_remote::webrtc::signal::candidate_json;
use mixdog_remote::webrtc::signal::ice_servers_json;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

const APP_MAGIC: [u8; 4] = [0x4d, 0x58, 0x45, 0x01];
const CONTROL_MAGIC: [u8; 4] = [0x4d, 0x58, 0x43, 0x01];

fn fingerprint_text() -> String {
    (0..32).map(|i| format!("{:02X}", i + 16)).collect::<Vec<_>>().join(":")
}

fn sdp() -> String {
    format!("v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\na=fingerprint:sha-256 {}\r\n", fingerprint_text())
}

fn fingerprints() -> Vec<Fingerprint> {
    vec![Fingerprint { algorithm: "sha-256".into(), value: fingerprint_text() }]
}

fn make_box(magic: [u8; 4], sequence: u64, text: impl AsRef<[u8]>) -> Vec<u8> {
    let text = text.as_ref();
    let mut out = Vec::with_capacity(40 + text.len());
    out.extend_from_slice(&magic);
    out.extend_from_slice(&sequence.to_be_bytes());
    out.extend_from_slice(&[0; 12]);
    out.extend_from_slice(text);
    out.extend_from_slice(&[0; 16]);
    out
}

fn open_box(bytes: &[u8], magic: [u8; 4]) -> Result<(u64, Vec<u8>), ()> {
    if bytes.len() < 40 || bytes[..4] != magic || bytes[bytes.len() - 16..].iter().any(|b| *b != 0) {
        return Err(());
    }
    let sequence = u64::from_be_bytes(bytes[4..12].try_into().expect("8 bytes"));
    Ok((sequence, bytes[24..bytes.len() - 16].to_vec()))
}

/// JSON with every object's keys sorted: the recorder's `canon`.
fn canon(value: &Value) -> String {
    match value {
        Value::Object(fields) => {
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort();
            let body: Vec<String> = keys.into_iter().map(|key| format!("{}:{}", Value::String(key.clone()), canon(&fields[key]))).collect();
            format!("{{{}}}", body.join(","))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(canon).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

fn lane_key(lane: &ControlLane) -> String {
    match lane {
        ControlLane::Relay => "relay".to_owned(),
        ControlLane::Direct { epoch, connection_id } => format!("direct:{epoch}:{connection_id}"),
    }
}

fn bytes_record(bytes: &[u8]) -> Value {
    if bytes.len() > 256 { json!({ "len": bytes.len(), "sha256": hex(&Sha256::digest(bytes)) }) } else { json!({ "hex": hex(bytes) }) }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn with(mut entry: Value, extra: Value) -> Value {
    if let (Some(entry), Value::Object(extra)) = (entry.as_object_mut(), extra) {
        entry.extend(extra);
    }
    entry
}

/// What the fakes share: the effect log, the settled results and the options of the scenario.
struct Shared {
    effects: Vec<Value>,
    results: Vec<Value>,
    options: Value,
    refuse: bool,
    buffered: usize,
    encrypt: Option<String>,
    seal_control: Option<String>,
    pending_deliver: usize,
    meters: Vec<String>,
    tickets: HashMap<u64, Value>,
    peers: Vec<String>,
    creates: u64,
    minted: u8,
    /// Every relay message, as written.
    relay_raw: Vec<Vec<u8>>,
    /// Every message written to a direct app channel.
    direct_raw: Vec<Vec<u8>>,
}

/// The shared state behind a lock, so the stand-ins can ride in a Send coordinator.
struct Guarded(std::sync::Mutex<Shared>);

impl Guarded {
    fn borrow(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn borrow_mut(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.borrow()
    }
}

type Log = std::sync::Arc<Guarded>;

struct ChannelFake {
    log: Log,
    encrypt_sequence: u64,
    control_sequence: u64,
    lanes: HashMap<String, (&'static str, u64)>,
    /// Runs as each application record is sealed, with its sequence.
    on_seal: Option<Box<dyn FnMut(u64) + Send>>,
}

impl StreamChannel for ChannelFake {
    fn encrypt_binary(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, SealFault> {
        match self.log.borrow().encrypt.as_deref() {
            Some("range") => return Err(SealFault::Oversize),
            Some("broken") => return Err(SealFault::Broken),
            _ => {}
        }
        if plaintext.len() > 1024 * 1024 {
            return Err(SealFault::Oversize);
        }
        self.encrypt_sequence += 1;
        if let Some(on_seal) = self.on_seal.as_mut() {
            on_seal(self.encrypt_sequence);
        }
        Ok(make_box(APP_MAGIC, self.encrypt_sequence, plaintext))
    }

    /// A scenario with `"binary": true` stands for a session whose handshake settled `binaryRecords`.
    fn record_format(&self) -> RecordFormat {
        RecordFormat { deflate: false, binary: self.log.borrow().options["binary"] == true }
    }

    fn decrypt_json(&mut self, box_bytes: &[u8]) -> Result<Vec<u8>, ()> {
        open_box(box_bytes, APP_MAGIC).map(|(_, text)| text)
    }

    fn seal_control(&mut self, message: &Value, lane: &ControlLane) -> Result<Vec<u8>, ()> {
        if self.log.borrow().seal_control.as_deref() == Some("fail") {
            return Err(());
        }
        let known = matches!(lane, ControlLane::Relay) || self.lanes.get(&lane_key(lane)).is_some_and(|(state, _)| *state != "retired");
        if !known {
            return Err(());
        }
        self.control_sequence += 1;
        self.log.borrow_mut().effects.push(json!({ "e": "seal-control", "lane": lane_key(lane), "message": message }));
        Ok(make_box(CONTROL_MAGIC, self.control_sequence, &canon(message)))
    }

    fn open_control(&mut self, raw: &[u8], lane: &ControlLane) -> Result<ControlOpen, ()> {
        let key = lane_key(lane);
        let known = match lane {
            ControlLane::Relay => self.lanes.get(&key).copied().unwrap_or(("active", 0)),
            ControlLane::Direct { .. } => *self.lanes.get(&key).ok_or(())?,
        };
        let (sequence, text) = open_box(raw, CONTROL_MAGIC)?;
        if known.0 == "retired" || sequence <= known.1 {
            return Ok(ControlOpen::Stale { sequence });
        }
        self.lanes.insert(key, (known.0, sequence));
        Ok(ControlOpen::Fresh { sequence, value: text })
    }

    fn register_control_lane(&mut self, lane: &ControlLane) -> Result<(), ()> {
        if matches!(lane, ControlLane::Relay) {
            return Ok(());
        }
        if self.lanes.contains_key(&lane_key(lane)) {
            return Err(());
        }
        self.lanes.insert(lane_key(lane), ("registered", 0));
        self.log.borrow_mut().effects.push(json!({ "e": "lane", "op": "register", "lane": lane_key(lane) }));
        Ok(())
    }

    fn activate_control_lane(&mut self, lane: &ControlLane) -> Result<(), ()> {
        match self.lanes.get_mut(&lane_key(lane)) {
            Some(known) if known.0 != "retired" => known.0 = "active",
            _ => return Err(()),
        }
        self.log.borrow_mut().effects.push(json!({ "e": "lane", "op": "activate", "lane": lane_key(lane) }));
        Ok(())
    }

    fn retire_control_lane(&mut self, lane: &ControlLane) -> Result<(), ()> {
        match self.lanes.get_mut(&lane_key(lane)) {
            Some(known) => known.0 = "retired",
            None => return Err(()),
        }
        self.log.borrow_mut().effects.push(json!({ "e": "lane", "op": "retire", "lane": lane_key(lane) }));
        Ok(())
    }
}

struct HostFake {
    log: Log,
    now: Rc<Cell<u64>>,
}

impl Host for HostFake {
    fn now(&mut self) -> u64 {
        self.now.get()
    }

    fn log(&mut self, line: &str) {
        self.log.borrow_mut().effects.push(json!({ "e": "log", "line": line }));
    }

    fn mint_connection_id(&mut self) -> String {
        let mut shared = self.log.borrow_mut();
        shared.minted += 1;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([shared.minted; 16])
    }

    fn relay_send(&mut self, _channel: PeerChannel, message: &[u8]) -> Settle<bool> {
        let held = self.log.borrow().options["relay"] == "held";
        self.log.borrow_mut().effects.push(with(json!({ "e": "relay" }), bytes_record(message)));
        self.log.borrow_mut().relay_raw.push(message.to_vec());
        if held { Settle::Later } else { Settle::Now(true) }
    }

    fn relay_meter(&mut self, token: u64, bytes: usize) {
        let name = self.log.borrow().meters[token as usize].clone();
        self.log.borrow_mut().effects.push(json!({ "e": "meter", "name": name, "bytes": bytes }));
    }

    fn deliver(&mut self, payload: &[u8], bytes: usize) -> Settle<()> {
        let value: Value = serde_json::from_slice(payload).expect("payload is JSON");
        let held = self.log.borrow().options["deliver"] == "held";
        self.log.borrow_mut().effects.push(json!({ "e": "deliver", "payload": value, "bytes": bytes }));
        if held {
            self.log.borrow_mut().pending_deliver += 1;
            Settle::Later
        } else {
            Settle::Now(())
        }
    }

    fn ended(&mut self, ended: &Ended) {
        self.log.borrow_mut().effects.push(json!({ "e": "ended", "reason": ended.reason.wire_name(), "ambiguousCallIds": ended.ambiguous_call_ids }));
    }

    fn authenticated(&mut self) {
        self.log.borrow_mut().effects.push(json!({ "e": "authenticated" }));
    }

    fn suspended(&mut self) {
        self.log.borrow_mut().effects.push(json!({ "e": "suspended" }));
    }

    fn resolve_ice(&mut self, _connection_id: &str) -> Settle<Result<Value, ()>> {
        self.log.borrow_mut().effects.push(json!({ "e": "ice" }));
        let mode = self.log.borrow().options["ice"].as_str().map(str::to_owned);
        if mode.as_deref() == Some("held") {
            return Settle::Later;
        }
        Settle::Now(match mode.as_deref() {
            Some("reject") => Err(()),
            Some("invalid") => Ok(json!([{ "urls": "http://not-ice" }])),
            _ => Ok(json!([{ "urls": ["turn:turn.example.org:3478"], "username": "user-secret-name", "credential": "credential-secret" }])),
        })
    }

    fn ice_in_hand(&mut self) -> bool {
        self.log.borrow().options["ice"] != "held"
    }

    fn peer_host_attached(&mut self) -> bool {
        self.log.borrow().options["peerHost"] == true
    }

    fn peer_create(&mut self, init: &PeerInit) -> Result<(), ()> {
        let mut shared = self.log.borrow_mut();
        shared.creates += 1;
        let creates = shared.creates;
        if shared.options["createThrows"].as_array().is_some_and(|list| list.iter().any(|n| n.as_u64() == Some(creates))) {
            return Err(());
        }
        shared.effects.push(json!({
            "e": "peer-create",
            "init": { "sessionId": init.session_id, "connectionId": init.connection_id, "iceServers": ice_servers_json(&init.ice_servers) },
        }));
        shared.peers.push(init.connection_id.clone());
        Ok(())
    }

    fn peer_offer(&mut self, _connection_id: &str) -> Settle<Result<LocalOffer, ()>> {
        self.log.borrow_mut().effects.push(json!({ "e": "peer-offer" }));
        if self.log.borrow().options["offer"] == "reject" {
            return Settle::Now(Err(()));
        }
        Settle::Now(Ok(LocalOffer { sdp: sdp(), fingerprints: fingerprints() }))
    }

    fn peer_answer(&mut self, _connection_id: &str, sdp: &str, prints: &[Fingerprint]) -> Settle<Result<(), ()>> {
        let prints: Vec<Value> = prints.iter().map(Fingerprint::to_json).collect();
        self.log.borrow_mut().effects.push(json!({ "e": "peer-answer", "sdp": sdp, "fingerprints": prints }));
        Settle::Now(if self.log.borrow().options["answer"] == "reject" { Err(()) } else { Ok(()) })
    }

    fn peer_candidate(&mut self, _connection_id: &str, candidate: &Option<Candidate>) -> Settle<Result<(), ()>> {
        self.log.borrow_mut().effects.push(json!({ "e": "peer-candidate", "candidate": candidate_json(candidate) }));
        Settle::Now(Ok(()))
    }

    fn peer_send(&mut self, _connection_id: &str, channel: PeerChannel, message: &[u8]) -> bool {
        if self.log.borrow().refuse {
            return false;
        }
        self.log.borrow_mut().effects.push(with(json!({ "e": "peer-send", "channel": channel.name() }), bytes_record(message)));
        if channel == PeerChannel::App {
            let mut log = self.log.borrow_mut();
            log.direct_raw.push(message.to_vec());
            // A carrier queue that drains only when the test says so.
            if log.options["directQueue"] == true {
                log.buffered += message.len();
            }
        }
        true
    }

    fn peer_buffered(&mut self, _connection_id: &str) -> usize {
        self.log.borrow().buffered
    }

    fn peer_close(&mut self, _connection_id: &str, reason: CloseReason) {
        self.log.borrow_mut().effects.push(json!({ "e": "peer-close", "reason": reason.wire_name() }));
    }

    fn send_settled(&mut self, ticket: u64, result: SendResult) {
        let mut shared = self.log.borrow_mut();
        let tag = shared.tickets.remove(&ticket).unwrap_or(Value::Null);
        let entry = settled_entry(&tag, result);
        shared.results.push(entry);
    }
}

/// How a settled send reads in the recording: an application send by its id, a media send by `media`.
fn settled_entry(tag: &Value, result: SendResult) -> Value {
    if let Some(id) = tag.get("id") {
        return match result {
            Ok(bytes) => json!({ "id": id, "ok": bytes }),
            Err(SendError::Ended(reason)) => json!({ "id": id, "error": "ended", "reason": reason.wire_name() }),
            Err(SendError::Oversize(bytes)) => json!({ "id": id, "error": "oversize", "bytes": bytes }),
            Err(SendError::Range) => json!({ "id": id, "error": "range" }),
            Err(SendError::Other(_)) => json!({ "id": id, "error": "other" }),
        };
    }
    match result {
        Ok(bytes) => json!({ "media": bytes.is_some() }),
        Err(SendError::Ended(reason)) => json!({ "media": "rejected", "reason": reason.wire_name() }),
        Err(_) => json!({ "media": "rejected" }),
    }
}

/// A live-view write is asked about once, at its write, and enters the stream whole in that step: an unpair that lands while a later
/// fragment of a large frame is sealed waits for the write, and the next write after it is refused whole with no hole in the stream
/// (the `mayWrite` question, asked after its last fragment is sealed).
#[test]
fn an_unpair_that_lands_while_a_later_fragment_is_sealed_waits_for_the_whole_write() {
    let log = gated_log();
    let (allowed, writes, gate) = write_gate();
    // The unpair, at the seal of the frame's second record: it revokes at once when no write holds the gate, else after the write.
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
    let on_seal = {
        let (allowed, writes, events) = (allowed.clone(), writes.clone(), events.clone());
        Box::new(move |sequence: u64| {
            if sequence != 2 {
                return;
            }
            match writes.try_lock() {
                Ok(_) => {
                    allowed.store(false, std::sync::atomic::Ordering::SeqCst);
                    events.lock().unwrap().push("revoked between the frame's records");
                }
                Err(_) => events.lock().unwrap().push("the revocation waits for the write"),
            }
        })
    };
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: Some(on_seal) };
    let host = HostFake { log: log.clone(), now: Rc::new(Cell::new(1_000)) };
    let mut coordinator = Coordinator::new("session-1", channel, host, AssemblyPool::default());
    // How each send settled: `{"media": true}` in the stream, `{"media": false}` sent nothing (no ticket is tagged here).
    let send = |coordinator: &mut Coordinator<ChannelFake, HostFake>, text: &str, gate: Option<mixdog_remote::transport::coordinator::WriteGate>| {
        let sent = coordinator.send(text, SendOptions { droppable: false, stream: None, meter: None, gate });
        coordinator.settle();
        match sent {
            Sent::Settled(result) => panic!("settled at once: {result:?}"),
            Sent::Queued(_) => log.borrow_mut().results.pop().expect("the send settled"),
        }
    };
    let frame = format!("{{\"method\":\"browser/frame\",\"params\":{{\"data\":\"{}\"}}}}", "a".repeat(1_200_000));

    let entered = send(&mut coordinator, &frame, Some(gate.clone()));
    assert_eq!(*events.lock().unwrap(), ["the revocation waits for the write"], "the unpair landed between the frame's records");
    assert_eq!(entered, json!({ "media": true }), "the frame, allowed at its write, entered whole");
    assert_eq!(coordinator.next_sequence(), 3, "its two records are in the stream");
    // The revocation, once the write let it.
    {
        let _writes = writes.lock().unwrap();
        allowed.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    assert_eq!(send(&mut coordinator, &frame, Some(gate)), json!({ "media": false }), "the next frame is refused whole");
    assert_eq!(coordinator.next_sequence(), 3, "no record of it is in the stream");
    assert_eq!(send(&mut coordinator, r#"{"method":"event","params":{}}"#, None), json!({ "media": true }));
    assert_eq!(coordinator.next_sequence(), 4, "the next message takes the next sequence: the stream has no hole");
}

/// A direct path that never opens (the phone answers nothing) is tried again one negotiation window after its start, then at doubling
/// waits up to sixteen windows, not every window for the life of the link; each failed attempt is one log line with its reason.
#[test]
fn a_direct_path_that_keeps_failing_is_tried_less_and_less_often_and_each_failure_is_one_line() {
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true });
    let now = Rc::new(Cell::new(1_000));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    // A signal names its session by the E2EE challenge (32 bytes, base64url): any other id refuses the offer.
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut coordinator = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let mut starts = Vec::new();
    for at in (1_000..=40 * 60_000).step_by(500) {
        now.set(at);
        coordinator.tick();
        coordinator.settle();
        if log.borrow().creates as usize > starts.len() {
            starts.push(at);
        }
    }
    let gaps: Vec<u64> = starts.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(gaps, [39_500, 79_000, 158_000, 316_000, 632_000, 632_000]);
    let closes: Vec<String> =
        log.borrow().effects.iter().filter_map(|effect| effect["line"].as_str().filter(|line| line.contains("direct-closed")).map(str::to_owned)).collect();
    assert_eq!(closes.len(), starts.len(), "one line per attempt: {closes:#?}");
    for (index, line) in closes.iter().enumerate() {
        assert!(line.contains("reason=negotiation-timeout") && line.contains("opened=false"), "{line}");
        assert!(line.contains(&format!("failures={}", index + 1)), "{line}");
        // where it stopped: no answer ever came back
        assert!(line.contains("answer:-,candidate:-,connected:-,open:-,promoted:-"), "{line}");
    }
}

/// A restart the client asks for during an attempt ends it with one line that names the retry the restart left: no failures, the next
/// attempt one window after the ended one's start, not the backoff the failures before it had earned.
#[test]
fn an_attempt_ended_by_a_client_restart_logs_the_retry_the_restart_left() {
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true });
    let now = Rc::new(Cell::new(1_000));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut coordinator = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    // Attempts start at 1 000, 40 500 and 119 500 (two failures before the third).
    for at in (1_000..=130_000).step_by(500) {
        now.set(at);
        coordinator.tick();
        coordinator.settle();
    }
    assert_eq!(log.borrow().creates, 3);
    let restart = json!({
        "v": 1,
        "sessionId": session_id,
        "connectionId": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([3u8; 16]),
        "generation": 3,
        "t": "close",
        "reason": "restart",
    });
    let boxed = make_box(CONTROL_MAGIC, 1, &canon(&restart));
    coordinator.receive("relay", &mixdog_remote::transport::frame::encode_control(&boxed).expect("a control message"));
    coordinator.settle();
    let lines: Vec<String> = log.borrow().effects.iter().filter_map(|effect| effect["line"].as_str().map(str::to_owned)).collect();
    let last = lines.iter().rev().find(|line| line.contains("direct-closed")).expect("the restarted attempt's line");
    assert!(last.contains("reason=superseded detail=restart generation=3 opened=false"), "{last}");
    assert!(last.ends_with("failures=0 next-attempt-ms=29000"), "{last}");
}

/// A direct path that carried the session and then failed names its round trips on its close line: the smoothed one of the
/// transport's own pings on it and the selected pair's latest; the session's end names the relay's and the live path's.
#[test]
fn the_close_lines_name_the_round_trips_of_the_path() {
    use mixdog_remote::webrtc::config::CandidatePair;
    use mixdog_remote::webrtc::config::CandidateType;
    use mixdog_remote::webrtc::config::TransportProtocol;
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true });
    let now = Rc::new(Cell::new(0));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut pc = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let control =
        |sequence: u64, text: &str| mixdog_remote::transport::frame::encode_control(&make_box(CONTROL_MAGIC, sequence, text)).expect("a control message");
    // The id of the latest ping sealed for the direct lane.
    let last_direct_ping = |log: &Log| {
        log.borrow().effects.iter().rev().find_map(|effect| {
            (effect["e"] == "seal-control" && effect["lane"].as_str().is_some_and(|lane| lane.starts_with("direct:")) && effect["message"]["t"] == "ping")
                .then(|| effect["message"]["id"].as_u64().expect("a ping id"))
        })
    };
    let lines = |log: &Log| log.borrow().effects.iter().filter_map(|effect| effect["line"].as_str().map(str::to_owned)).collect::<Vec<String>>();
    pc.tick();
    pc.settle();
    let connection = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([1u8; 16]);
    let direct = format!("direct:{connection}");
    let prints: Vec<Value> = fingerprints().iter().map(Fingerprint::to_json).collect();
    let answer = json!({ "v": 1, "sessionId": session_id, "connectionId": connection, "generation": 1, "t": "answer", "sdp": sdp(), "fingerprints": prints });
    pc.receive("relay", &control(1, &canon(&answer)));
    pc.settle();
    let pair = CandidatePair {
        local_type: CandidateType::Host,
        remote_type: CandidateType::Srflx,
        protocol: Some(TransportProtocol::Udp),
        relay_protocol: None,
        current_round_trip_time_ms: Some(12.5),
        available_outgoing_bitrate: None,
    };
    pc.peer_open(&connection, Some(262_144.0), Some(pair));
    pc.settle();
    // The validation pong promotes the path; the next ping on it, two seconds on, is its first round trip.
    let validation = last_direct_ping(&log).expect("the validation ping");
    now.set(10);
    pc.receive(&direct, &control(1, &mixdog_remote::transport::control::pong_json(validation)));
    pc.settle();
    assert!(lines(&log).iter().any(|line| line.contains("path=direct reason=channel-open")), "{:#?}", lines(&log));
    now.set(2_010);
    pc.tick();
    pc.settle();
    let ping = last_direct_ping(&log).filter(|id| *id != validation).expect("a keep-alive ping on the direct path");
    now.set(2_050);
    pc.receive(&direct, &control(2, &mixdog_remote::transport::control::pong_json(ping)));
    pc.settle();
    pc.peer_pair_rtt(&connection, Some(31.0));
    pc.peer_pair_rtt(&connection, None);
    pc.peer_failed(&connection, CloseReason::IceFailed, None);
    pc.settle();
    let all = lines(&log);
    let closed = all.iter().find(|line| line.contains("direct-closed")).expect("the close line");
    assert!(closed.contains(" srtt-ms=40.0 pair-rtt-ms=31.0 "), "{closed}");

    pc.close(mixdog_remote::transport::coordinator::EndReason::SessionEnded);
    let all = lines(&log);
    let ended = all.iter().find(|line| line.contains(" ended reason=")).expect("the end line");
    assert!(ended.ends_with(" direct-srtt-ms=- pair-rtt-ms=-"), "no direct path is live at the end: {ended}");
    assert!(ended.contains(" relay-srtt-ms="), "{ended}");
}

/// A session that ends while its direct path is live names that path's round trips and its SCTP counters on its end line.
#[test]
fn the_end_line_names_the_live_direct_paths_pair_round_trip() {
    use mixdog_remote::webrtc::config::CandidatePair;
    use mixdog_remote::webrtc::config::CandidateType;
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true });
    let now = Rc::new(Cell::new(0));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut pc = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let control =
        |sequence: u64, text: &str| mixdog_remote::transport::frame::encode_control(&make_box(CONTROL_MAGIC, sequence, text)).expect("a control message");
    pc.tick();
    pc.settle();
    let connection = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([1u8; 16]);
    let prints: Vec<Value> = fingerprints().iter().map(Fingerprint::to_json).collect();
    let answer = json!({ "v": 1, "sessionId": session_id, "connectionId": connection, "generation": 1, "t": "answer", "sdp": sdp(), "fingerprints": prints });
    pc.receive("relay", &control(1, &canon(&answer)));
    pc.settle();
    let pair = CandidatePair {
        local_type: CandidateType::Host,
        remote_type: CandidateType::Host,
        protocol: None,
        relay_protocol: None,
        current_round_trip_time_ms: Some(4.5),
        available_outgoing_bitrate: None,
    };
    pc.peer_open(&connection, Some(262_144.0), Some(pair));
    pc.settle();
    let sctp = mixdog_remote::webrtc::config::SctpStats {
        data_received: 40,
        retransmits: 7,
        fast_retransmits: 5,
        timeouts: 2,
        cwnd: 24_000,
        ssthresh: 12_000,
        rwnd: 5_000_000,
        rto_ms: 260,
        srtt_ms: 31,
        bytes_pending: 0,
    };
    pc.peer_sctp_stats(&connection, Some(sctp));
    pc.peer_sctp_stats(&connection, None);
    pc.close(mixdog_remote::transport::coordinator::EndReason::SessionEnded);
    let lines: Vec<String> = log.borrow().effects.iter().filter_map(|effect| effect["line"].as_str().map(str::to_owned)).collect();
    let ended = lines.iter().find(|line| line.contains(" ended reason=")).expect("the end line");
    assert!(ended.ends_with(" relay-srtt-ms=- direct-srtt-ms=- pair-rtt-ms=4.5"), "{ended}");
    assert!(
        ended.contains(" sctp=rtx:7,fast-rtx:5,t3:2,cwnd:24000,ssthresh:12000,rwnd:5000000,rto-ms:260,srtt-ms:31,data-in:40 "),
        "the last counters the peer reported: {ended}"
    );
}

/// The relay as one first-in first-out pipe under the test's clock: whatever the desktop hands it (the leg takes every write at once)
/// leaves in that order at `bytes_per_ms` and reaches the phone `ONE_WAY_MS` later, as the leg queue, the sockets and the
/// relay's per-phone queue keep order.
#[derive(Default)]
struct SlowRelay {
    bytes_per_ms: f64,
    /// Per message handed so far: when it reaches the phone, and what it is.
    queue: Vec<(f64, String)>,
    /// When the pipe has sent everything handed so far.
    free_at: f64,
    taken: usize,
}

const RELAY_BYTES_PER_MS: f64 = 75.0;
const ONE_WAY_MS: u64 = 150;

impl SlowRelay {
    /// Takes the writes made since the last call, at `at`; returns what they are.
    fn hand(&mut self, log: &Log, at: u64) -> Vec<String> {
        let written: Vec<Vec<u8>> = log.borrow().relay_raw[self.queue.len()..].to_vec();
        let mut kinds = Vec::new();
        for raw in &written {
            self.free_at = self.free_at.max(at as f64) + raw.len() as f64 / self.bytes_per_ms;
            let kind = relay_message_kind(raw);
            self.queue.push((self.free_at + ONE_WAY_MS as f64, kind.clone()));
            kinds.push(kind);
        }
        kinds
    }

    /// What reached the phone by `at`, in order: each message's index among the relay writes, and what it is.
    fn arrived(&mut self, at: u64) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        while let Some((when, kind)) = self.queue.get(self.taken) {
            if *when > at as f64 {
                break;
            }
            out.push((self.taken, kind.clone()));
            self.taken += 1;
        }
        out
    }
}

/// The phone's receiving half: one receiver for both carriers, so a record's second copy, on either, is a duplicate it drops.
struct PhoneStream {
    receiver: mixdog_remote::transport::receiver::Receiver,
    assembler: mixdog_remote::transport::split::MessageAssembler,
    /// Each message the phone delivered: when, the carrier of the record that completed it, and the message.
    delivered: Vec<(u64, &'static str, String)>,
    /// Each record copy the phone dropped as a duplicate: its carrier and sequence.
    dropped: Vec<(&'static str, u64)>,
}

impl PhoneStream {
    fn new() -> Self {
        Self {
            receiver: mixdog_remote::transport::receiver::Receiver::new(),
            assembler: mixdog_remote::transport::split::MessageAssembler::new(AssemblyPool::default()),
            delivered: Vec::new(),
            dropped: Vec::new(),
        }
    }

    fn take(&mut self, raw: &[u8], carrier: &'static str, at: u64) {
        let mixdog_remote::transport::frame::Message::Record(record) = mixdog_remote::transport::frame::decode_message(raw).expect("a conforming message")
        else {
            panic!("an application record")
        };
        if self.receiver.accept(&record, at) == mixdog_remote::transport::receiver::AcceptResult::Duplicate {
            self.dropped.push((carrier, record.sequence()));
        }
        while let Some((sequence, box_bytes)) = self.receiver.next().map(|(sequence, bytes)| (sequence, bytes.to_vec())) {
            let (_, plaintext) = open_box(&box_bytes, APP_MAGIC).expect("an application box");
            self.receiver.commit(sequence, at).expect("in order");
            if let mixdog_remote::transport::split::Assembly::Complete(bytes) = self.assembler.accept(&plaintext, at).expect("the phone's reassembly takes it")
            {
                self.delivered.push((at, carrier, String::from_utf8(bytes).expect("text")));
            }
        }
    }
}

/// `record <sequence>` for an application record, the `t` of a control message.
fn relay_message_kind(raw: &[u8]) -> String {
    match mixdog_remote::transport::frame::decode_message(raw).expect("a conforming message") {
        mixdog_remote::transport::frame::Message::Record(record) => format!("record {}", record.sequence()),
        mixdog_remote::transport::frame::Message::Control { box_bytes } => {
            let (_, text) = open_box(&box_bytes, CONTROL_MAGIC).expect("a control box");
            let value: Value = serde_json::from_slice(&text).expect("JSON");
            value["t"].as_str().unwrap_or_default().to_owned()
        }
    }
}

/// What the phone, the LAN and the desktop's gatherer do, each when its time comes.
enum Step {
    HostCandidate,
    Replies,
    Answer,
    Open,
    Pong(u64),
}

/// The direct path opens while a slow relay (75 KB/s, 150 ms each way) still holds the session's first replies: with the ICE set
/// in hand when the session opens, the phone has the offer and the desktop's host candidate ahead of every reply. The phone answers
/// the offer and asks for its first screen once it reads them; the LAN connects at once and carries the phone's acks. The replies
/// the relay still holds go again on the direct path, so the first screen is complete before the relay delivers its first reply;
/// the relay's copies, arriving later, are dropped, and each message is delivered once, in order.
#[test]
fn the_direct_path_opens_without_waiting_for_the_backlog_a_slow_relay_drains() {
    const LAN_MS: u64 = 10;
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true });
    let now = Rc::new(Cell::new(0));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut pc = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let connection = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([1u8; 16]);
    let send = |pc: &mut Coordinator<ChannelFake, HostFake>, text: &str| {
        let _ = pc.send(text, SendOptions { droppable: false, stream: None, meter: None, gate: None });
        pc.settle();
    };
    let control =
        |sequence: u64, text: &str| mixdog_remote::transport::frame::encode_control(&make_box(CONTROL_MAGIC, sequence, text)).expect("a control message");
    send(&mut pc, r#"{"type":"e2ee-ready","version":1}"#);

    let direct = format!("direct:{connection}");
    let mut phone = PhoneStream::new();
    let (mut relay, mut read, mut steps, mut scanned, mut promoted_at) =
        (SlowRelay { bytes_per_ms: RELAY_BYTES_PER_MS, ..SlowRelay::default() }, Vec::new(), Vec::new(), 0, None);
    let (mut direct_sequence, mut direct_taken) = (0, 0);
    for at in 0..=12_000 {
        now.set(at);
        if at % 25 == 0 {
            pc.tick();
            pc.settle();
        }
        let due: Vec<(u64, Step)>;
        (due, steps) = steps.into_iter().partition(|(when, _)| *when <= at);
        for (_, step) in due {
            match step {
                Step::HostCandidate => {
                    let host = Candidate {
                        candidate: "candidate:1 1 udp 2122260223 192.168.1.10 50000 typ host".to_owned(),
                        sdp_mid: Some("0".to_owned()),
                        sdp_mline_index: Some(0),
                        username_fragment: None,
                    };
                    pc.peer_candidate_event(&connection, Some(host), None);
                }
                Step::Replies => {
                    for id in 0..12 {
                        send(&mut pc, &format!(r#"{{"id":{id},"result":"{}"}}"#, "r".repeat(50_000)));
                    }
                }
                Step::Answer => {
                    let prints: Vec<Value> = fingerprints().iter().map(Fingerprint::to_json).collect();
                    let answer = json!({ "v": 1, "sessionId": session_id, "connectionId": connection, "generation": 1, "t": "answer", "sdp": sdp(), "fingerprints": prints });
                    pc.receive("relay", &control(1, &canon(&answer)));
                    steps.push((at + LAN_MS, Step::Open));
                }
                Step::Open => pc.peer_open(&connection, Some(262_144.0), None),
                Step::Pong(id) => {
                    direct_sequence += 1;
                    pc.receive(&direct, &control(direct_sequence, &mixdog_remote::transport::control::pong_json(id)));
                }
            }
            pc.settle();
        }
        for kind in relay.hand(&log, at) {
            // The gatherer's host candidates follow the offer at once.
            if kind == "offer" {
                steps.push((at + 1, Step::HostCandidate));
            }
        }
        for (index, kind) in relay.arrived(at) {
            match kind.as_str() {
                // Record 1 confirms the session: the phone asks for its first screen.
                "record 1" => steps.push((at + ONE_WAY_MS, Step::Replies)),
                "offer" => steps.push((at + ONE_WAY_MS, Step::Answer)),
                _ => {}
            }
            if kind.starts_with("record ") {
                let raw = log.borrow().relay_raw[index].clone();
                phone.take(&raw, "relay", at);
            }
            read.push((at, kind));
        }
        let effects: Vec<Value> = log.borrow().effects[scanned..].to_vec();
        scanned += effects.len();
        for effect in effects {
            if effect["e"] == "seal-control" && effect["lane"].as_str().is_some_and(|lane| lane.starts_with("direct:")) && effect["message"]["t"] == "ping" {
                steps.push((at + 1, Step::Pong(effect["message"]["id"].as_u64().expect("a ping id"))));
            }
            if effect["line"].as_str().is_some_and(|line| line.contains("path=direct reason=channel-open")) {
                promoted_at.get_or_insert(at);
            }
        }
        // The LAN delivers at once.
        let written: Vec<Vec<u8>> = log.borrow().direct_raw[direct_taken..].to_vec();
        direct_taken += written.len();
        for raw in &written {
            phone.take(raw, "direct", at);
        }
        if promoted_at.is_some()
            && let Some(due) = phone.receiver.ack_due(at)
        {
            phone.receiver.ack_sent(due.through);
            direct_sequence += 1;
            pc.receive(&direct, &control(direct_sequence, &mixdog_remote::transport::control::ack_json(due.through, &due.ranges)));
            pc.settle();
        }
    }

    let first = |kind: &str| read.iter().position(|(_, read)| read == kind).unwrap_or_else(|| panic!("no {kind} reached the phone: {read:?}"));
    let first_reply = first("record 2");
    assert!(first("offer") < first_reply, "the offer reached the phone behind a reply: {read:?}");
    assert!(first("candidate") < first_reply, "the host candidate reached the phone behind a reply: {read:?}");
    let promoted_at = promoted_at.expect("the direct path opened");
    let reply_at = read[first_reply].0;
    assert!(promoted_at < reply_at, "the direct path opened at {promoted_at} ms, after the first reply reached the phone at {reply_at} ms");

    let delivered: Vec<(u64, &str, String)> = phone.delivered.iter().map(|(at, carrier, text)| (*at, *carrier, text.chars().take(16).collect())).collect();
    let mut expected = vec![r#"{"type":"e2ee-ready","version":1}"#.to_owned()];
    expected.extend((0..12).map(|id| format!(r#"{{"id":{id},"result":"{}"}}"#, "r".repeat(50_000))));
    assert!(phone.delivered.iter().map(|(_, _, text)| text).eq(expected.iter()), "each message once, in order: {delivered:?}");
    assert!(phone.delivered[1..].iter().all(|(_, carrier, _)| *carrier == "direct"), "a reply came over the relay: {delivered:?}");
    let complete_at = phone.delivered.last().expect("the first screen").0;
    // The relay was handed only what it may hold while the desktop still signals candidates.
    let relayed: Vec<u64> = read.iter().filter_map(|(_, kind)| kind.strip_prefix("record ")?.parse().ok()).collect();
    assert!(relayed.len() < 13, "the relay carried every reply too: {relayed:?}");
    assert!(complete_at < reply_at, "the first screen was complete at {complete_at} ms; the relay delivered its first reply at {reply_at} ms");
    // Record 1 reached the phone on the relay before the direct path opened; every reply came direct first.
    let mut dropped = vec![("direct", 1)];
    dropped.extend(relayed[1..].iter().map(|sequence| ("relay", *sequence)));
    assert_eq!(phone.dropped, dropped, "the second copy of each record is dropped");
}

/// A relay that never answers the ICE request holds back no record: the set is not in hand when the session opens, so `e2ee-ready`
/// and the first replies go on the relay the moment each is sent, and only the offer waits for the set.
#[test]
fn records_go_out_at_once_when_the_relay_never_answers_the_ice_request() {
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true, "ice": "held" });
    let now = Rc::new(Cell::new(1_000));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut pc = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let send = |pc: &mut Coordinator<ChannelFake, HostFake>, text: &str| {
        let _ = pc.send(text, SendOptions { droppable: false, stream: None, meter: None, gate: None });
        pc.settle();
    };
    let written = |log: &Log| log.borrow().relay_raw.iter().map(|raw| relay_message_kind(raw)).collect::<Vec<String>>();
    let records = |log: &Log| written(log).into_iter().filter(|kind| kind.starts_with("record ")).collect::<Vec<String>>();

    send(&mut pc, r#"{"type":"e2ee-ready","version":1}"#);
    assert_eq!(records(&log), ["record 1"], "e2ee-ready waited");
    // The attempt asks for the set, which never comes.
    for at in (1_000..=1_300).step_by(25) {
        now.set(at);
        pc.tick();
        pc.settle();
    }
    assert!(log.borrow().effects.iter().any(|effect| effect["e"] == "ice"), "the attempt asked for the ICE set");
    for id in 0..3 {
        send(&mut pc, &format!(r#"{{"id":{id},"result":[]}}"#));
        assert_eq!(records(&log).len(), id + 2, "reply {id} waited");
    }
    assert!(!written(&log).iter().any(|kind| kind == "offer"), "an offer without the ICE set: {:?}", written(&log));
}

/// Lets the time pass that the session's timer leaves, as its ticker does, and ticks.
fn rest(pc: &mut Coordinator<ChannelFake, HostFake>, now: &Cell<u64>) {
    match pc.timer() {
        Timer::Often => now.set(now.get() + 25),
        Timer::At(due) => now.set(due),
        Timer::Never => panic!("a live session always has a next ping"),
    }
    pc.tick();
    pc.settle();
}

/// The control messages of kind `t` sealed so far.
fn sealed(log: &Log, t: &str) -> Vec<Value> {
    log.borrow().effects.iter().filter(|effect| effect["e"] == "seal-control" && effect["message"]["t"] == t).map(|effect| effect["message"].clone()).collect()
}

/// A session with nothing due rests until its next ping. What arrives meanwhile is timed from its arrival: a record's ack goes out
/// 25 ms after it, a missing record is asked for at its loss delay, and a record of its own is watched until it is acknowledged.
#[test]
fn a_quiet_session_rests_until_its_next_ping_and_times_what_arrives_from_its_arrival() {
    let log = gated_log();
    let now = Rc::new(Cell::new(1_000));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let mut pc = Coordinator::new("session-1", channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let arrives = |pc: &mut Coordinator<ChannelFake, HostFake>, sequence: u64| {
        let record = mixdog_remote::transport::frame::encode_record(&make_box(APP_MAGIC, sequence, r#"{"n":1}"#)).expect("a record");
        pc.receive("relay", &record[0]);
        pc.settle();
    };
    pc.tick();
    pc.settle();
    assert_eq!(pc.timer(), Timer::At(3_000), "only its next ping is due");

    now.set(1_500);
    arrives(&mut pc, 1);
    assert_eq!((pc.timer(), sealed(&log, "ack").len()), (Timer::Often, 0));
    rest(&mut pc, &now);
    assert_eq!((now.get(), sealed(&log, "ack").len()), (1_525, 1), "acknowledged 25 ms after it came");
    assert_eq!(pc.timer(), Timer::At(3_000));

    now.set(1_600);
    arrives(&mut pc, 3);
    while sealed(&log, "repair").is_empty() {
        rest(&mut pc, &now);
    }
    assert_eq!(now.get(), 1_975, "the first tick past 9/8 of the initial round trip");
    arrives(&mut pc, 2);
    assert_eq!(sealed(&log, "ack").last().expect("an ack")["through"], 3);
    assert_eq!(pc.timer(), Timer::At(3_000), "nothing is missing any more");

    now.set(2_000);
    let _ = pc.send(r#"{"n":2}"#, SendOptions { droppable: false, stream: None, meter: None, gate: None });
    pc.settle();
    assert_eq!(pc.timer(), Timer::Often, "its own record is watched");
    let ack = make_box(CONTROL_MAGIC, 1, mixdog_remote::transport::control::ack_json(1, &[]));
    pc.receive("relay", &mixdog_remote::transport::frame::encode_control(&ack).expect("a control message"));
    pc.settle();
    rest(&mut pc, &now);
    assert_eq!((now.get(), sealed(&log, "ping").len()), (3_000, 2), "until it was acknowledged: the next ping is on time");
    assert_eq!(pc.timer(), Timer::At(5_000));

    pc.relay_detached();
    pc.settle();
    assert_eq!(pc.timer(), Timer::Never, "kept without a leg");
    pc.relay_attached();
    pc.settle();
    assert_eq!(pc.timer(), Timer::Often, "the new leg's first ping is due");
    rest(&mut pc, &now);
    assert_eq!(pc.timer(), Timer::At(now.get() + 2_000));
    pc.close(mixdog_remote::transport::coordinator::EndReason::SessionEnded);
    assert_eq!(pc.timer(), Timer::Never);
}

/// A session that rests between deadlines starts and gives up its direct attempts at the very times a tick every 25 ms does, in a
/// tick per ping and per attempt.
#[test]
fn a_resting_session_keeps_the_deadlines_of_its_direct_attempts() {
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true });
    let now = Rc::new(Cell::new(1_000));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut pc = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    pc.tick();
    pc.settle();
    let (mut starts, mut ticks) = (vec![1_000], 1);
    while now.get() < 600_000 {
        rest(&mut pc, &now);
        ticks += 1;
        if log.borrow().creates as usize > starts.len() {
            starts.push(now.get());
        }
    }
    assert_eq!(starts, [1_000, 40_500, 119_500, 277_500, 593_500]);
    assert_eq!((now.get(), sealed(&log, "ping").len()), (601_000, 301), "a relay ping every two seconds from the first tick on, none late");
    assert!(ticks <= 301 + starts.len(), "{ticks} ticks in ten minutes");
}

/// A direct path nothing arrives on any more is given up at the idle timeout, though the session rests between its pings.
#[test]
fn a_resting_session_gives_up_a_silent_direct_path_on_time() {
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true });
    let now = Rc::new(Cell::new(0));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut pc = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let control =
        |sequence: u64, text: &str| mixdog_remote::transport::frame::encode_control(&make_box(CONTROL_MAGIC, sequence, text)).expect("a control message");
    pc.tick();
    pc.settle();
    let connection = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([1u8; 16]);
    let prints: Vec<Value> = fingerprints().iter().map(Fingerprint::to_json).collect();
    let answer = json!({ "v": 1, "sessionId": session_id, "connectionId": connection, "generation": 1, "t": "answer", "sdp": sdp(), "fingerprints": prints });
    pc.receive("relay", &control(1, &canon(&answer)));
    pc.settle();
    pc.peer_open(&connection, Some(262_144.0), None);
    pc.settle();
    let validation = sealed(&log, "ping").last().expect("the validation ping")["id"].as_u64().expect("a ping id");
    now.set(10);
    pc.receive(&format!("direct:{connection}"), &control(1, &mixdog_remote::transport::control::pong_json(validation)));
    pc.settle();
    let said = |what: &str| log.borrow().effects.iter().any(|effect| effect["line"].as_str().is_some_and(|line| line.contains(what)));
    assert!(said("reason=channel-open"), "the path carries the session");
    let mut ticks = 0;
    while !said("direct-closed") {
        rest(&mut pc, &now);
        ticks += 1;
    }
    assert_eq!(now.get(), 6_010, "the idle timeout after the last message on it");
    assert!(ticks <= 8, "{ticks} ticks");
}

fn gated_log() -> Log {
    std::sync::Arc::new(Guarded(std::sync::Mutex::new(Shared {
        effects: Vec::new(),
        results: Vec::new(),
        options: json!({}),
        refuse: false,
        buffered: 0,
        encrypt: None,
        seal_control: None,
        pending_deliver: 0,
        meters: Vec::new(),
        tickets: HashMap::new(),
        peers: Vec::new(),
        creates: 0,
        minted: 0,
        relay_raw: Vec::new(),
        direct_raw: Vec::new(),
    })))
}

type Allowed = std::sync::Arc<std::sync::atomic::AtomicBool>;

/// The registry's write gate: the permission, and the lock a write and a revocation each take.
fn write_gate() -> (Allowed, std::sync::Arc<std::sync::Mutex<()>>, mixdog_remote::transport::coordinator::WriteGate) {
    let allowed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let writes = std::sync::Arc::new(std::sync::Mutex::new(()));
    let gate = {
        let (allowed, writes) = (allowed.clone(), writes.clone());
        mixdog_remote::transport::coordinator::WriteGate(std::sync::Arc::new(move |write: &mut dyn FnMut()| {
            let _writes = writes.lock().unwrap();
            let open = allowed.load(std::sync::atomic::Ordering::SeqCst);
            if open {
                write();
            }
            open
        }))
    };
    (allowed, writes, gate)
}

/// The phone on the relay: the stream's receiver and the message assembler, acking what it took.
struct RelayPhone {
    receiver: mixdog_remote::transport::receiver::Receiver,
    assembler: mixdog_remote::transport::split::MessageAssembler,
    taken: usize,
    acks: u64,
    messages: Vec<String>,
}

fn picture(jpeg_bytes: usize) -> String {
    let data = base64::engine::general_purpose::STANDARD.encode(vec![0x5a; jpeg_bytes]);
    format!(r#"{{"method":"browser/frame","params":{{"sessionId":"sess_1","seq":1,"image":{{"mimeType":"image/jpeg","data":"{data}"}}}}}}"#)
}

/// A coordinator whose live-view writes ask a gate, and the phone on its relay carrier.
struct LiveView {
    log: Log,
    allowed: Allowed,
    gate: mixdog_remote::transport::coordinator::WriteGate,
    coordinator: Coordinator<ChannelFake, HostFake>,
    phone: RelayPhone,
    tickets: u64,
}

impl LiveView {
    fn new() -> Self {
        let log = gated_log();
        let (allowed, _writes, gate) = write_gate();
        let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
        let host = HostFake { log: log.clone(), now: Rc::new(Cell::new(1_000)) };
        let coordinator = Coordinator::new("session-1", channel, host, AssemblyPool::default());
        Self { log, allowed, gate, coordinator, phone: RelayPhone::new(), tickets: 0 }
    }

    /// Sends `text`, tagged `name` (the coordinator numbers its tickets from 1); a browser frame asks the gate.
    fn send(&mut self, name: &str, text: &str) {
        self.tickets += 1;
        self.log.borrow_mut().tickets.insert(self.tickets, json!({ "id": name }));
        let gate = text.starts_with(r#"{"method":"browser/frame""#).then(|| self.gate.clone());
        let sent = self.coordinator.send(text, SendOptions { droppable: false, stream: None, meter: None, gate });
        assert!(matches!(sent, Sent::Queued(ticket) if ticket == self.tickets), "{name} was queued as ticket {}", self.tickets);
        self.coordinator.settle();
    }

    fn settled(&self, name: &str) -> Option<Value> {
        self.log.borrow().results.iter().find(|result| result["id"] == name).cloned()
    }

    /// The phone reads and acks until the desktop writes nothing more.
    fn read_all(&mut self) {
        while self.phone.read_and_ack(&self.log, &mut self.coordinator) {}
    }

    fn relay_writes(&self) -> usize {
        self.log.borrow().relay_raw.len()
    }

    fn ended(&self) -> Vec<Value> {
        self.log.borrow().effects.iter().filter(|effect| effect["e"] == "ended").map(|effect| effect["reason"].clone()).collect()
    }

    fn unpair(&self) {
        self.allowed.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[test]
fn a_live_view_picture_past_the_old_ceiling_arrives_whole_and_one_waiting_at_an_unpair_none_of_it() {
    let mut view = LiveView::new();
    for (name, jpeg_bytes) in [("past the old ceiling", 4 * 1024 * 1024), ("past the window", 10 * 1024 * 1024)] {
        let text = picture(jpeg_bytes);
        view.send(name, &text);
        view.read_all();
        let result = view.settled(name).unwrap_or_else(|| panic!("the picture {name} settled"));
        assert!(result["ok"].as_u64().is_some(), "the picture {name} entered the stream: {result}");
        assert_eq!(view.phone.messages.last().map(String::len), Some(text.len()), "the phone rebuilt the picture {name}");
        assert!(view.phone.messages.last() == Some(&text), "the phone rebuilt the picture {name} byte for byte");
    }

    // A large message of another kind fills the window, a picture waits behind it, the device is unpaired, the phone acks.
    let rebuilt = view.phone.messages.len();
    let other = format!(r#"{{"method":"thread/updated","params":{{"data":"{}"}}}}"#, "b".repeat(6 * 1024 * 1024));
    view.send("other", &other);
    view.send("at the unpair", &picture(4 * 1024 * 1024));
    assert!(view.settled("at the unpair").is_none(), "the picture waits for the window");
    view.unpair();
    view.read_all();
    assert_eq!(view.settled("at the unpair"), Some(json!({ "id": "at the unpair", "ok": null })), "the waiting picture was refused");
    assert_eq!(view.phone.messages[rebuilt..], [other], "the phone rebuilt the other message and nothing of the refused picture");
    view.send("after", r#"{"method":"event","params":{}}"#);
    view.read_all();
    assert_eq!(view.phone.messages.last().map(String::as_str), Some(r#"{"method":"event","params":{}}"#), "the stream has no hole");
    assert!(view.ended().is_empty(), "the session goes on");
}

/// A 6 MiB picture whose head is in the stream and whose tail waits for the window when the device is unpaired, its connection
/// still open: no record of its tail enters, and the session ends (`revoked`), at the unpair (`view_revoked`) or, without it, at
/// the tail's next entry. A picture that completed before the unpair stays whole on the phone.
#[test]
fn a_live_view_picture_half_in_the_stream_at_an_unpair_sends_no_more_and_ends_the_session() {
    for at_the_unpair in [true, false] {
        let mut view = LiveView::new();
        let before = picture(1024 * 1024);
        view.send("before", &before);
        view.read_all();
        assert_eq!(view.phone.messages, [before.clone()], "the picture before the unpair arrived whole");

        view.send("half sent", &picture(6 * 1024 * 1024));
        view.send("behind it", &picture(1024));
        let written = view.relay_writes();
        assert!(view.settled("half sent").is_none() && written > 2, "its head entered, its tail waits for the window");
        view.unpair();
        if at_the_unpair {
            view.coordinator.view_revoked();
            view.coordinator.settle();
            assert_eq!(view.ended(), [json!("revoked")], "the session ended at the unpair");
        }
        view.read_all();
        assert_eq!(view.relay_writes(), written, "no record was written after the unpair (at the unpair: {at_the_unpair})");
        assert_eq!(view.ended(), [json!("revoked")], "the session ended (at the unpair: {at_the_unpair})");
        for name in ["half sent", "behind it"] {
            assert_eq!(view.settled(name), Some(json!({ "id": name, "error": "ended", "reason": "revoked" })), "{name} ended with the session");
        }
        assert_eq!(view.phone.messages, [before.clone()], "the phone rebuilt nothing of the half-sent picture");
    }
}

/// A delivery withdrawn while it waits in the queue (its authority ended before it was committed): nothing of it was sealed, so it
/// leaves the queue, settles as dropped, and the stream has no hole — the next message takes the next sequence and arrives. A
/// delivery with a record already in the stream cannot be withdrawn without a hole, so the session ends instead.
#[test]
fn a_send_withdrawn_while_it_waits_for_the_window_leaves_no_hole_and_one_half_in_the_stream_ends_the_session() {
    let mut view = LiveView::new();
    let other = format!(r#"{{"method":"thread/updated","params":{{"data":"{}"}}}}"#, "b".repeat(6 * 1024 * 1024));
    view.send("other", &other);
    view.send("withdrawn", &picture(1024));
    assert!(view.settled("withdrawn").is_none(), "the picture waits for the window behind the other message");
    let ticket = view.tickets;
    view.coordinator.cancel_send(ticket);
    view.coordinator.settle();
    assert_eq!(view.settled("withdrawn"), Some(json!({ "id": "withdrawn", "ok": null })), "withdrawn: dropped, its ticket released");
    // A ticket already settled is not found: nothing happens.
    view.coordinator.cancel_send(ticket);
    view.coordinator.settle();
    view.read_all();
    assert_eq!(view.phone.messages.last(), Some(&other), "the other message arrived whole");
    view.send("after", r#"{"method":"event","params":{}}"#);
    view.read_all();
    assert_eq!(view.phone.messages.last().map(String::as_str), Some(r#"{"method":"event","params":{}}"#), "the stream has no hole");
    assert!(view.ended().is_empty(), "the session goes on");

    let mut view = LiveView::new();
    view.send("half sent", &picture(6 * 1024 * 1024));
    view.send("behind it", &picture(1024));
    assert!(view.settled("half sent").is_none() && view.relay_writes() > 2, "its head entered, its tail waits for the window");
    view.coordinator.cancel_send(1);
    view.coordinator.settle();
    assert_eq!(view.ended(), [json!("revoked")], "a record of it is in the stream: the session ends rather than leave a hole");
}

impl RelayPhone {
    fn new() -> Self {
        Self {
            receiver: mixdog_remote::transport::receiver::Receiver::new(),
            assembler: mixdog_remote::transport::split::MessageAssembler::new(AssemblyPool::default()),
            taken: 0,
            acks: 0,
            messages: Vec::new(),
        }
    }

    /// Takes what the desktop wrote, then acks what it took. False: nothing new.
    fn read_and_ack(&mut self, log: &Log, coordinator: &mut Coordinator<ChannelFake, HostFake>) -> bool {
        let written: Vec<Vec<u8>> = log.borrow().relay_raw[self.taken..].to_vec();
        self.taken += written.len();
        let mut through = None;
        for message in &written {
            if let mixdog_remote::transport::frame::Message::Record(record) =
                mixdog_remote::transport::frame::decode_message(message).expect("a conforming message")
            {
                self.receiver.accept(&record, 0);
            }
        }
        while let Some((sequence, box_bytes)) = self.receiver.next().map(|(sequence, bytes)| (sequence, bytes.to_vec())) {
            let (_, plaintext) = open_box(&box_bytes, APP_MAGIC).expect("an application box");
            self.receiver.commit(sequence, 0).expect("in order");
            if let mixdog_remote::transport::split::Assembly::Complete(bytes) = self.assembler.accept(&plaintext, 0).expect("the phone's reassembly takes it") {
                self.messages.push(String::from_utf8(bytes).expect("text"));
            }
            through = Some(sequence);
        }
        let Some(through) = through else { return false };
        self.acks += 1;
        let ack = make_box(CONTROL_MAGIC, self.acks, &mixdog_remote::transport::control::ack_json(through, &[]));
        coordinator.receive("relay", &mixdog_remote::transport::frame::encode_control(&ack).expect("a control message"));
        coordinator.settle();
        true
    }
}

/// A coordinator and the phone on its relay carrier; `binary`: the session's handshake settled binary records.
fn relay_session(binary: bool) -> (Log, Coordinator<ChannelFake, HostFake>, RelayPhone) {
    let log = gated_log();
    log.borrow_mut().options = json!({ "binary": binary });
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let coordinator = Coordinator::new("session-1", channel, HostFake { log: log.clone(), now: Rc::new(Cell::new(1_000)) }, AssemblyPool::default());
    let mut phone = RelayPhone::new();
    phone.assembler = mixdog_remote::transport::split::MessageAssembler::with_format(AssemblyPool::default(), binary);
    (log, coordinator, phone)
}

/// The reply of a byte-range read, attached, at its size of 9 MiB, the records the PC sends: still waiting for the window when a
/// later message is sent.
fn attached_range_reply() -> (String, mixdog_remote::transport::split::Prepared) {
    let data = base64::engine::general_purpose::STANDARD.encode(vec![7u8; 7 * 1024 * 1024]);
    let text = format!(r#"{{"id":7,"result":{{"offset":0,"data":"{data}"}}}}"#);
    let message = mixdog_remote::transport::attach::lift(&text, "result", "data").expect("attached");
    (text, mixdog_remote::transport::split::prepare_attached(message, false).expect("prepared"))
}

/// A large message still waiting for the window when a streaming delta is sent: only an attached reply, which answers a byte-range
/// read and so settles nothing but its own call, lets the delta be sealed between its parts, and only on a session with binary
/// records. Everything else keeps its place: a reply given as text, whatever its method (`terminal/attach`'s replay cut, which the
/// output after it continues; one the transport does not know; one that opens a subscription), a large notification (a snapshot
/// the deltas after it build on) and a call. Without binary records every large message does, as before.
#[test]
fn a_small_message_overtakes_only_an_attached_range_reply_in_flight_on_a_binary_record_session() {
    let (range, attached) = attached_range_reply();
    let big = "x".repeat(9 * 1024 * 1024);
    let replay_cut = format!(r#"{{"id":8,"result":{{"tabId":"t1","replay":"{big}","replayCut":{{"stream":3,"offset":40}}}}}}"#);
    let unknown = format!(r#"{{"id":9,"result":{{"data":"{big}"}}}}"#);
    let subscribing = format!(r#"{{"id":10,"result":{{"thread":{{"title":"{big}"}},"subscription":{{"id":"sub-1","mode":"snapshot"}}}}}}"#);
    let notification = format!(r#"{{"method":"thread/updated","params":{{"data":"{big}"}}}}"#);
    let call = format!(r#"{{"id":11,"method":"host/state/set","params":{{"data":"{big}"}}}}"#);
    let delta = r#"{"method":"turn/delta","params":{"delta":"hi"}}"#;
    for (binary, large, prepared, overtaken) in [
        (true, &range, Some(&attached), true),
        (true, &replay_cut, None, false),
        (true, &unknown, None, false),
        (true, &subscribing, None, false),
        (true, &notification, None, false),
        (true, &call, None, false),
        (false, &range, None, false),
    ] {
        let (log, mut pc, mut phone) = relay_session(binary);
        let options = || SendOptions { droppable: false, stream: None, meter: None, gate: None };
        let sent = match prepared {
            Some(prepared) => pc.send_prepared(prepared.clone(), options()),
            None => pc.send(large, options()),
        };
        assert!(matches!(sent, Sent::Queued(_)), "queued");
        pc.settle();
        assert!(matches!(pc.send(delta, options()), Sent::Queued(_)), "queued");
        pc.settle();
        let delta_at = phone_order(&log).iter().position(|text| text == delta);
        while phone.read_and_ack(&log, &mut pc) {}
        let order: Vec<&str> = phone
            .messages
            .iter()
            .map(|text| {
                if text == delta {
                    "delta"
                } else if text == large {
                    "large"
                } else {
                    "other"
                }
            })
            .collect();
        let expected = if overtaken { ["delta", "large"] } else { ["large", "delta"] };
        assert_eq!(order, expected, "binary records: {binary}, {}", &large[..24]);
        assert_eq!(delta_at.is_some(), overtaken, "the delta was on the wire before the large message was whole (binary records: {binary})");
    }
}

/// On a binary-record session a message a write gate holds (a live-view picture) never overtakes a large reply, and nothing
/// queued behind it does either: each is sealed in its order, the gate asked at the picture's write. With the gate closed by then
/// the picture is refused whole and the delta behind it still arrives after the reply, with no hole in the stream.
#[test]
fn a_gated_message_on_a_binary_record_session_overtakes_nothing_and_nothing_overtakes_it() {
    let (reply, attached) = attached_range_reply();
    let frame = picture(1024);
    let delta = r#"{"method":"turn/delta","params":{"delta":"hi"}}"#;
    for open in [true, false] {
        let (log, mut pc, mut phone) = relay_session(true);
        let (allowed, _writes, gate) = write_gate();
        for (ticket, (name, text, gated)) in
            [("reply", reply.as_str(), false), ("picture", frame.as_str(), true), ("delta", delta, false)].into_iter().enumerate()
        {
            log.borrow_mut().tickets.insert(ticket as u64 + 1, json!({ "id": name }));
            let options = SendOptions { droppable: false, stream: None, meter: None, gate: gated.then(|| gate.clone()) };
            let sent = if name == "reply" { pc.send_prepared(attached.clone(), options) } else { pc.send(text, options) };
            assert!(matches!(sent, Sent::Queued(queued) if queued == ticket as u64 + 1), "{name} queued");
            pc.settle();
        }
        assert!(phone_order(&log).is_empty(), "nothing went ahead of the reply still in flight (gate open: {open})");
        if !open {
            allowed.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        while phone.read_and_ack(&log, &mut pc) {}
        let expected: Vec<&str> = if open { vec![reply.as_str(), frame.as_str(), delta] } else { vec![reply.as_str(), delta] };
        assert!(phone.messages == expected, "each in its order (gate open: {open}): {} messages", phone.messages.len());
        let settled = log.borrow().results.iter().find(|result| result["id"] == "picture").cloned();
        let written =
            if open { settled.as_ref().is_some_and(|result| result["ok"].as_u64().is_some()) } else { settled == Some(json!({ "id": "picture", "ok": null })) };
        assert!(written, "the picture was written only while its gate was open: {settled:?}");
        assert!(log.borrow().effects.iter().all(|effect| effect["e"] != "ended"), "the session goes on");
    }
}

/// The whole messages the relay carries so far, read as a phone would without acking: what reached the wire, in order.
fn phone_order(log: &Log) -> Vec<String> {
    let mut phone = RelayPhone::new();
    phone.assembler = mixdog_remote::transport::split::MessageAssembler::with_format(AssemblyPool::default(), log.borrow().options["binary"] == true);
    for raw in log.borrow().relay_raw.clone() {
        if let Ok(mixdog_remote::transport::frame::Message::Record(record)) = mixdog_remote::transport::frame::decode_message(&raw) {
            phone.receiver.accept(&record, 0);
        }
    }
    while let Some((sequence, box_bytes)) = phone.receiver.next().map(|(sequence, bytes)| (sequence, bytes.to_vec())) {
        let (_, plaintext) = open_box(&box_bytes, APP_MAGIC).expect("an application box");
        phone.receiver.commit(sequence, 0).expect("in order");
        if let mixdog_remote::transport::split::Assembly::Complete(bytes) = phone.assembler.accept(&plaintext, 0).expect("taken") {
            phone.messages.push(String::from_utf8(bytes).expect("text"));
        }
    }
    phone.messages
}

/// A binary-record session whose direct path opened and passed its validation ping at `now` 10: the coordinator, the clock and
/// the connection id. `options` are the log's, `peerHost` and `binary` among them.
fn direct_session(options: Value) -> (Log, Coordinator<ChannelFake, HostFake>, Rc<Cell<u64>>, String) {
    let log = gated_log();
    log.borrow_mut().options = options;
    let now = Rc::new(Cell::new(0));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut pc = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    pc.tick();
    pc.settle();
    let connection = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([1u8; 16]);
    let prints: Vec<Value> = fingerprints().iter().map(Fingerprint::to_json).collect();
    let answer = json!({ "v": 1, "sessionId": session_id, "connectionId": connection, "generation": 1, "t": "answer", "sdp": sdp(), "fingerprints": prints });
    pc.receive("relay", &control_message(1, &canon(&answer)));
    pc.settle();
    pc.peer_open(&connection, Some(262_144.0), None);
    pc.settle();
    let validation = log
        .borrow()
        .effects
        .iter()
        .rev()
        .find_map(|effect| {
            (effect["e"] == "seal-control" && effect["lane"].as_str().is_some_and(|lane| lane.starts_with("direct:")) && effect["message"]["t"] == "ping")
                .then(|| effect["message"]["id"].as_u64().expect("a ping id"))
        })
        .expect("the validation ping");
    now.set(10);
    pc.receive(&format!("direct:{connection}"), &control_message(1, &mixdog_remote::transport::control::pong_json(validation)));
    pc.settle();
    (log, pc, now, connection)
}

fn control_message(sequence: u64, text: &str) -> Vec<u8> {
    mixdog_remote::transport::frame::encode_control(&make_box(CONTROL_MAGIC, sequence, text)).expect("a control message")
}

/// A large reply whose first parts went on the direct path when that path failed: the rest, and whatever the phone had not
/// acknowledged, go on the relay, and the phone delivers the reply once, byte for byte.
#[test]
fn a_large_message_arrives_whole_across_a_switch_from_the_direct_path_to_the_relay() {
    let (log, mut pc, now, connection) = direct_session(json!({ "peerHost": true, "binary": true }));
    let is_record = |raw: &[u8]| matches!(mixdog_remote::transport::frame::decode_message(raw), Ok(mixdog_remote::transport::frame::Message::Record(_)));
    let data =
        base64::engine::general_purpose::STANDARD.encode((0..2 * 1024 * 1024).map(|i: u32| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect::<Vec<u8>>());
    let reply = format!(r#"{{"id":9,"result":{{"data":"{data}"}}}}"#);
    let _ = pc.send(&reply, SendOptions { droppable: false, stream: None, meter: None, gate: None });
    pc.settle();
    let on_direct = log.borrow().direct_raw.clone();
    assert!(on_direct.len() > 8, "the reply went on the direct path: {} messages", on_direct.len());
    let mut phone = PhoneStream::new();
    phone.assembler = mixdog_remote::transport::split::MessageAssembler::with_format(AssemblyPool::default(), true);
    // Half of it reaches the phone; then the path fails.
    for raw in &on_direct[..on_direct.len() / 2] {
        phone.take(raw, "direct", 10);
    }
    pc.peer_failed(&connection, CloseReason::IceFailed, None);
    pc.settle();

    let (mut relay_taken, mut acks) = (log.borrow().relay_raw.len(), 1);
    for at in (20..=30_000).step_by(25) {
        now.set(at);
        pc.tick();
        pc.settle();
        let fresh: Vec<Vec<u8>> = log.borrow().relay_raw[relay_taken..].to_vec();
        relay_taken += fresh.len();
        for raw in fresh.iter().filter(|raw| is_record(raw)) {
            phone.take(raw, "relay", at);
        }
        if let Some(due) = phone.receiver.ack_due(at) {
            phone.receiver.ack_sent(due.through);
            acks += 1;
            pc.receive("relay", &control_message(acks, &mixdog_remote::transport::control::ack_json(due.through, &due.ranges)));
            pc.settle();
        }
        if !phone.delivered.is_empty() {
            break;
        }
    }
    assert_eq!(phone.delivered.len(), 1, "the reply was delivered once");
    let (_, carrier, text) = &phone.delivered[0];
    assert_eq!(*carrier, "relay", "its last part came on the relay");
    assert!(*text == reply, "the reply arrived byte for byte ({} of {} bytes)", text.len(), reply.len());
}

/// A streaming delta sent while a large reply streams on the direct path waits behind no more of the reply than what bulk may
/// leave in the carrier's queue (`peer_window`, from the drain the carrier measured) and the one part admitted within it. Here the
/// path drains 32 KiB a round trip, so the bound (two round trips' drain) is below one part: the delta is sealed right after the
/// first part, and the next part enters once the queue drained to the bound. With the fixed 1 MiB gate four more parts went first.
#[test]
fn a_streaming_delta_waits_behind_at_most_one_part_of_a_large_reply_once_the_direct_carrier_reported_its_drain() {
    let (log, mut pc, _now, connection) = direct_session(json!({ "peerHost": true, "binary": true, "directQueue": true }));
    let bulk_bound = 2 * 32 * 1024;
    pc.peer_window(&connection, bulk_bound);
    pc.settle();
    // A range reply, attached: each part is larger than the bound.
    let data =
        base64::engine::general_purpose::STANDARD.encode((0..2 * 1024 * 1024).map(|i: u32| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect::<Vec<u8>>());
    let reply = format!(r#"{{"id":7,"result":{{"data":"{data}"}}}}"#);
    let attached = mixdog_remote::transport::attach::lift(&reply, "result", "data").expect("attached");
    let delta = r#"{"method":"turn/delta","params":{"delta":"hi"}}"#;
    let options = || SendOptions { droppable: false, stream: None, meter: None, gate: None };
    let _ = pc.send_prepared(mixdog_remote::transport::split::prepare_attached(attached, false).expect("prepared"), options());
    pc.settle();
    let _ = pc.send(delta, options());
    pc.settle();
    let sequences = || {
        let mut seen: Vec<u64> = Vec::new();
        for raw in &log.borrow().direct_raw {
            if let Ok(mixdog_remote::transport::frame::Message::Record(record)) = mixdog_remote::transport::frame::decode_message(raw)
                && seen.last() != Some(&record.sequence())
            {
                seen.push(record.sequence());
            }
        }
        seen
    };
    assert_eq!(sequences(), [1, 2], "one part of the reply, then the delta");
    let mut phone = PhoneStream::new();
    phone.assembler = mixdog_remote::transport::split::MessageAssembler::with_format(AssemblyPool::default(), true);
    for raw in log.borrow().direct_raw.clone() {
        phone.take(&raw, "direct", 10);
    }
    assert!(phone.delivered.iter().any(|(_, _, text)| text == delta), "the phone has the delta");

    log.borrow_mut().buffered = bulk_bound;
    pc.peer_drain(&connection);
    pc.settle();
    assert_eq!(sequences(), [1, 2, 3], "the queue drained to the bound: the next part entered");
}

/// A session kept across its relay leg's end (`relay_detached`) and taken up by the phone's next leg (`relay_attached`): nothing is
/// written or timed while it is kept; on the new leg each message, in both directions, is delivered once and in order — what the
/// other end had before the gap is not delivered again, and what was sent during it arrives — with the same record sequences.
#[test]
fn a_kept_session_delivers_each_message_once_in_order_in_both_directions_after_its_relay_leg_returns() {
    let log = gated_log();
    let now = Rc::new(Cell::new(1_000));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let mut pc = Coordinator::new("session-1", channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let send = |pc: &mut Coordinator<ChannelFake, HostFake>, text: &str| {
        assert!(matches!(pc.send(text, SendOptions { droppable: false, stream: None, meter: None, gate: None }), Sent::Queued(_)));
        pc.settle();
    };
    let is_record = |raw: &[u8]| matches!(mixdog_remote::transport::frame::decode_message(raw), Ok(mixdog_remote::transport::frame::Message::Record(_)));
    let records = |log: &Log, from: usize| -> Vec<Vec<u8>> { log.borrow().relay_raw[from..].iter().filter(|raw| is_record(raw)).cloned().collect() };
    let phone_record =
        |sequence: u64, text: &str| mixdog_remote::transport::frame::encode_record(&make_box(APP_MAGIC, sequence, text)).expect("a record").remove(0);
    let control =
        |sequence: u64, text: &str| mixdog_remote::transport::frame::encode_control(&make_box(CONTROL_MAGIC, sequence, text)).expect("a control message");
    let delivered = |log: &Log| -> Vec<String> {
        log.borrow()
            .effects
            .iter()
            .filter(|effect| effect["e"] == "deliver")
            .map(|effect| effect["payload"]["m"].as_str().unwrap_or_default().to_owned())
            .collect()
    };

    // Before the gap: the phone has the PC's a and b (its ack is lost with the leg); the PC has the phone's 1 and 2.
    let mut phone = PhoneStream::new();
    send(&mut pc, r#"{"m":"a"}"#);
    send(&mut pc, r#"{"m":"b"}"#);
    for raw in records(&log, 0) {
        phone.take(&raw, "relay", 1_000);
    }
    for (sequence, text) in [(1, r#"{"m":"1"}"#), (2, r#"{"m":"2"}"#)] {
        pc.receive("relay", &phone_record(sequence, text));
        pc.settle();
    }
    assert_eq!(delivered(&log), ["1", "2"]);

    pc.relay_detached();
    pc.settle();
    assert!(pc.relay_parked());
    let written = log.borrow().relay_raw.len();
    send(&mut pc, r#"{"m":"c"}"#);
    for at in [2_000, 30_000, 120_000] {
        now.set(at);
        pc.tick();
        pc.settle();
    }
    assert_eq!(log.borrow().relay_raw.len(), written, "nothing is written while the session is kept without a leg");

    // The new leg: the PC sends its resume point at once; the phone acks what it has and resends what the PC never acked.
    now.set(120_010);
    pc.relay_attached();
    pc.settle();
    pc.receive("relay", &control(1, &mixdog_remote::transport::control::ack_json(2, &[])));
    pc.settle();
    for (sequence, text) in [(2, r#"{"m":"2"}"#), (3, r#"{"m":"3"}"#)] {
        pc.receive("relay", &phone_record(sequence, text));
        pc.settle();
    }
    let (mut acks, mut taken) = (1, written);
    for at in (120_010..=150_000).step_by(25) {
        now.set(at);
        pc.tick();
        pc.settle();
        let fresh = records(&log, taken);
        taken = log.borrow().relay_raw.len();
        for raw in fresh {
            phone.take(&raw, "relay", at);
        }
        if phone.delivered.len() == 3 {
            if let Some(due) = phone.receiver.ack_due(at) {
                phone.receiver.ack_sent(due.through);
                acks += 1;
                pc.receive("relay", &control(acks, &mixdog_remote::transport::control::ack_json(due.through, &due.ranges)));
                pc.settle();
            }
            break;
        }
    }
    let texts: Vec<&str> = phone.delivered.iter().map(|(_, _, text)| text.as_str()).collect();
    assert_eq!(texts, [r#"{"m":"a"}"#, r#"{"m":"b"}"#, r#"{"m":"c"}"#], "the phone has each of the PC's messages once, in order");
    assert!(phone.dropped.is_empty(), "what the phone acked on its return was not sent again: {:?}", phone.dropped);
    assert_eq!(delivered(&log), ["1", "2", "3"], "the PC delivered the phone's resent 2 once, then 3");
    assert!(log.borrow().effects.iter().all(|effect| effect["e"] != "ended"), "the session went on");
}

/// A phone comes back to a kept session with 2 MB waiting for it, over a relay of 1 MB/s. What it needs for a direct path does not
/// wait behind that: the offer and the host candidate reach it before any of it, and each candidate the desktop finds later behind
/// only the little the relay holds then, not behind the backlog. The direct path never opens here: the backlog still arrives over
/// the relay, each message once and in order.
#[test]
fn what_a_resumed_session_signals_does_not_wait_behind_what_was_kept_for_the_phone() {
    const KEPT: usize = 40;
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true });
    let now = Rc::new(Cell::new(0));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut pc = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let connection = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([2u8; 16]);
    let send = |pc: &mut Coordinator<ChannelFake, HostFake>, text: &str| {
        let _ = pc.send(text, SendOptions { droppable: false, stream: None, meter: None, gate: None });
        pc.settle();
    };
    let candidate = |kind: &str| Candidate {
        candidate: format!("candidate:1 1 udp 1 192.0.2.1 50000 typ {kind}"),
        sdp_mid: Some("0".to_owned()),
        sdp_mline_index: Some(0),
        username_fragment: None,
    };
    pc.tick();
    pc.settle();
    pc.relay_detached();
    pc.settle();
    let expected: Vec<String> = (0..KEPT).map(|id| format!(r#"{{"id":{id},"result":"{}"}}"#, "r".repeat(50_000))).collect();
    for text in &expected {
        send(&mut pc, text);
    }

    let mut relay = SlowRelay { bytes_per_ms: 1_000.0, ..SlowRelay::default() };
    relay.hand(&log, 0);
    relay.arrived(1_000);
    let mut phone = PhoneStream::new();
    // What the desktop finds, and what the phone sends back, each when it is due.
    let mut found: Vec<(u64, Option<Candidate>)> = Vec::new();
    let mut acks: Vec<(u64, String)> = Vec::new();
    let (mut signaled_at, mut read, mut ack_sequence) = (Vec::new(), Vec::new(), 0);
    now.set(1_000);
    pc.relay_attached();
    pc.settle();
    for at in 1_000..=12_000 {
        now.set(at);
        if at % 25 == 0 {
            pc.tick();
            pc.settle();
        }
        for (_, candidate) in found.extract_if(.., |(when, _)| *when <= at).collect::<Vec<_>>() {
            pc.peer_candidate_event(&connection, candidate, None);
            pc.settle();
        }
        for (_, ack) in acks.extract_if(.., |(when, _)| *when <= at).collect::<Vec<_>>() {
            ack_sequence += 1;
            pc.receive("relay", &control_message(ack_sequence, &ack));
            pc.settle();
        }
        for kind in relay.hand(&log, at) {
            if kind == "offer" {
                found = vec![(at + 2, Some(candidate("host"))), (at + 200, Some(candidate("srflx"))), (at + 500, Some(candidate("relay"))), (at + 510, None)];
            }
            if kind == "candidate" {
                signaled_at.push(at);
            }
        }
        for (index, kind) in relay.arrived(at) {
            if kind.starts_with("record ") {
                let raw = log.borrow().relay_raw[index].clone();
                phone.take(&raw, "relay", at);
            }
            read.push((at, kind));
        }
        if let Some(due) = phone.receiver.ack_due(at) {
            phone.receiver.ack_sent(due.through);
            acks.push((at + ONE_WAY_MS, mixdog_remote::transport::control::ack_json(due.through, &due.ranges)));
        }
    }

    let first = |kind: &str| read.iter().position(|(_, read)| read == kind).unwrap_or_else(|| panic!("no {kind} reached the phone: {read:?}"));
    assert!(first("offer") < first("record 1"), "the offer came behind what was kept: {read:?}");
    assert!(first("candidate") < first("record 1"), "the host candidate came behind what was kept: {read:?}");
    let arrived_at: Vec<u64> = read.iter().filter(|(_, kind)| kind == "candidate").map(|(at, _)| *at).collect();
    let took: Vec<u64> = arrived_at.iter().zip(&signaled_at).map(|(arrived, signaled)| arrived - signaled).collect();
    assert_eq!(took.len(), 4, "{read:?}");
    assert!(took.iter().all(|took| *took <= ONE_WAY_MS + 200), "each candidate's way to the phone, in ms: {took:?}");
    assert!(phone.delivered.iter().map(|(_, _, text)| text).eq(expected.iter()), "each kept message once, in order");
    let last = phone.delivered.last().expect("the backlog").0;
    assert!(last <= 1_000 + 5_000, "the backlog was complete at {last} ms");
}

/// ICE leaves a relayed pair for a direct one under an open path: from there the path is named direct, in the log, the diagnostics
/// and the close line, and since the connection is the same one, nothing is sent again and the relay is not written to.
#[test]
fn a_path_that_left_turn_is_named_direct_and_sends_nothing_again() {
    use mixdog_remote::webrtc::config::CandidatePair;
    use mixdog_remote::webrtc::config::CandidateType;
    let log = gated_log();
    log.borrow_mut().options = json!({ "peerHost": true });
    let now = Rc::new(Cell::new(0));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let session_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 32]);
    let mut pc = Coordinator::new(&session_id, channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    pc.tick();
    pc.settle();
    let connection = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([1u8; 16]);
    let named = |kind: &str, address: &str| Candidate {
        candidate: format!("candidate:1 1 udp 1 {address} 50000 typ {kind}"),
        sdp_mid: Some("0".to_owned()),
        sdp_mline_index: Some(0),
        username_fragment: None,
    };
    pc.peer_candidate_event(&connection, Some(named("srflx", "198.51.100.4")), None);
    let signal = |tail: Value| with(json!({ "v": 1, "sessionId": session_id, "connectionId": connection, "generation": 1 }), tail);
    let prints: Vec<Value> = fingerprints().iter().map(Fingerprint::to_json).collect();
    pc.receive("relay", &control_message(1, &canon(&signal(json!({ "t": "answer", "sdp": sdp(), "fingerprints": prints })))));
    pc.receive("relay", &control_message(2, &canon(&signal(json!({ "t": "candidate", "candidate": candidate_json(&Some(named("srflx", "198.51.100.4"))) })))));
    pc.settle();
    let pair = |remote_type, rtt| CandidatePair {
        local_type: CandidateType::Host,
        remote_type,
        protocol: None,
        relay_protocol: None,
        current_round_trip_time_ms: Some(rtt),
        available_outgoing_bitrate: None,
    };
    now.set(5_000);
    pc.peer_open(&connection, Some(262_144.0), Some(pair(CandidateType::Relay, 292.0)));
    pc.settle();
    let ping = log.borrow().effects.iter().rev().find_map(|effect| (effect["message"]["t"] == "ping").then(|| effect["message"]["id"].as_u64())).flatten();
    pc.receive(&format!("direct:{connection}"), &control_message(1, &mixdog_remote::transport::control::pong_json(ping.expect("the validation ping"))));
    pc.settle();
    assert_eq!(pc.diagnostics().path, "turn");
    let _ = pc.send(r#"{"id":1}"#, SendOptions { droppable: false, stream: None, meter: None, gate: None });
    pc.settle();
    let written = |log: &Log| {
        let log = log.borrow();
        (log.relay_raw.len(), log.direct_raw.len())
    };
    let before = written(&log);

    now.set(6_200);
    pc.peer_moved(&connection, pair(CandidateType::Prflx, 7.0));
    pc.peer_moved(&connection, pair(CandidateType::Prflx, 7.0));
    pc.settle();
    assert_eq!(pc.diagnostics().path, "direct");
    assert_eq!(written(&log), before, "nothing goes again");
    pc.peer_failed(&connection, CloseReason::ChannelFailed, None);
    pc.settle();
    let lines: Vec<String> = log.borrow().effects.iter().filter_map(|effect| effect["line"].as_str().map(str::to_owned)).collect();
    let moved: Vec<&String> = lines.iter().filter(|line| line.contains("reason=pair-moved")).collect();
    assert!(matches!(moved[..], [line] if line.ends_with(" path=direct reason=pair-moved generation=1 remote=prflx after-ms=6200")), "{moved:?}");
    let closed = lines.iter().find(|line| line.contains("direct-closed")).expect("the close line");
    assert!(closed.contains(",left-turn:6200 ") && closed.contains(" shared-nat=yes ") && closed.contains(" pair-rtt-ms=7.0 "), "{closed}");
    assert!(lines.iter().all(|line| !line.contains("198.51.100.4")), "no address is logged");
}

/// A kept session commits nothing new to what its resume must replay: a message handed over while it is kept waits unsealed (no
/// sequence taken, its bytes counted once), no media record is admitted, and on the new leg the message is sealed as the next
/// record, behind those retained.
#[test]
fn a_kept_session_seals_nothing_until_its_leg_returns() {
    let log = gated_log();
    let now = Rc::new(Cell::new(1_000));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let mut pc = Coordinator::new("session-1", channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let options = || SendOptions { droppable: false, stream: None, meter: None, gate: None };
    assert!(matches!(pc.send(r#"{"m":"a"}"#, options()), Sent::Queued(_)));
    pc.settle();
    assert_eq!(pc.next_sequence(), 2, "a is record 1");
    let retained = pc.held_bytes();
    assert!(retained > 0, "a stays retained until acknowledged");
    assert!(pc.media_can_admit("stream-1"), "a carried session admits media");

    pc.relay_detached();
    pc.settle();
    let late = r#"{"m":"b","pad":"................................"}"#;
    assert!(matches!(pc.send(late, options()), Sent::Queued(_)));
    pc.settle();
    for at in [2_000, 60_000] {
        now.set(at);
        pc.tick();
        pc.settle();
    }
    assert_eq!(pc.next_sequence(), 2, "nothing was sealed while kept");
    assert_eq!(pc.held_bytes(), retained + late.len(), "the waiting message is held once, unsealed");
    assert!(!pc.media_can_admit("stream-1"), "no media record is admitted while kept");

    now.set(60_010);
    pc.relay_attached();
    pc.settle();
    assert_eq!(pc.next_sequence(), 3, "on the new leg it is sealed as record 2");
    assert!(pc.media_can_admit("stream-1"));
    assert!(log.borrow().effects.iter().all(|effect| effect["e"] != "ended"), "the session went on");
}

/// A droppable message (terminal output) handed to a kept session whose send window is full is not dropped: the phone that takes the
/// session up skips its resync, so a message settled as dropped would be a hole it never fills. That holds for one queued while
/// kept and for one handed over while kept whose packing ends only after the phone's resume ack on the new leg, an ack that
/// released nothing. Both wait unsealed and, once an ack makes room, are sealed as the next records, in order.
#[test]
fn a_kept_session_drops_nothing_its_phone_would_miss() {
    let log = gated_log();
    let now = Rc::new(Cell::new(1_000));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let mut pc = Coordinator::new("session-1", channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let options = |droppable| SendOptions { droppable, stream: None, meter: None, gate: None };
    let ack = |pc: &mut Coordinator<ChannelFake, HostFake>, control_sequence: u64, through: u64| {
        let ack = mixdog_remote::transport::control::ack_json(through, &[]);
        pc.receive("relay", &mixdog_remote::transport::frame::encode_control(&make_box(CONTROL_MAGIC, control_sequence, &ack)).expect("a control message"));
        pc.settle();
    };
    let filler = format!(r#"{{"m":"{}"}}"#, "x".repeat(32 << 10));
    let fill = |pc: &mut Coordinator<ChannelFake, HostFake>| {
        while pc.can_admit() {
            assert!(matches!(pc.send(&filler, options(false)), Sent::Queued(_)));
            pc.settle();
        }
    };
    fill(&mut pc);
    let delta = r#"{"method":"process/outputDelta","feed":{"id":"terminal"},"params":{"text":"ls"}}"#;
    assert!(matches!(pc.send(delta, options(true)), Sent::Settled(Ok(None))), "on a leg, a full window drops it");
    ack(&mut pc, 1, 1);
    fill(&mut pc);
    let sealed = pc.next_sequence();

    pc.relay_detached();
    pc.settle();
    assert!(matches!(pc.send(delta, options(true)), Sent::Queued(_)), "kept, it is queued");
    let packing = pc.hand_over(delta.len(), false);
    pc.settle();
    assert_eq!(pc.next_sequence(), sealed, "and waits unsealed");

    now.set(60_000);
    pc.relay_attached();
    pc.settle();
    ack(&mut pc, 2, 1);
    assert!(!pc.can_admit(), "the resume ack released nothing");
    let prepared = prepare_send(delta, pc.record_format(), 0).expect("prepared");
    assert!(matches!(pc.send_handed(prepared, options(true), packing), Sent::Queued(_)), "packed after that ack, it is queued too");
    assert_eq!(pc.next_sequence(), sealed);

    ack(&mut pc, 3, sealed - 1);
    assert_eq!(pc.next_sequence(), sealed + 2, "an ack made room: they are the next records");
    assert!(log.borrow().effects.iter().all(|effect| effect["e"] != "ended"), "the session went on");
}

/// The table keeps a session in one step and the session hears it (`relay_detached`) in the next. A message handed over between the
/// two, which the table already admitted as kept (`hand_over` with `parked`), is kept: with the send window full it is queued, not
/// dropped, and once the phone's resume ack on its new leg makes room it is sealed as the next record.
#[test]
fn a_message_handed_over_as_kept_before_the_session_hears_it_is_kept_is_not_dropped() {
    let log = gated_log();
    let now = Rc::new(Cell::new(1_000));
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let mut pc = Coordinator::new("session-1", channel, HostFake { log: log.clone(), now: now.clone() }, AssemblyPool::default());
    let options = |droppable| SendOptions { droppable, stream: None, meter: None, gate: None };
    let filler = format!(r#"{{"m":"{}"}}"#, "x".repeat(32 << 10));
    while pc.can_admit() {
        assert!(matches!(pc.send(&filler, options(false)), Sent::Queued(_)));
        pc.settle();
    }
    let sealed = pc.next_sequence();
    let delta = r#"{"method":"process/outputDelta","feed":{"id":"terminal"},"params":{"text":"ls"}}"#;
    let format = pc.record_format();
    let prepared = || prepare_send(delta, format, 0).expect("prepared");
    let handed = pc.hand_over(delta.len(), false);
    assert!(matches!(pc.send_handed(prepared(), options(true), handed), Sent::Settled(Ok(None))), "handed over on a leg, a full window drops it");

    assert!(!pc.relay_parked(), "the session has not heard it is kept");
    let handed = pc.hand_over(delta.len(), true);
    assert!(matches!(pc.send_handed(prepared(), options(true), handed), Sent::Queued(_)), "handed over as kept, it is queued");
    pc.settle();
    assert_eq!(pc.next_sequence(), sealed, "and waits unsealed");
    pc.relay_detached();
    pc.settle();

    now.set(60_000);
    pc.relay_attached();
    pc.settle();
    let ack = mixdog_remote::transport::control::ack_json(sealed - 1, &[]);
    pc.receive("relay", &mixdog_remote::transport::frame::encode_control(&make_box(CONTROL_MAGIC, 1, &ack)).expect("a control message"));
    pc.settle();
    assert_eq!(pc.next_sequence(), sealed + 1, "the resume ack made room: it is the next record");
    assert!(log.borrow().effects.iter().all(|effect| effect["e"] != "ended"), "the session went on");
}

const MIB: usize = 1024 * 1024;

/// The binary part `index` of a `count`-part message: `0x02 | u32 index | u32 count | bytes`.
fn binary_part(index: u32, count: u32, bytes: usize) -> Vec<u8> {
    let mut part = vec![0x02];
    part.extend_from_slice(&index.to_be_bytes());
    part.extend_from_slice(&count.to_be_bytes());
    part.extend(std::iter::repeat_n(b'x', bytes));
    part
}

/// A session of a binary-record peer over `pool`, at the clock `now`. Over `AssemblyPool::default()` it takes large messages, as a
/// receiver of the PC's replies does; the PC's own sessions take none of their phones' (`AssemblyPool::for_phones`).
fn binary_session(pool: &AssemblyPool, now: &Rc<Cell<u64>>) -> (Log, Coordinator<ChannelFake, HostFake>) {
    let log = gated_log();
    log.borrow_mut().options = json!({ "binary": true });
    let channel = ChannelFake { log: log.clone(), encrypt_sequence: 0, control_sequence: 0, lanes: HashMap::new(), on_seal: None };
    let pc = Coordinator::new("session-1", channel, HostFake { log: log.clone(), now: now.clone() }, pool.clone());
    (log, pc)
}

/// The phone's record `sequence` carrying `plaintext`, whole on the relay.
fn phone_sends(pc: &mut Coordinator<ChannelFake, HostFake>, sequence: u64, plaintext: &[u8]) {
    for message in mixdog_remote::transport::frame::encode_record(&make_box(APP_MAGIC, sequence, plaintext)).expect("a record") {
        pc.receive("relay", &message);
    }
    pc.settle();
}

fn end_reasons(log: &Log) -> Vec<Value> {
    log.borrow().effects.iter().filter(|effect| effect["e"] == "ended").map(|effect| effect["reason"].clone()).collect()
}

/// One record `0x02 | u32 0 | u32 256 | 256 KiB` reserves 64 MiB of a pool that takes large messages. Whether the peer then goes quiet
/// on its leg, is backgrounded (the session kept with no leg), or keeps dropping its leg and resuming before each 60 s pass, the
/// session ends `assembly-stalled` 60 s after that part and the reservation is freed: keeping a session does not stop the clock and
/// a resume does not restart it. Another phone's large message waiting for the room then assembles.
#[test]
fn a_stalled_assembly_ends_its_session_on_its_own_clock_kept_resumed_or_carried() {
    #[derive(Debug, Clone, Copy)]
    enum Then {
        Quiet,
        Backgrounded,
        DropsAndResumes,
    }
    for then in [Then::Quiet, Then::Backgrounded, Then::DropsAndResumes] {
        let pool = AssemblyPool::default();
        let now = Rc::new(Cell::new(1_000));
        let (log, mut pc) = binary_session(&pool, &now);
        phone_sends(&mut pc, 1, &binary_part(0, 256, 256 * 1024));
        assert_eq!(pool.used_bytes(), 64 * MIB, "the first part reserved its message's declared size ({then:?})");

        let (other_log, mut other) = binary_session(&pool, &now);

        // (detach, attach) instants of each gap; each resume comes before the window ends and each drop within 60 s of the resume.
        let gaps: &[(u64, Option<u64>)] = match then {
            Then::Quiet => &[],
            Then::Backgrounded => &[(2_000, None)],
            Then::DropsAndResumes => &[(2_000, Some(20_000)), (21_000, Some(40_000)), (41_000, Some(59_000)), (59_500, None)],
        };
        let mut gaps = gaps.iter().copied().peekable();
        let mut attach_at = None;
        for at in (1_000..=61_000).step_by(500) {
            now.set(at);
            if let Some(&(detach, attach)) = gaps.peek()
                && detach == at
            {
                pc.relay_detached();
                pc.settle();
                attach_at = attach;
                gaps.next();
            }
            if attach_at == Some(at) {
                pc.relay_attached();
                pc.settle();
                attach_at = None;
            }
            if at == 30_000 {
                phone_sends(&mut other, 1, &binary_part(0, 128, 256 * 1024));
                assert_eq!(pool.used_bytes(), 64 * MIB, "another phone's 32 MiB message waits for the room ({then:?})");
            }
            pc.tick();
            pc.settle();
            other.tick();
            other.settle();
            if at < 61_000 {
                assert!(end_reasons(&log).is_empty(), "the session goes on at {at} ms ({then:?})");
                assert_eq!(pool.used_bytes(), 64 * MIB, "still reserved at {at} ms ({then:?})");
            }
        }
        assert_eq!(end_reasons(&log), [json!("assembly-stalled")], "60 s after its last part the session ended ({then:?})");
        assert!(pc.is_closed());
        assert_eq!(pool.used_bytes(), 32 * MIB, "its reservation went, and the waiting message took its room ({then:?})");
        assert!(end_reasons(&other_log).is_empty(), "the waiting phone's session goes on ({then:?})");
        // Nothing more of the stalled message is taken: a later part finds the session ended.
        phone_sends(&mut pc, 2, &binary_part(1, 256, 256 * 1024));
        assert_eq!(pool.used_bytes(), 32 * MIB);
        assert!(log.borrow().effects.iter().all(|effect| effect["e"] != "deliver"), "nothing of the message was delivered ({then:?})");
    }
}

/// A large message whose first part finds the pool full waits, pulling no further record, for at most the assembly clock: 60 s
/// after it first waited its session ends `assembly-stalled` with nothing delivered and nothing reserved, kept or not.
#[test]
fn a_message_waits_for_assembly_room_at_most_the_assembly_clock() {
    for kept in [false, true] {
        let pool = AssemblyPool::default();
        assert!(pool.try_reserve(64 * MIB), "another session's assembly holds the room");
        let now = Rc::new(Cell::new(1_000));
        let (log, mut pc) = binary_session(&pool, &now);
        phone_sends(&mut pc, 1, &binary_part(0, 128, 256 * 1024));
        phone_sends(&mut pc, 2, br#"{"method":"behind"}"#);
        if kept {
            pc.relay_detached();
            pc.settle();
        }
        for at in [30_000, 60_999] {
            now.set(at);
            pc.tick();
            pc.settle();
            assert!(end_reasons(&log).is_empty(), "still waiting at {at} ms (kept: {kept})");
        }
        now.set(61_000);
        pc.tick();
        pc.settle();
        assert_eq!(end_reasons(&log), [json!("assembly-stalled")], "the wait ended the session (kept: {kept})");
        assert_eq!(pool.used_bytes(), 64 * MIB, "it reserved nothing (kept: {kept})");
        assert!(log.borrow().effects.iter().all(|effect| effect["e"] != "deliver"), "nothing behind it was delivered (kept: {kept})");
    }
}

/// The trickle: a 256-part message whose parts come one every 59 s never lets the idle clock fire, and so held 64 MiB of the
/// pool for 256 × 59 s (4.2 h), kept between parts or carried. A part earns only the 10.5 s half the slowest supported path
/// needs for it, so once the 60 s of slack is spent the session ends `assembly-stalled`: 80.97 s after its first part, before
/// its third. A phone that began waiting for the room within the last 60 s then takes it.
#[test]
fn a_trickling_assembly_ends_once_it_falls_below_the_slowest_supported_rate() {
    for kept in [false, true] {
        let pool = AssemblyPool::default();
        let now = Rc::new(Cell::new(1_000));
        let (log, mut pc) = binary_session(&pool, &now);
        let (other_log, mut other) = binary_session(&pool, &now);
        let mut sent = 0;
        let mut ended_at = None;
        for at in (1_000..=120_000).step_by(500) {
            now.set(at);
            if (at - 1_000) % 59_000 == 0 && !pc.is_closed() {
                if kept && sent > 0 {
                    pc.relay_attached();
                    pc.settle();
                }
                sent += 1;
                phone_sends(&mut pc, sent, &binary_part(sent as u32 - 1, 256, 256 * 1024));
                assert_eq!(pool.used_bytes(), 64 * MIB, "the trickle holds its whole message's room (kept: {kept})");
                if kept {
                    pc.relay_detached();
                    pc.settle();
                }
            }
            if at == 30_000 {
                phone_sends(&mut other, 1, &binary_part(0, 128, 256 * 1024));
            }
            pc.tick();
            pc.settle();
            other.tick();
            other.settle();
            if ended_at.is_none() && !end_reasons(&log).is_empty() {
                ended_at = Some(at);
            }
        }
        assert_eq!(sent, 2, "no third part was taken (kept: {kept})");
        assert_eq!(ended_at, Some(82_000), "the first tick past 1 s + 60 s + two parts' 20.97 s ended it (kept: {kept})");
        assert_eq!(end_reasons(&log), [json!("assembly-stalled")]);
        assert!(log.borrow().effects.iter().all(|effect| effect["e"] != "deliver"), "nothing of it was delivered (kept: {kept})");
        assert_eq!(pool.used_bytes(), 32 * MIB, "its room went to the phone waiting for it (kept: {kept})");
        assert!(end_reasons(&other_log).is_empty(), "the waiting phone's session goes on (kept: {kept})");
    }
}

/// The sequence that once held 64 MiB of the PC's pool for 44 minutes and again at once, at the progress floor:
/// `0x02 | u32 0 | u32 256 | 256 KiB`, then one part every 10 s, from two connections of the same credential. A conforming phone
/// sends nothing in parts (its largest message is one record), so the PC refuses the first part: each session ends
/// `protocol-error` with nothing reserved and nothing delivered, whatever the count (2 parts of the smallest message in parts, or
/// 256). Another phone's one-record message is delivered all the while.
#[test]
fn the_pc_refuses_a_phone_message_in_parts_at_its_first_part_and_reserves_nothing() {
    let pool = AssemblyPool::for_phones();
    let now = Rc::new(Cell::new(1_000));
    for count in [256, 5, 2] {
        let (first_log, mut first) = binary_session(&pool, &now);
        let (second_log, mut second) = binary_session(&pool, &now);
        let (other_log, mut other) = binary_session(&pool, &now);
        for index in 0..3u32 {
            now.set(now.get() + 10_000);
            for pc in [&mut first, &mut second] {
                phone_sends(pc, u64::from(index) + 1, &binary_part(index, count, 256 * 1024));
                pc.tick();
                pc.settle();
            }
            phone_sends(&mut other, u64::from(index) + 1, format!(r#"{{"method":"turn/input","params":{{"i":{index}}}}}"#).as_bytes());
            assert_eq!(pool.used_bytes(), 0, "nothing is reserved ({count} parts)");
        }
        for log in [&first_log, &second_log] {
            assert_eq!(end_reasons(log), [json!("protocol-error")], "{count} parts");
            assert!(log.borrow().effects.iter().all(|effect| effect["e"] != "deliver"), "nothing of it was delivered ({count} parts)");
        }
        assert!(end_reasons(&other_log).is_empty(), "the other phone's session goes on ({count} parts)");
        assert_eq!(other_log.borrow().effects.iter().filter(|effect| effect["e"] == "deliver").count(), 3, "its messages were delivered");
    }
}
