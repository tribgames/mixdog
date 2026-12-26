//! The runtime against a scripted relay on loopback, which takes every leg the desktop dials at once (its own, and the one-shot
//! legs of the registrations it revokes) and names each by the device it authenticated as.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine;
use futures::{SinkExt, StreamExt};
use mixdog_core_api::state::{SectionChange, StatePublisher};
use mixdog_protocol::SectionName;
use p256::SecretKey;
use p256::elliptic_curve::Generate;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

use super::*;
use crate::bridge::{AwayCore, DialError, UpEvent, Upstream};
use crate::clients::table::{AUTH_FAILED, DEVICE_KEY_REQUIRED, DEVICE_KEY_TAKEN};
use crate::e2ee::{
    Challenge, Channel, ClaimKeyPair, ClientHandshakeOptions, E2eeError, OpenedApproval, PairingMaterial, RESUME_REFUSED_TYPE, Wire, create_client_handshake,
    generate_claim_key_pair, open_sealed_approval, resume_message, verify_resumed,
};
use crate::section::RemoteSectionValue;

const CRED: &str = "0123456789abcdef0123456789abcdef";

struct Silent;
impl StatePublisher for Silent {
    fn publish(&self, _: SectionName, _: Option<String>, _: SectionChange) {}
}

struct Quiet;
impl RemoteEvents for Quiet {
    fn controller_key_delivered(&self, _: &str) {}
    fn owed_access_changed(&self) {}
    fn status(&self, _: Value) {}
}

/// The lines the runtime writes to the daemon log about device identities.
#[derive(Default)]
struct Logged(Mutex<Vec<String>>);
impl RemoteEvents for Logged {
    fn controller_key_delivered(&self, _: &str) {}
    fn owed_access_changed(&self) {}
    fn status(&self, _: Value) {}
    fn device_identity(&self, line: &str) {
        lock(&self.0).push(line.to_owned());
    }
}

impl Logged {
    fn lines(&self) -> Vec<String> {
        lock(&self.0).clone()
    }
}

/// A device key's public half as a hello presents it.
fn public_of(key: &SecretKey) -> String {
    use p256::elliptic_curve::sec1::ToSec1Point;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key.public_key().to_sec1_point(false).as_bytes())
}

/// The credential id a phone holding `key` claims its pairing under.
fn id_of(key: &SecretKey) -> String {
    device_key_id(&public_of(key)).unwrap()
}

struct NoEffects;
impl PairCodeEffects for NoEffects {
    fn send(&mut self, _: Value) -> bool {
        false
    }
    fn publish(&mut self, _: Option<&PairCodeView>) {}
    fn wake_at(&mut self, _: u64) {}
}

/// A core that takes every bridged socket and says nothing on it.
struct IdleCore;
struct Idle;

#[async_trait]
impl Upstream for Idle {
    async fn send(&mut self, _: Frame) -> Result<(), DialError> {
        Ok(())
    }
    async fn recv(&mut self) -> Option<UpEvent> {
        std::future::pending().await
    }
    async fn close(&mut self, _: u16) {}
}

#[async_trait]
impl Dialer for IdleCore {
    async fn dial(&self, _: &str) -> Result<Box<dyn Upstream>, DialError> {
        Ok(Box::new(Idle))
    }
}

/// A core that hands on every frame a bridged socket brings it, and says nothing.
struct RecordingCore(mpsc::UnboundedSender<Frame>);
struct Recording(mpsc::UnboundedSender<Frame>);

#[async_trait]
impl Upstream for Recording {
    async fn send(&mut self, frame: Frame) -> Result<(), DialError> {
        let _ = self.0.send(frame);
        Ok(())
    }
    async fn recv(&mut self) -> Option<UpEvent> {
        std::future::pending().await
    }
    async fn close(&mut self, _: u16) {}
}

#[async_trait]
impl Dialer for RecordingCore {
    async fn dial(&self, _: &str) -> Result<Box<dyn Upstream>, DialError> {
        Ok(Box::new(Recording(self.0.clone())))
    }
}

/// A core whose every connection the test drives: each dial hands the test the sender of what that connection reads (its replies, its
/// close); dropping the sender ends the connection with no close, as a core restart does.
struct ScriptedCore(mpsc::UnboundedSender<mpsc::UnboundedSender<UpEvent>>);
struct Scripted(mpsc::UnboundedReceiver<UpEvent>);

#[async_trait]
impl Upstream for Scripted {
    async fn send(&mut self, _: Frame) -> Result<(), DialError> {
        Ok(())
    }
    async fn recv(&mut self) -> Option<UpEvent> {
        self.0.recv().await
    }
    async fn close(&mut self, _: u16) {}
}

#[async_trait]
impl Dialer for ScriptedCore {
    async fn dial(&self, _: &str) -> Result<Box<dyn Upstream>, DialError> {
        let (script, read) = mpsc::unbounded_channel();
        let _ = self.0.send(script);
        Ok(Box::new(Scripted(read)))
    }
}

/// A core whose every connection the test drives as [`ScriptedCore`]'s, counting the events the bridge read of them all: each dial
/// hands the test what that connection reads and its end; with `signalled` the connection tells that end apart from what it delivers,
/// as the in-process one does (`Upstream::end_signal`), without it it does not, as a WebSocket does not. `waiting`: the bytes each
/// says it holds back for an away phone.
struct EndingCore {
    dialed: mpsc::UnboundedSender<(mpsc::UnboundedSender<UpEvent>, CancellationToken)>,
    signalled: bool,
    read: Arc<AtomicUsize>,
    waiting: u64,
}
struct Ending {
    events: mpsc::UnboundedReceiver<UpEvent>,
    end: Option<CancellationToken>,
    read: Arc<AtomicUsize>,
    waiting: u64,
}
struct Waiting(u64);

impl AwayCore for Waiting {
    fn set_away(&self, _: bool) {}
    fn waiting_bytes(&self) -> u64 {
        self.0
    }
}

#[async_trait]
impl Upstream for Ending {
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
        self.end.clone()
    }
    fn away_core(&self) -> Option<Arc<dyn AwayCore>> {
        Some(Arc::new(Waiting(self.waiting)))
    }
}

#[async_trait]
impl Dialer for EndingCore {
    async fn dial(&self, _: &str) -> Result<Box<dyn Upstream>, DialError> {
        let (script, events) = mpsc::unbounded_channel();
        let end = CancellationToken::new();
        let _ = self.dialed.send((script, end.clone()));
        Ok(Box::new(Ending { events, end: self.signalled.then_some(end), read: self.read.clone(), waiting: self.waiting }))
    }
}

/// A frame the desktop sent, with the device its leg authenticated as.
type Seen = (String, Value);
type Legs = Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Value>>>>;
type Clients = Arc<Mutex<Vec<Value>>>;
type Claims = Arc<Mutex<HashMap<String, Value>>>;

/// The device id of a leg's Basic credential.
fn device_of(request: &Request) -> String {
    let credential = request.headers().get("authorization").and_then(|value| value.to_str().ok()).and_then(|value| value.strip_prefix("Basic "));
    let decoded = credential.and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok()).unwrap_or_default();
    String::from_utf8_lossy(&decoded).split(':').next().unwrap_or_default().to_owned()
}

/// What the relay answers itself: the listing of `clients`, `revoke_ok` to an unpair, and every device revocation confirmed.
fn answer(frame: &Value, revoke_ok: bool, clients: &Clients) -> Option<Value> {
    match frame["type"].as_str()? {
        "list-clients" => Some(json!({ "type": "clients-list", "requestId": frame["requestId"], "clients": *lock(clients) })),
        "revoke-client" => Some(json!({ "type": "client-revoked", "requestId": frame["requestId"], "ok": revoke_ok })),
        "revoke-device" => Some(json!({ "type": "device-revoked", "ok": true })),
        _ => None,
    }
}

/// One leg: the capabilities, without the `binaryFrames` a relay may withhold (`ice`: with TURN issuance, whose requests it never
/// answers), then the relay's answers and the test's frames.
#[allow(clippy::too_many_arguments, reason = "Test relay: each argument is one of the relay's shared parts.")]
async fn serve(
    stream: tokio::net::TcpStream,
    revoke_ok: bool,
    ice: bool,
    clients: Clients,
    claims: Claims,
    seen: mpsc::UnboundedSender<Seen>,
    legs: Legs,
    stalls: Arc<AtomicUsize>,
    held_listings: Arc<AtomicUsize>,
) {
    let named = Arc::new(Mutex::new(String::new()));
    let name = named.clone();
    let callback = move |request: &Request, response: Response| {
        *lock(&name) = device_of(request);
        Ok::<_, ErrorResponse>(response)
    };
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, callback).await else { return };
    let device = lock(&named).clone();
    let (to_leg, mut outbox) = mpsc::unbounded_channel::<Value>();
    lock(&legs).insert(device.clone(), to_leg);
    let mut caps = json!({ "type": "relay-capabilities", "textFrames": 1, "maxFrameBytes": 1_048_576 });
    if ice {
        caps["ice"] = json!(1);
    }
    if ws.send(Message::Text(caps.to_string().into())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            // `biased`: what the test queued goes out before the answer to a request read in the same wake.
            biased;
            frame = outbox.recv() => {
                let Some(frame) = frame else { return };
                if ws.send(Message::Text(frame.to_string().into())).await.is_err() {
                    return;
                }
            }
            message = ws.next() => {
                let Some(Ok(message)) = message else { return };
                let Message::Text(text) = message else { continue };
                let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                if frame["type"] == "claim-approve"
                    && let Some(claim_id) = frame["claimId"].as_str()
                    && let Some(client) = lock(&claims).remove(claim_id)
                {
                    lock(&clients).push(client);
                } else if frame["type"] == "claim-deny"
                    && let Some(claim_id) = frame["claimId"].as_str()
                {
                    lock(&claims).remove(claim_id);
                }
                let held = match frame["type"].as_str() {
                    Some("revoke-device") => Some(&stalls),
                    Some("list-clients") => Some(&held_listings),
                    _ => None,
                };
                let stalled = held.is_some_and(|left| left.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok());
                if !stalled
                    && let Some(reply) = answer(&frame, revoke_ok, &clients)
                    && ws.send(Message::Text(reply.to_string().into())).await.is_err()
                {
                    return;
                }
                let _ = seen.send((device.clone(), frame));
            }
        }
    }
}

struct Relay {
    port: u16,
    seen: mpsc::UnboundedReceiver<Seen>,
    backlog: Vec<Seen>,
    /// The writer of each device's latest leg.
    legs: Legs,
    /// Pending claims, moved into `clients` when the relay reads their approval.
    claims: Claims,
    /// Device revocations still to read and leave unanswered, their legs held open and silent.
    stalls: Arc<AtomicUsize>,
    /// Listings still to read and leave unanswered.
    held_listings: Arc<AtomicUsize>,
    /// The devices it lists.
    clients: Clients,
}

impl Relay {
    async fn start(revoke_ok: bool) -> Self {
        Self::listing(revoke_ok, &[]).await
    }

    /// A relay that lists the paired devices `clients`.
    async fn listing(revoke_ok: bool, clients: &[&str]) -> Self {
        Self::serving(revoke_ok, false, clients).await
    }

    /// A relay that says it issues TURN credentials and never answers an `ice-servers-request`.
    async fn withholding_ice() -> Self {
        Self::serving(true, true, &[]).await
    }

    async fn serving(revoke_ok: bool, ice: bool, clients: &[&str]) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen_tx, seen) = mpsc::unbounded_channel();
        let legs = Legs::default();
        let held = legs.clone();
        let claims = Claims::default();
        let pending = claims.clone();
        let stalls = Arc::new(AtomicUsize::new(0));
        let left = stalls.clone();
        let held_listings = Arc::new(AtomicUsize::new(0));
        let listings_left = held_listings.clone();
        let clients: Clients = Arc::new(Mutex::new(clients.iter().map(|id| json!({ "id": id })).collect()));
        let listed = clients.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (clients, pending, seen, held, left, listings) =
                    (clients.clone(), pending.clone(), seen_tx.clone(), held.clone(), left.clone(), listings_left.clone());
                tokio::spawn(serve(stream, revoke_ok, ice, clients, pending, seen, held, left, listings));
            }
        });
        Self { port, seen, backlog: Vec::new(), legs, claims, stalls, held_listings, clients: listed }
    }

    /// The next `count` device revocations are read and never answered: each exchange stalls past its upgrade.
    fn stall_revocations(&self, count: usize) {
        self.stalls.store(count, Ordering::SeqCst);
    }

    /// The next `count` listings are read and never answered: each request ends at its control timeout.
    fn hold_listings(&self, count: usize) {
        self.held_listings.store(count, Ordering::SeqCst);
    }

    /// From now on its listings also name `id`.
    fn lists(&self, id: &str) {
        lock(&self.clients).push(json!({ "id": id }));
    }

    /// Ends the latest leg of `device` with no close frame, as a lost network path does.
    fn lose(&self, device: &str) {
        lock(&self.legs).remove(device);
    }

    /// The first frame, kept or still to come, that `wanted` accepts; the others stay for later asks.
    async fn frame(&mut self, wanted: impl Fn(&str, &Value) -> bool) -> Seen {
        if let Some(at) = self.backlog.iter().position(|(device, frame)| wanted(device, frame)) {
            return self.backlog.remove(at);
        }
        loop {
            let seen = self.seen.recv().await.expect("the relay ended");
            if wanted(&seen.0, &seen.1) {
                return seen;
            }
            self.backlog.push(seen);
        }
    }

    /// Every frame that arrived so far and `wanted` accepts, without waiting for more.
    fn arrived(&mut self, wanted: impl Fn(&str, &Value) -> bool) -> Vec<Value> {
        while let Ok(seen) = self.seen.try_recv() {
            self.backlog.push(seen);
        }
        self.backlog.iter().filter(|(device, frame)| wanted(device, frame)).map(|(_, frame)| frame.clone()).collect()
    }

    /// The device of the desktop's leg, once it announced its pairing token (the last of what a leg sends on open).
    async fn leg(&mut self) -> String {
        self.frame(|_, frame| frame["type"] == "set-client-token").await.0
    }

    /// Writes `frame` to the latest leg of `device`.
    fn send(&self, device: &str, frame: Value) {
        if frame["type"] == "client-claim"
            && let (Some(claim_id), Some(client_id)) = (frame["claimId"].as_str(), frame["clientId"].as_str())
        {
            lock(&self.claims).insert(
                claim_id.to_owned(),
                json!({
                    "id": client_id,
                    "name": frame["name"].as_str().unwrap_or_default(),
                    "platform": frame["platform"].as_str().unwrap_or_default(),
                    "browser": frame["browser"].as_str().unwrap_or_default(),
                }),
            );
        }
        lock(&self.legs)[device].send(frame).unwrap();
    }

    /// What the desktop sent client `id` next: a frame's data, or the reason it closed the client.
    async fn to_client(&mut self, id: &str) -> Result<String, String> {
        let (_, frame) = self.frame(|_, frame| matches!(frame["type"].as_str(), Some("frame" | "close-client")) && frame["clientId"] == id).await;
        let text = |name: &str| frame[name].as_str().unwrap_or_default().to_owned();
        if frame["type"] == "close-client" { Err(text("reason")) } else { Ok(text("data")) }
    }

    /// The phone `id` of `credential` opens and completes its handshake.
    async fn pair(&mut self, device: &str, pairing: &PairingMaterial, id: &str, credential: &str) -> Channel {
        self.hello(device, pairing, id, credential, ClientHandshakeOptions::default()).await.expect("the PC took the hello")
    }

    /// The phone `id` named `credential` answers its challenge with a hello made with `options` (no transport, so the PC's answer
    /// is a frame this relay reads): its channel once the PC sent `e2ee-ready`, or the reason the PC closed the leg.
    async fn hello(&mut self, device: &str, pairing: &PairingMaterial, id: &str, credential: &str, options: ClientHandshakeOptions) -> Result<Channel, String> {
        let challenge = self.open(device, id, credential).await;
        let (hello, mut channel) = create_client_handshake(pairing, &challenge, options).unwrap();
        self.send(device, json!({ "type": "frame", "clientId": id, "data": hello.to_string() }));
        let ready: Value = serde_json::from_slice(&channel.open(Wire::Text(&self.to_client(id).await?)).unwrap()).unwrap();
        assert_eq!(ready["type"], "e2ee-ready");
        Ok(channel)
    }

    /// The phone `id` of `credential` opens: the challenge it was sent.
    async fn open(&mut self, device: &str, id: &str, credential: &str) -> Challenge {
        self.send(device, json!({ "type": "client-open", "clientId": id, "browserClientId": credential }));
        Challenge::parse(serde_json::from_str(&self.to_client(id).await.unwrap()).unwrap()).unwrap()
    }

    /// The phone `id` of `credential` opens and answers with a transport hello (`resume`: it keeps its session across a leg's end);
    /// its channel and its session's id. The session's records go on as binary frames this relay does not read.
    async fn pair_transport(&mut self, device: &str, pairing: &PairingMaterial, id: &str, credential: &str, resume: bool) -> (Channel, String) {
        let challenge = self.open(device, id, credential).await;
        let options = ClientHandshakeOptions { transport: true, binary_records: true, resume, ..Default::default() };
        let (hello, channel) = create_client_handshake(pairing, &challenge, options).unwrap();
        self.send(device, json!({ "type": "frame", "clientId": id, "data": hello.to_string() }));
        (channel, challenge.challenge().to_owned())
    }

    /// The relay saw the phone's leg `id` end.
    fn leave(&self, device: &str, id: &str) {
        self.send(device, json!({ "type": "client-close", "clientId": id, "code": 1006, "reason": "" }));
    }

    /// Sends `message` in clear on leg `id`: the PC's answer.
    async fn ask(&mut self, device: &str, id: &str, message: &Value) -> Value {
        self.send(device, json!({ "type": "frame", "clientId": id, "data": message.to_string() }));
        serde_json::from_str(&self.to_client(id).await.expect("an answer, not a close")).unwrap()
    }
}

/// The phones this PC was paired with before device keys: the roster an earlier version wrote, which names them and holds no device
/// book (it is made from this file).
#[allow(clippy::disallowed_methods, reason = "Test-only fixture written before the runtime and its lane exist.")]
fn earlier_roster(dir: &std::path::Path, devices: &[&str]) {
    let clients: Vec<Value> =
        devices.iter().map(|id| json!({ "id": id, "name": "", "platform": "", "browser": "", "createdAt": 0, "lastSeenAt": 0 })).collect();
    let roster = json!({ "clients": clients, "pendingRevokes": [], "controllerKeys": {}, "repairRequired": false });
    std::fs::write(dir.join("clients.json"), roster.to_string()).unwrap();
}

/// A runtime over the remote-access files in `dir`, switched on against the relay at `port`, with device keys as this version ships
/// them ([`crate::DEVICE_KEYS`]). `CRED` and `OTHER_CRED` are paired (an earlier version's roster) unless `dir` holds a roster already.
async fn runtime(dir: &std::path::Path, port: u16) -> RemoteRuntime {
    runtime_with(dir, port, Arc::new(Quiet)).await
}

/// [`runtime`] telling the desktop app's side `events`.
async fn runtime_with(dir: &std::path::Path, port: u16, events: Arc<dyn RemoteEvents>) -> RemoteRuntime {
    runtime_as(dir, port, events, crate::DEVICE_KEYS).await
}

/// [`runtime`] with device keys on: the code kept for the version that ships them.
async fn keyed_runtime(dir: &std::path::Path, port: u16) -> RemoteRuntime {
    keyed_runtime_with(dir, port, Arc::new(Quiet)).await
}

/// [`keyed_runtime`] telling the desktop app's side `events`.
async fn keyed_runtime_with(dir: &std::path::Path, port: u16, events: Arc<dyn RemoteEvents>) -> RemoteRuntime {
    runtime_as(dir, port, events, true).await
}

async fn runtime_as(dir: &std::path::Path, port: u16, events: Arc<dyn RemoteEvents>, device_keys: bool) -> RemoteRuntime {
    runtime_over(dir, port, events, device_keys, Arc::new(IdleCore)).await
}

/// [`runtime_as`] bridging its phones to the core `dialer` reaches.
async fn runtime_over(dir: &std::path::Path, port: u16, events: Arc<dyn RemoteEvents>, device_keys: bool, dialer: Arc<dyn Dialer>) -> RemoteRuntime {
    if !dir.join("clients.json").exists() {
        earlier_roster(dir, &[CRED, OTHER_CRED]);
    }
    let cfg = RuntimeConfig {
        dir: dir.to_path_buf(),
        relay_url: Some(format!("ws://127.0.0.1:{port}")),
        app_version: None,
        durability: mixdog_rt::testing::tokens().durability_io,
        cpu_bulk: mixdog_rt::testing::tokens().cpu_bulk,
        dialer,
        registry: Arc::new(DeviceRegistry::default()),
        section: Arc::new(RemoteSection::new(Arc::new(Silent), RemoteSectionValue::default())),
        settings: Arc::new(AccessSettings::new(dir.to_path_buf(), Arc::new(|| "PC".to_owned()))),
        link: LegLink::default(),
        events,
    };
    let runtime = RemoteRuntime::new(cfg, Box::new(|_| Box::new(NoEffects))).with_device_keys(device_keys);
    runtime.prepare().await.unwrap();
    runtime.start(true).await.unwrap();
    runtime
}

/// A rotation's replaced registration is deleted at the relay on a leg authenticated as itself, and leaves the queue once the
/// relay confirmed it; the live registration is not asked to delete itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_rotation_revokes_the_replaced_registration_at_the_relay() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let replaced = relay.leg().await;
    runtime.rotate().await.unwrap();
    // Nothing but the drain sends `revoke-device`: the bound makes a revocation that never comes a failure, not a hang.
    let revoked = mixdog_rt::time::timeout(Duration::from_secs(30), relay.frame(|_, frame| frame["type"] == "revoke-device")).await;
    let (device, _) = revoked.expect("the replaced registration was never revoked");
    assert_eq!(device, replaced);
    assert_ne!(runtime.host_id(), replaced, "the live registration is another");
    // The drain holds its permit until the confirmed identity has left the queue.
    drop(runtime.inner.device_drain.acquire().await.unwrap());
    let path = dir.path().to_path_buf();
    let queued = runtime.inner.durable(move |lane| DeviceFiles::new(path).load_queue(lane)).await.unwrap().unwrap();
    assert!(queued.is_empty(), "the confirmed revocation left the queue");
    runtime.close().await;
}

/// A revocation the relay leaves unanswered after the upgrade holds the drain no longer than the connection it started on: once
/// that leg is lost and opened again, the replaced registration is revoked on the new connection and leaves the queue.
#[tokio::test(flavor = "multi_thread")]
async fn a_revocation_stalled_on_a_lost_connection_is_made_on_the_next() {
    let bound = Duration::from_secs(30);
    let revocation = |_: &str, frame: &Value| frame["type"] == "revoke-device";
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    relay.stall_revocations(1);
    let runtime = runtime(dir.path(), relay.port).await;
    let replaced = relay.leg().await;
    runtime.rotate().await.unwrap();
    let live = relay.leg().await;
    let (device, _) = mixdog_rt::time::timeout(bound, relay.frame(revocation)).await.expect("the replaced registration was never asked");
    assert_eq!(device, replaced, "the stalled exchange is the replaced registration's");
    relay.lose(&live);
    let reopened = mixdog_rt::time::timeout(bound, relay.leg()).await.expect("the leg was never opened again");
    assert_eq!(reopened, live);
    let (device, _) = mixdog_rt::time::timeout(bound, relay.frame(revocation)).await.expect("the pending revocation waited on the lost connection");
    assert_eq!(device, replaced);
    // The relay confirmed this one; the drain holds its permit until the identity has left the queue.
    drop(runtime.inner.device_drain.acquire().await.unwrap());
    let path = dir.path().to_path_buf();
    let queued = runtime.inner.durable(move |lane| DeviceFiles::new(path).load_queue(lane)).await.unwrap().unwrap();
    assert!(queued.is_empty(), "the revocation acknowledged on the new connection left the queue");
    runtime.close().await;
}

/// An unpair the relay refuses still ends the device's access: its live client is closed before the relay is asked, with the
/// reason phones read as a lost pairing, and its next connection is refused at the open.
#[tokio::test(flavor = "multi_thread")]
async fn an_unpaired_device_is_closed_now_and_refused_at_a_later_open_whatever_the_relay_did() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(false).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let _phone = relay.pair(&device, &pairing, "p1", CRED).await;

    assert!(runtime.revoke_client(CRED).await.is_err(), "the relay refused the unpair");
    relay.frame(|_, frame| frame["type"] == "revoke-client").await;
    let closed = relay.arrived(|_, frame| frame["type"] == "close-client" && frame["clientId"] == "p1");
    assert_eq!(closed, vec![json!({ "type": "close-client", "clientId": "p1", "reason": UNPAIRED_CLOSE })]);

    relay.send(&device, json!({ "type": "client-open", "clientId": "p2", "browserClientId": CRED }));
    assert_eq!(relay.to_client("p2").await, Err(UNPAIRED_CLOSE.to_owned()), "refused, not challenged");
    runtime.close().await;
}

/// A relay that withholds `binaryFrames` and strips the transport offer and `deflate` from the challenge in transit is caught: the
/// phone's transcript check sees the challenge it was given is not the one offered.
#[tokio::test(flavor = "multi_thread")]
async fn a_relay_that_withholds_binary_frames_cannot_alter_the_handshake_unseen() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    relay.send(&device, json!({ "type": "client-open", "clientId": "p1", "browserClientId": CRED }));
    let mut offered: Value = serde_json::from_str(&relay.to_client("p1").await.unwrap()).unwrap();
    let members = offered.as_object_mut().unwrap();
    members.shift_remove("transportWebrtc");
    members.shift_remove("deflate");
    let challenge = Challenge::parse(offered).unwrap();
    let (hello, mut phone) = create_client_handshake(&pairing, &challenge, ClientHandshakeOptions { transport: true, ..Default::default() }).unwrap();
    relay.send(&device, json!({ "type": "frame", "clientId": "p1", "data": hello.to_string() }));
    let ready: Value = serde_json::from_slice(&phone.open(Wire::Text(&relay.to_client("p1").await.unwrap())).unwrap()).unwrap();
    assert_eq!(phone.confirm_handshake(&ready), Err(E2eeError::TranscriptMismatch));
    runtime.close().await;
}

/// The ICE set a relay has not answered for is not in hand, before the request and while it waits: the session the phone opens then
/// sends its records (`e2ee-ready` first) at once instead of holding them for an offer that needs the relay's answer.
#[tokio::test(flavor = "multi_thread")]
async fn an_ice_set_the_relay_has_not_answered_is_not_in_hand() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::withholding_ice().await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    assert_eq!(runtime.ice_in_hand(), None, "nothing was issued yet");
    // The open fetches the set while the phone answers the challenge; the relay reads the request and never answers it.
    relay.send(&device, json!({ "type": "client-open", "clientId": "p1", "browserClientId": CRED }));
    // The bound makes a request that never comes a failure, not a hang.
    let asked = mixdog_rt::time::timeout(Duration::from_secs(30), relay.frame(|_, frame| frame["type"] == "ice-servers-request")).await;
    asked.expect("the open never asked for the ICE set");
    assert_eq!(runtime.ice_in_hand(), None, "a request still waiting for the relay put the set in hand");
    runtime.close().await;
}

/// A device's push subscription is filed under its own credential whatever `clientId` it names; another credential naming its
/// endpoint with other keys is refused, and neither a registration nor a removal touches another device's row.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_subscription_belongs_to_the_credential_that_registered_it() {
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let keys = generate_claim_key_pair().public_key;
    let subscription =
        |p256dh: &str| json!({ "endpoint": "https://push.example/b", "p256dh": p256dh, "auth": "AAAAAAAAAAAAAAAAAAAAAA", "clientId": "device-b" });
    runtime.register_push_subscription("device-b", &subscription(&keys)).await.unwrap();
    assert!(!runtime.remove_push_subscription("device-a", &json!("https://push.example/b")).await.unwrap(), "B's row is not A's to remove");
    // Device A names B, and B's endpoint, with keys of its own: B's browser would no longer read what is sent to it.
    let refused = runtime.register_push_subscription("device-a", &subscription(&generate_claim_key_pair().public_key)).await.unwrap_err();
    assert!(matches!(&refused, RemoteError::Invalid(message) if message == "This push endpoint is registered with other keys."), "{refused:?}");
    // With B's own keys it is B's browser, paired again.
    runtime.register_push_subscription("device-a", &subscription(&keys)).await.unwrap();
    let path = dir.path().to_path_buf();
    let rows = runtime.inner.durable(move |lane| crate::push::legacy::LegacyPushStore::new(&path).list(lane)).await.unwrap().unwrap();
    let owners: Vec<_> = rows.iter().map(|row| (row.client_id.as_str(), row.endpoint.as_str())).collect();
    assert_eq!(owners, [("device-b", "https://push.example/b"), ("device-a", "https://push.example/b")]);
    assert!(runtime.remove_push_subscription("device-a", &json!("https://push.example/b")).await.unwrap());
    let path = dir.path().to_path_buf();
    let rows = runtime.inner.durable(move |lane| crate::push::legacy::LegacyPushStore::new(&path).list(lane)).await.unwrap().unwrap();
    assert_eq!(rows.iter().map(|row| row.client_id.as_str()).collect::<Vec<_>>(), ["device-b"], "only A's own row went");
    runtime.close().await;
}

/// Whether a notification for `device` was posted to its browser at `push.invalid`, a name that never resolves: a post is one the
/// push service refused, and a delivery that posts nothing finds the device without notifications.
async fn posted(runtime: &RemoteRuntime, device: &str) -> bool {
    let push = PushDelivery {
        device_id: device.into(),
        session_id: "session-1".into(),
        title: "Title".into(),
        body: "Done.".into(),
        reason: Reason::TurnFinished,
        host_id: String::new(),
        approval: None,
    };
    match runtime.deliver_push(&push).await {
        Err(sentence) if sentence.starts_with("The push service refused it (") => true,
        Err(sentence) if sentence == PUSH_NOT_ALLOWED => false,
        other => panic!("{other:?}"),
    }
}

/// A browser paired again while its old pairing is still listed holds its one endpoint under both: a notification both devices
/// hear is posted to it once, through the newer pairing, and after an unpair of either it is still posted to through the other.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_paired_twice_is_posted_to_once_and_stays_subscribed_through_either_unpair() {
    const OLD: &str = "1111111111111111aaaaaaaaaaaaaaaa";
    const NEW: &str = "2222222222222222bbbbbbbbbbbbbbbb";
    let browser = json!({ "endpoint": "https://push.invalid/browser", "p256dh": generate_claim_key_pair().public_key, "auth": "AAAAAAAAAAAAAAAAAAAAAA" });
    for (unpaired, kept) in [(OLD, NEW), (NEW, OLD)] {
        let dir = tempfile::tempdir().unwrap();
        // The relay refuses the unpair, so the unpaired device's row stays and only its pairing ends.
        let mut relay = Relay::listing(false, &[OLD, NEW]).await;
        let runtime = runtime(dir.path(), relay.port).await;
        relay.leg().await;
        runtime.list_clients().await.unwrap();
        for credential in [OLD, NEW] {
            runtime.register_push_subscription(credential, &browser).await.unwrap();
        }
        assert_eq!((posted(&runtime, OLD).await, posted(&runtime, NEW).await), (false, true), "one post, through the newer pairing");
        assert!(runtime.revoke_client(unpaired).await.is_err(), "the relay refused the unpair");
        assert!(posted(&runtime, kept).await, "posted through {kept} once {unpaired} was unpaired");
        runtime.close().await;
    }
}

/// A pairing prompt ends with the leg it came on: once remote access is switched off it is gone from the state and cannot be
/// approved, since no leg could carry the answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_prompt_ends_with_its_leg() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let claim = json!({
        "type": "client-claim", "claimId": "claim-1", "clientId": id_of(&SecretKey::generate()),
        "publicKey": generate_claim_key_pair().public_key, "expiresAt": now_ms() + 60_000,
    });
    relay.send(&device, claim);
    // The relay wrote the claim before its answer to this listing, and the leg is read in order.
    runtime.list_clients().await.unwrap();
    assert_eq!(runtime.section_value().claims.len(), 1, "the prompt is shown");
    runtime.stop().await.unwrap();
    assert!(runtime.section_value().claims.is_empty(), "the prompt went with its leg");
    assert!(!runtime.resolve_claim("claim-1", true).await.unwrap(), "no prompt is left to approve");
    runtime.close().await;
}

/// Approving a pairing while connected fetches the updated device list from the relay so settings reads show the newly approved
/// client without a reconnect, named as the relay lists it and shown as taking its own device key alone; rejecting a claim leaves
/// the list untouched and asks the relay for nothing new.
#[tokio::test(flavor = "multi_thread")]
async fn an_approved_pairing_appears_in_the_client_list_without_a_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    // No device was paired before.
    earlier_roster(dir.path(), &[]);
    let mut relay = Relay::start(true).await;
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    // Wait for `on_open`'s initial listing so no background `list-clients` lands later.
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    let claim = |claim_id: &str, client_id: &str, name: &str| {
        json!({
            "type": "client-claim", "claimId": claim_id, "clientId": client_id, "name": name,
            "publicKey": generate_claim_key_pair().public_key, "expiresAt": now_ms() + 60_000,
        })
    };
    let approved = id_of(&SecretKey::generate());
    relay.send(&device, claim("claim-reject", &id_of(&SecretKey::generate()), "Ignored"));
    relay.send(&device, claim("claim-approve", &approved, "Pixel 9"));
    // The relay wrote both claims before its answer to this listing, and the leg is read in order.
    runtime.list_clients().await.unwrap();
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    assert_eq!(runtime.section_value().claims.len(), 2);
    assert!(runtime.section_value().clients.is_empty());

    assert!(runtime.resolve_claim("claim-reject", false).await.unwrap());
    relay.frame(|_, frame| frame["type"] == "claim-deny" && frame["claimId"] == "claim-reject").await;
    runtime.list_if_unanswered().await;
    assert!(runtime.section_value().clients.is_empty(), "a rejected claim adds no device");
    assert!(relay.arrived(|_, frame| frame["type"] == "list-clients").is_empty(), "a rejected claim lists nothing new");

    assert!(runtime.resolve_claim("claim-approve", true).await.unwrap());
    runtime.list_if_unanswered().await;
    let section = runtime.section_value();
    assert_eq!(section.info["connected"], json!(true));
    assert!(section.claims.is_empty());
    assert_eq!(section.clients.len(), 1);
    assert_eq!(section.clients[0]["id"], json!(approved));
    assert_eq!(section.clients[0]["name"], json!("Pixel 9"));
    assert_eq!(section.clients[0]["deviceKey"]["state"], json!("secured"), "only its own key can ever confirm it");
    assert_eq!(section.info["relay"]["clients"][0]["id"], json!(approved));
    assert!(relay.arrived(|_, frame| frame["type"] == "set-client-token").is_empty(), "no reconnect occurred");
    runtime.close().await;
}

const OTHER_CRED: &str = "fedcba9876543210fedcba9876543210";

/// The open the relay leg `leg` reaches now, its generation and its transport session.
fn carried(runtime: &RemoteRuntime, leg: &str) -> Option<(String, u64, Arc<crate::transport::session::TransportSession>)> {
    let state = runtime.inner.state();
    let key = state.table.key_of(leg)?;
    let generation = state.table.generation_of(&key)?;
    let session = state.table.transport(&key, generation)?;
    Some((key, generation, session))
}

/// Waits until the leg `leg` carries a session whose core connection counts as live: the phone's handshake was taken and its bridge
/// dialed. Before that its leg's end keeps nothing and its resume takes nothing up.
async fn bridged(runtime: &RemoteRuntime, leg: &str) {
    let established = async {
        while !carried(runtime, leg).is_some_and(|(key, generation, _)| runtime.inner.bridge.core_live(&key, generation)) {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(5), established).await.expect("the phone was bridged to its core");
}

/// A phone whose relay leg ended takes its session up on its next leg with one proof and one answer: no hello, no new E2EE
/// session, no new open for the core (the same session, generation and record stream go on), and the old leg's id reaches it no
/// more.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_session_is_taken_up_on_the_next_leg_without_a_handshake() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    relay.leave(&device, "p1");

    let challenge = relay.open(&device, "p2", CRED).await;
    assert!(challenge.flag("resume"), "this PC offers resume on every leg");
    let before = {
        let state = runtime.inner.state();
        let generation = state.table.generation_of("p1").expect("the session is kept");
        assert_eq!(state.table.key_of("p1"), None, "the ended leg reaches nothing");
        state.table.transport("p1", generation).expect("a transport session")
    };
    assert!(before.relay_parked(), "kept without a leg");

    let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
    assert!(verify_resumed(phone.resume_key().unwrap(), &session, challenge.challenge(), &answer), "the PC proved the same session: {answer}");
    let (key, _, resumed) = carried(&runtime, "p2").expect("the new leg carries the kept session");
    assert_eq!(key, "p1", "the kept open, not a new one");
    assert!(Arc::ptr_eq(&resumed, &before) && !resumed.relay_parked(), "the same session, on the relay again");
    assert_eq!(runtime.inner.state().table.len(), 1, "the new leg's own open is gone");
    assert!(relay.arrived(|_, frame| frame["type"] == "close-client").is_empty(), "nothing was closed");
    runtime.close().await;
}

/// A kept session with no large message assembling is not woken by its timers for the minutes it may wait for the phone, and its
/// timers run again once its next leg carries it.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_session_sleeps_until_it_is_taken_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    relay.leave(&device, "p1");

    let challenge = relay.open(&device, "p2", CRED).await;
    let kept = {
        let state = runtime.inner.state();
        let generation = state.table.generation_of("p1").expect("the session is kept");
        state.table.transport("p1", generation).expect("a transport session")
    };
    assert!(kept.relay_parked(), "kept without a leg");
    mixdog_rt::time::sleep(Duration::from_millis(100)).await;
    let parked = kept.ticker_wakes();
    mixdog_rt::time::sleep(Duration::from_millis(500)).await;
    let woke = kept.ticker_wakes() - parked;
    assert!(woke <= 1, "a kept session's ticker sleeps, but it woke {woke} times in 500 ms");

    let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
    assert!(verify_resumed(phone.resume_key().unwrap(), &session, challenge.challenge(), &answer), "the PC proved the same session: {answer}");
    let (_, _, resumed) = carried(&runtime, "p2").expect("the new leg carries the kept session");
    assert!(Arc::ptr_eq(&resumed, &kept) && !resumed.relay_parked());
    let attached = resumed.ticker_wakes();
    let ticking = async {
        while resumed.ticker_wakes() == attached {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(5), ticking).await.expect("the ticker runs again on the new leg");
    runtime.close().await;
}

/// A resume is weighed once per leg, against the leg's credential and challenge: another device's leg, a proof made for another
/// leg, a session id without its key, and a second try on one leg are all refused, and none of them ends the kept session; a
/// captured message replayed on a later leg is dropped unanswered. The genuine phone still takes it up.
#[tokio::test(flavor = "multi_thread")]
async fn a_stolen_or_replayed_resume_takes_up_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    let key = phone.resume_key().unwrap();
    relay.leave(&device, "p1");
    let refused = |answer: &Value| answer["type"] == RESUME_REFUSED_TYPE;

    // Another paired device holding the very proof the phone would make for its leg.
    let other = relay.open(&device, "x1", OTHER_CRED).await;
    assert!(refused(&relay.ask(&device, "x1", &resume_message(key, &session, other.challenge())).await), "another credential");

    // The session id with a proof made over another leg's challenge, and with no key at all (another session's).
    let leg = relay.open(&device, "x2", CRED).await;
    let elsewhere = Challenge::create(&["resume"]).challenge().to_owned();
    let mut moved = resume_message(key, &session, &elsewhere);
    moved["challenge"] = json!(leg.challenge());
    assert!(refused(&relay.ask(&device, "x2", &moved).await), "a proof for another leg");
    let (stranger, _) = relay.pair_transport(&device, &pairing, "s1", OTHER_CRED, true).await;
    let leg = relay.open(&device, "x3", CRED).await;
    assert!(refused(&relay.ask(&device, "x3", &resume_message(stranger.resume_key().unwrap(), &session, leg.challenge())).await), "another session's key");

    // One try per leg: after a wrong one, even the genuine proof is refused on that leg.
    let leg = relay.open(&device, "x4", CRED).await;
    let mut wrong = resume_message(key, &session, leg.challenge());
    wrong["proof"] = json!(resume_message(key, &session, &elsewhere)["proof"]);
    assert!(refused(&relay.ask(&device, "x4", &wrong).await));
    assert!(refused(&relay.ask(&device, "x4", &resume_message(key, &session, leg.challenge())).await), "a second try on one leg");

    // The genuine phone on its next leg; then its captured message, replayed on a later leg, is dropped unanswered.
    let leg = relay.open(&device, "p2", CRED).await;
    let genuine = resume_message(key, &session, leg.challenge());
    assert_eq!(relay.ask(&device, "p2", &genuine).await["type"], "e2ee-resumed", "the kept session outlived every refusal");
    let later = relay.open(&device, "x5", CRED).await;
    relay.send(&device, json!({ "type": "frame", "clientId": "x5", "data": genuine.to_string() }));
    let mut retargeted = genuine.clone();
    retargeted["challenge"] = json!(later.challenge());
    assert!(refused(&relay.ask(&device, "x5", &retargeted).await), "the captured proof answers no later leg");
    assert_eq!(carried(&runtime, "p2").map(|(key, ..)| key).as_deref(), Some("p1"), "the phone's leg still carries it");
    assert_eq!(carried(&runtime, "x5").map(|(key, ..)| key).as_deref(), None, "the replaying leg carries nothing");
    runtime.close().await;
}

/// A resumed session is its kept open's: that open leaves the background it was kept in and shows its phone again on the
/// session's next authenticated inbound, which is noted for that open. The new leg's own open was never attached.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_session_shows_its_phone_again_as_the_kept_open() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let registry = runtime.registry();
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    // Ordered behind the hello on the same leg: the open's challenge arrives once the session was attached.
    let _ = relay.open(&device, "o1", OTHER_CRED).await;
    let generation = runtime.inner.state().table.generation_of("p1").expect("the session");
    const CONNECTION: u64 = 77;
    registry.connect_relay_in(CONNECTION, "p1", generation);
    let screen = crate::registry::ScreenReport {
        sessions: Some(std::collections::HashSet::from(["thread".to_owned()])),
        browser_id: None,
        visualize: None,
        foreground: Some(true),
    };
    assert!(registry.report_screen(CONNECTION, screen));
    registry.note_peer_live_in(generation, "p1");
    assert!(registry.credential_shows(CRED, "thread"), "the phone shows the thread");

    relay.leave(&device, "p1");
    let challenge = relay.open(&device, "p2", CRED).await;
    assert!(!registry.credential_shows(CRED, "thread"), "kept in the background");
    let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
    assert_eq!(answer["type"], "e2ee-resumed");
    let _ = relay.open(&device, "o2", OTHER_CRED).await;
    registry.note_peer_live_in(generation, "p1");
    assert!(registry.credential_shows(CRED, "thread"), "the resumed phone shows the thread again");
    runtime.close().await;
}

/// The PC's answer to a resume is the phone's only proof that its session moved: while the relay leg's queue has no room for it the
/// session is not taken up, and once there is room the answer goes out and the session is the new leg's.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_is_taken_up_only_with_its_answer_queued() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    // The listing the leg's opening asks for has left the queue: it would give up its place there once written.
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    relay.leave(&device, "p1");
    let challenge = relay.open(&device, "p2", CRED).await;

    // Other traffic holds every place in the leg's queue.
    let link = runtime.inner.cfg.link.clone();
    let mut held = Vec::new();
    while let Some(permit) = link.slot().clone().and_then(|tx| tx.try_reserve_owned().ok()) {
        held.push(permit);
    }
    assert!(!link.send(&json!({ "type": "ping" })), "the queue is full");
    let resume = resume_message(phone.resume_key().unwrap(), &session, challenge.challenge());
    relay.send(&device, json!({ "type": "frame", "clientId": "p2", "data": resume.to_string() }));
    let taken_up = async {
        while carried(&runtime, "p2").is_none() {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    assert!(mixdog_rt::time::timeout(Duration::from_millis(500), taken_up).await.is_err(), "taken up with no room for its answer");
    let kept = {
        let state = runtime.inner.state();
        state.table.generation_of("p1").and_then(|generation| state.table.transport("p1", generation)).expect("still kept")
    };
    assert!(kept.relay_parked(), "kept without a leg");

    drop(held);
    let answer: Value = serde_json::from_str(&relay.to_client("p2").await.expect("an answer, not a close")).unwrap();
    assert!(verify_resumed(phone.resume_key().unwrap(), &session, challenge.challenge(), &answer), "the PC proved the session: {answer}");
    assert_eq!(carried(&runtime, "p2").map(|(key, ..)| key).as_deref(), Some("p1"), "the new leg carries the kept session");
    runtime.close().await;
}

/// The leg's events are read on while a resume waits for room for its answer: the socket that makes that room by writing may itself be
/// waiting to hand over the phones' next frames. With the leg's queue full and more frames behind the resume than the event queue
/// holds, those frames are still taken; once the queue holds messages only the socket's writes take out, the answer still goes out.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_waiting_for_room_leaves_the_legs_events_flowing() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    relay.leave(&device, "p1");
    let challenge = relay.open(&device, "p2", CRED).await;

    let link = runtime.inner.cfg.link.clone();
    let mut held = Vec::new();
    while let Some(permit) = link.try_reserve() {
        held.push(permit);
    }
    let resume = resume_message(phone.resume_key().unwrap(), &session, challenge.challenge());
    relay.send(&device, json!({ "type": "frame", "clientId": "p2", "data": resume.to_string() }));
    for _ in 0..OUT_QUEUE + 16 {
        relay.send(&device, json!({ "type": "frame", "clientId": "nobody", "data": "{}" }));
    }
    relay.send(&device, json!({ "type": "client-open", "clientId": "q1", "browserClientId": OTHER_CRED }));
    let read_on = async {
        while runtime.inner.state().table.generation_of("q1").is_none() {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    assert!(mixdog_rt::time::timeout(Duration::from_secs(5), read_on).await.is_ok(), "the frames behind the waiting resume were read");

    for permit in held {
        permit.send(Outgoing::Text(json!({ "type": "ping" }).to_string()));
    }
    let answer = mixdog_rt::time::timeout(Duration::from_secs(5), relay.to_client("p2")).await.expect("the answer went out").expect("not a close");
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert!(verify_resumed(phone.resume_key().unwrap(), &session, challenge.challenge(), &answer), "the PC proved the session: {answer}");
    assert_eq!(carried(&runtime, "p2").map(|(key, ..)| key).as_deref(), Some("p1"), "the new leg carries the kept session");
    runtime.close().await;
}

/// The leg's events are read on while a handshake's answer waits for room, as a resume's are; once there is room, the answer goes out
/// first, the session's record 1, and the phone's frames after it reach the core.
#[tokio::test(flavor = "multi_thread")]
async fn a_handshake_answer_waiting_for_room_leaves_the_legs_events_flowing() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let (to_core, mut core) = mpsc::unbounded_channel();
    let runtime = runtime_over(dir.path(), relay.port, Arc::new(Quiet), crate::DEVICE_KEYS, Arc::new(RecordingCore(to_core))).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let challenge = relay.open(&device, "p1", CRED).await;
    let (hello, mut channel) = create_client_handshake(&pairing, &challenge, ClientHandshakeOptions::default()).unwrap();

    let link = runtime.inner.cfg.link.clone();
    let mut held = Vec::new();
    while let Some(permit) = link.try_reserve() {
        held.push(permit);
    }
    relay.send(&device, json!({ "type": "frame", "clientId": "p1", "data": hello.to_string() }));
    for _ in 0..OUT_QUEUE + 16 {
        relay.send(&device, json!({ "type": "frame", "clientId": "nobody", "data": "{}" }));
    }
    relay.send(&device, json!({ "type": "client-open", "clientId": "q1", "browserClientId": OTHER_CRED }));
    let read_on = async {
        while runtime.inner.state().table.generation_of("q1").is_none() {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    assert!(mixdog_rt::time::timeout(Duration::from_secs(5), read_on).await.is_ok(), "the frames behind the waiting answer were read");

    for permit in held {
        permit.send(Outgoing::Text(json!({ "type": "ping" }).to_string()));
    }
    let answer = mixdog_rt::time::timeout(Duration::from_secs(5), relay.to_client("p1")).await.expect("the answer went out").expect("not a close");
    let ready: Value = serde_json::from_slice(&channel.open(Wire::Text(&answer)).unwrap()).unwrap();
    assert_eq!(ready["type"], "e2ee-ready");
    channel.confirm_handshake(&ready).unwrap();
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let Sealed::Text(sealed) = channel.seal(request.as_bytes(), false).unwrap() else { panic!("a text carrier") };
    relay.send(&device, json!({ "type": "frame", "clientId": "p1", "data": sealed }));
    let reached = mixdog_rt::time::timeout(Duration::from_secs(5), core.recv()).await.expect("the phone's frame reached the core");
    assert_eq!(reached, Some(Frame::Text(request.to_owned())), "byte for byte");
    runtime.close().await;
}

/// The leg's events are read on while the phone's notice of a refused oversize frame waits for room in the leg's queue; once there
/// is room, the notice reaches the phone.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_notice_waiting_for_room_leaves_the_legs_events_flowing() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let mut channel = relay.pair(&device, &pairing, "p1", CRED).await;

    let link = runtime.inner.cfg.link.clone();
    let mut held = Vec::new();
    while let Some(permit) = link.try_reserve() {
        held.push(permit);
    }
    relay.send(&device, json!({ "type": "frame-too-large", "clientId": "p1", "bytes": 70_000_000, "limit": 67_108_864 }));
    for _ in 0..OUT_QUEUE + 16 {
        relay.send(&device, json!({ "type": "frame", "clientId": "nobody", "data": "{}" }));
    }
    relay.send(&device, json!({ "type": "client-open", "clientId": "q1", "browserClientId": OTHER_CRED }));
    let read_on = async {
        while runtime.inner.state().table.generation_of("q1").is_none() {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    assert!(mixdog_rt::time::timeout(Duration::from_secs(5), read_on).await.is_ok(), "the frames behind the waiting notice were read");

    for permit in held {
        permit.send(Outgoing::Text(json!({ "type": "ping" }).to_string()));
    }
    let notice = mixdog_rt::time::timeout(Duration::from_secs(5), relay.to_client("p1")).await.expect("the notice went out").expect("not a close");
    let notice: Value = serde_json::from_slice(&channel.open(Wire::Text(&notice)).unwrap()).unwrap();
    assert_eq!(notice["event"], "relayPayloadRejected");
    runtime.close().await;
}

/// Runs a move of a session between relay legs on a thread of its own and waits until it is held between its table step and the
/// rest; sending on the returned channel lets it go on.
async fn held_move(runtime: &RemoteRuntime, step: impl FnOnce(RemoteRuntime) + Send + 'static) -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let (entered, held) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    *lock(&runtime.inner.moving) = Some(Box::new(move || {
        let _ = entered.send(());
        let _ = released.recv();
    }));
    let mut running = on_thread(runtime, step);
    tokio::select! {
        entered = held => entered.expect("the move reached its step"),
        _ = &mut running => panic!("the move ended without reaching its step"),
    }
    (release, running)
}

/// Runs `step` on a thread of its own.
fn on_thread(runtime: &RemoteRuntime, step: impl FnOnce(RemoteRuntime) + Send + 'static) -> tokio::task::JoinHandle<()> {
    let runtime = runtime.clone();
    tokio::task::spawn_blocking(move || step(runtime))
}

/// A resume of the session the old leg carried, on the new leg `leg`: room for its answer taken, then weighed on a thread of its own.
fn resume_from(runtime: &RemoteRuntime, leg: &'static str, resume: &Value) -> impl FnOnce(RemoteRuntime) + Send + 'static {
    let opened = runtime.inner.state().table.generation_of(leg).expect("the leg's pending open");
    let room = runtime.inner.cfg.link.try_reserve().expect("room for the answer");
    let payload = Payload::Text(resume.to_string());
    move |runtime: RemoteRuntime| runtime.resume_on(leg, leg, opened, &payload, room)
}

/// The old leg's close and a resume of its session on a new leg, the resume run while the close is held between its table step and
/// telling the session: after the resume's answer the session is carried by the new leg in the table and attached in its
/// coordinator alike, and its stay is not ended under it.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_legs_close_racing_a_resume_leaves_the_session_attached_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    // The phone is on its next leg before the relay told the PC its first one ended.
    let challenge = relay.open(&device, "p2", CRED).await;
    let resume = resume_message(phone.resume_key().unwrap(), &session, challenge.challenge());

    let (release, closing) = held_move(&runtime, |runtime| runtime.leg_ended("p1")).await;
    let resuming = on_thread(&runtime, resume_from(&runtime, "p2", &resume));
    // Time for a resume that does not wait for the held move to complete inside it.
    mixdog_rt::time::sleep(Duration::from_millis(200)).await;
    release.send(()).unwrap();
    closing.await.unwrap();
    resuming.await.unwrap();

    let answer: Value = serde_json::from_str(&relay.to_client("p2").await.expect("an answer, not a close")).unwrap();
    assert!(verify_resumed(phone.resume_key().unwrap(), &session, challenge.challenge(), &answer), "the PC proved the session: {answer}");
    let (key, generation, resumed) = carried(&runtime, "p2").expect("the new leg carries the session");
    assert_eq!(key, "p1");
    assert!(!resumed.relay_parked() && !resumed.is_closed(), "its coordinator is attached, as the table says");
    let state = runtime.inner.state();
    assert_eq!(state.table.relay_of("p1", generation).as_deref(), Some("p2"), "not kept: its stay's end closes nothing");
    assert_eq!(state.table.key_of("p1"), None, "the old leg reaches nothing");
    drop(state);
    runtime.close().await;
}

/// A resume held between its table step and telling the session while the new leg's close comes: the close waits for it, keeps the
/// session in the table and its coordinator alike, and the stay it starts ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_legs_close_racing_its_resume_keeps_the_session_and_its_stay_ends() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    relay.leave(&device, "p1");
    let challenge = relay.open(&device, "p2", CRED).await;
    assert_eq!(runtime.inner.state().table.key_of("p1"), None, "the ended leg reaches nothing");
    let resume = resume_message(phone.resume_key().unwrap(), &session, challenge.challenge());
    let step = resume_from(&runtime, "p2", &resume);
    runtime.inner.state().resume_window = Duration::from_millis(300);

    let (release, resuming) = held_move(&runtime, step).await;
    // Read as the close lets go of the move lock, before its stay's end is armed: read any later, the stay may be over.
    let (left, kept) = tokio::sync::oneshot::channel();
    let ended = runtime.clone();
    *lock(&runtime.inner.after_move) = Some(Box::new(move || {
        let state = ended.inner.state();
        let generation = state.table.generation_of("p1").expect("kept");
        let session = state.table.transport("p1", generation).expect("its transport session");
        let (leg, parked) = (state.table.relay_of("p1", generation), session.relay_parked());
        let _ = left.send((generation, leg, parked, session));
    }));
    let closing = on_thread(&runtime, |runtime| runtime.leg_ended("p2"));
    // Time for a close that does not wait for the held move to complete inside it.
    mixdog_rt::time::sleep(Duration::from_millis(200)).await;
    release.send(()).unwrap();
    resuming.await.unwrap();
    closing.await.unwrap();

    let (generation, leg, parked, session) = kept.await.expect("the close kept the session");
    assert_eq!(leg, None, "kept without a leg");
    assert!(parked, "its coordinator is kept without a leg, as the table says");
    let gone = async {
        while runtime.inner.state().table.generation_of("p1") == Some(generation) {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(30), gone).await.expect("the stay ended");
    assert!(session.is_closed());
    runtime.close().await;
}

/// The number of tasks alive on this test's runtime.
fn alive_tasks() -> usize {
    tokio::runtime::Handle::current().metrics().num_alive_tasks()
}

/// While the leg's queue is full, a relay that keeps sending a phone's resume and naming its refused replies makes no more pending
/// work than one wait of each per open: once there is room, one answer and one notice go out.
#[tokio::test(flavor = "multi_thread")]
async fn a_relay_that_keeps_sending_while_the_queue_is_full_makes_bounded_work() {
    const FLOOD: usize = 64;
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let mut channel = relay.pair(&device, &pairing, "p1", CRED).await;
    let leg = relay.open(&device, "x1", CRED).await;
    // Well formed, naming no kept session: refused.
    let wrong = resume_message(&crate::e2ee::ResumeKey::new([7; 32]), leg.challenge(), leg.challenge());

    let link = runtime.inner.cfg.link.clone();
    let mut held = Vec::new();
    while let Some(permit) = link.try_reserve() {
        held.push(permit);
    }
    let before = alive_tasks();
    for _ in 0..FLOOD {
        relay.send(&device, json!({ "type": "frame", "clientId": "x1", "data": wrong.to_string() }));
        relay.send(&device, json!({ "type": "frame-too-large", "clientId": "p1", "bytes": 70_000_000, "limit": 67_108_864 }));
    }
    relay.send(&device, json!({ "type": "client-open", "clientId": "q1", "browserClientId": OTHER_CRED }));
    let read_on = async {
        while runtime.inner.state().table.generation_of("q1").is_none() {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    assert!(mixdog_rt::time::timeout(Duration::from_secs(5), read_on).await.is_ok(), "every frame was read");
    let grown = alive_tasks().saturating_sub(before);
    assert!(grown < FLOOD / 4, "{grown} tasks for {FLOOD} resumes and {FLOOD} notices");

    for permit in held {
        permit.send(Outgoing::Text(json!({ "type": "ping" }).to_string()));
    }
    let answer: Value = serde_json::from_str(&relay.to_client("x1").await.expect("an answer, not a close")).unwrap();
    assert_eq!(answer["type"], RESUME_REFUSED_TYPE);
    let notice = relay.to_client("p1").await.expect("the notice, not a close");
    let notice: Value = serde_json::from_slice(&channel.open(Wire::Text(&notice)).unwrap()).unwrap();
    assert_eq!(notice["event"], "relayPayloadRejected");
    runtime.close().await;
}

/// The relay opening again an id a resume involved reaches only its new open: the resumed leg's id opened again takes a full
/// handshake of its own and the session it carried ends; the kept session's own id opened again ends that session, and the leg it
/// was resumed on is closed and reaches nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_id_opened_again_after_a_resume_reaches_only_its_new_open() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();

    for (first, next, credential, reopened) in [("p1", "p2", CRED, "p2"), ("q1", "q2", OTHER_CRED, "q1")] {
        let (phone, session) = relay.pair_transport(&device, &pairing, first, credential, true).await;
        bridged(&runtime, first).await;
        relay.leave(&device, first);
        let challenge = relay.open(&device, next, credential).await;
        let answer = relay.ask(&device, next, &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
        assert_eq!(answer["type"], "e2ee-resumed");
        let (.., resumed) = carried(&runtime, next).expect("resumed");

        let hello = relay.hello(&device, &pairing, reopened, credential, ClientHandshakeOptions::default());
        mixdog_rt::time::timeout(Duration::from_secs(5), hello).await.expect("the new open answered its own hello").expect("taken");
        assert!(resumed.is_closed(), "{reopened}: the session the id reached ended");
        let state = runtime.inner.state();
        if reopened == next {
            assert!(!state.table.contains(first), "the session the leg carried is gone");
        }
        assert_eq!(state.table.key_of(reopened).as_deref(), Some(reopened), "the id reaches its new open");
        if reopened == first {
            assert_eq!(state.table.key_of(next), None, "the leg it was resumed on reaches nothing");
            drop(state);
            assert_eq!(relay.to_client(next).await, Err(REPLACED_CLOSE.to_owned()), "and is closed");
        }
    }
    runtime.close().await;
}

/// `len` base64 characters no compression shrinks, the same for one `seed`.
fn incompressible(len: usize, seed: u64) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            char::from(ALPHABET[(state >> 58) as usize])
        })
        .collect()
}

/// A kept session whose core connection ends while its phone is away (the core restarting, or closing a consumer past its budget)
/// is closed at that moment, though the close the phone would read waits behind a reply it has not taken: its transport session
/// and what it holds are released before its stay's end, and the phone's resume is refused, so it reconnects in full.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_session_whose_core_connection_ends_is_closed_at_once_and_resumes_nothing() {
    let endings: [Option<UpEvent>; 2] = [None, Some(UpEvent::Closed { code: 1008, reason: "slow consumer".into() })];
    for ending in endings {
        let dir = tempfile::tempdir().unwrap();
        let mut relay = Relay::start(true).await;
        let (dialed, mut connections) = mpsc::unbounded_channel();
        let runtime = runtime_over(dir.path(), relay.port, Arc::new(Quiet), crate::DEVICE_KEYS, Arc::new(ScriptedCore(dialed))).await;
        let device = relay.leg().await;
        let pairing = runtime.inner.live().unwrap().identity.pairing();
        let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
        bridged(&runtime, "p1").await;
        let core = mixdog_rt::time::timeout(Duration::from_secs(5), connections.recv()).await.expect("the phone was bridged").unwrap();
        relay.leave(&device, "p1");
        // Ordered behind the leave: the session is kept once the challenge arrives.
        let challenge = relay.open(&device, "p2", CRED).await;
        let (generation, kept) = {
            let state = runtime.inner.state();
            let generation = state.table.generation_of("p1").expect("kept");
            (generation, state.table.transport("p1", generation).expect("its transport session"))
        };
        assert!(kept.relay_parked());

        // Replies the away phone does not take, then the connection's end behind them. Together they fit the bridge's room: a stalled
        // connection is closed for that alone (the next test), not for its end.
        let replies: Vec<String> =
            (1..=2).map(|id| format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"data":"{}"}}}}"#, incompressible(3 << 20, id))).collect();
        assert!(replies.iter().map(String::len).sum::<usize>() < crate::bridge::TO_PHONE_BYTES as usize);
        for reply in replies {
            core.send(UpEvent::Frame(Frame::Text(reply))).unwrap();
        }
        match ending {
            Some(close) => core.send(close).unwrap(),
            None => drop(core),
        }
        let released = async {
            while runtime.inner.state().table.generation_of("p1") == Some(generation) {
                mixdog_rt::time::sleep(Duration::from_millis(10)).await;
            }
        };
        mixdog_rt::time::timeout(Duration::from_secs(30), released).await.expect("the kept session was closed with its core connection");
        assert!(kept.is_closed(), "its transport session ended");
        assert!(!runtime.inner.bridge.is_current("p1", generation), "its bridge is gone");

        let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
        assert_eq!(answer["type"], RESUME_REFUSED_TYPE, "a session without its core resumes nothing: {answer}");
        assert!(relay.arrived(|_, frame| frame["type"] == "close-client" && frame["clientId"] == "p1").is_empty(), "its ended leg is not addressed");
        runtime.close().await;
    }
}

/// A kept session's bridge reads on whatever the core sends, so the core never waits on the away phone: two 6 MiB replies are read
/// and held by the kept session (each counted from the moment it was read), the connection still counts as live, and the session stays
/// kept. Once the connection ends (its own end signal, or, for a socket without one, its close read) the session is closed at that
/// moment and the phone's resume is refused with nothing more read.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_session_reads_its_core_connection_on_until_it_ends() {
    for signalled in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut relay = Relay::start(true).await;
        let (dialed, mut connections) = mpsc::unbounded_channel();
        let read = Arc::new(AtomicUsize::new(0));
        let core = Arc::new(EndingCore { dialed, signalled, read: read.clone(), waiting: 0 });
        let runtime = runtime_over(dir.path(), relay.port, Arc::new(Quiet), crate::DEVICE_KEYS, core).await;
        let device = relay.leg().await;
        let pairing = runtime.inner.live().unwrap().identity.pairing();
        let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
        bridged(&runtime, "p1").await;
        let (core, end) = mixdog_rt::time::timeout(Duration::from_secs(5), connections.recv()).await.expect("the phone was bridged").unwrap();
        relay.leave(&device, "p1");
        let challenge = relay.open(&device, "p2", CRED).await;
        let (generation, kept) = {
            let state = runtime.inner.state();
            let generation = state.table.generation_of("p1").expect("kept");
            (generation, state.table.transport("p1", generation).expect("its transport session"))
        };
        assert!(kept.relay_parked());
        let released = || runtime.inner.state().table.generation_of("p1") != Some(generation);
        let held = held_for(&runtime, "p1", generation, &kept);

        for id in 1..=2 {
            core.send(UpEvent::Frame(Frame::Text(format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"data":"{}"}}}}"#, incompressible(6 << 20, id))))).unwrap();
        }
        let read_on = async {
            while read.load(Ordering::SeqCst) < 2 || runtime.inner.bridge.queued_bytes("p1", generation) > 0 {
                mixdog_rt::time::sleep(Duration::from_millis(5)).await;
            }
        };
        mixdog_rt::time::timeout(Duration::from_secs(10), read_on).await.expect("signalled={signalled}: both replies were read");
        assert!(held_for(&runtime, "p1", generation, &kept) > held, "signalled={signalled}: the kept session holds them");
        assert!(!released() && runtime.inner.bridge.core_live("p1", generation), "signalled={signalled}: still kept, its connection live");

        if signalled {
            end.cancel();
        } else {
            core.send(UpEvent::Closed { code: 1008, reason: "slow consumer".into() }).unwrap();
        }
        let gone = async {
            while !released() {
                mixdog_rt::time::sleep(Duration::from_millis(10)).await;
            }
        };
        mixdog_rt::time::timeout(Duration::from_secs(5), gone).await.expect("the kept session was released once its core connection ended");
        assert!(kept.is_closed(), "signalled={signalled}: its transport session ended");
        assert!(!runtime.inner.bridge.is_current("p1", generation), "signalled={signalled}: its bridge is gone");
        let unread = read.load(Ordering::SeqCst);

        let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
        assert_eq!(answer["type"], RESUME_REFUSED_TYPE, "signalled={signalled}: resumes nothing: {answer}");
        assert_eq!(read.load(Ordering::SeqCst), unread, "signalled={signalled}: nothing more was read");
        runtime.close().await;
    }
}

/// What a kept session, its bridge and its core hold for the phone.
fn held_for(runtime: &RemoteRuntime, key: &str, generation: u64, session: &crate::transport::session::TransportSession) -> u64 {
    session.held_bytes() as u64 + runtime.inner.bridge.held_bytes(key, generation)
}

/// The shared budget is weighed at each frame's hand-over to a kept session, not only when the session is kept, with each frame
/// counted once: one that brings the kept sessions exactly to the budget is admitted (the bridge's count of it and the session's are
/// one, never both), and the next one, past it, closes the session in its hand-over step; the phone's resume is refused. The budget
/// is set in the frames' own lengths, as they are counted at hand-over, so it holds whatever packing makes of them later.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_session_that_grows_past_the_shared_budget_is_closed_when_the_frame_lands() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let (dialed, mut connections) = mpsc::unbounded_channel();
    let read = Arc::new(AtomicUsize::new(0));
    let core = Arc::new(EndingCore { dialed, signalled: true, read: read.clone(), waiting: 0 });
    let runtime = runtime_over(dir.path(), relay.port, Arc::new(Quiet), crate::DEVICE_KEYS, core).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session_id) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    let (core, _end) = mixdog_rt::time::timeout(Duration::from_secs(5), connections.recv()).await.expect("the phone was bridged").unwrap();
    let (_, generation, session) = carried(&runtime, "p1").expect("a transport session");

    relay.leave(&device, "p1");
    let challenge = relay.open(&device, "p2", CRED).await;
    assert!(runtime.inner.state().table.kept("p1", generation) && session.relay_parked(), "kept");
    let held = held_for(&runtime, "p1", generation, &session);
    let approval = r#"{"jsonrpc":"2.0","id":"approval-1","method":"approval/request","params":{"threadId":"t1","tool":"shell"}}"#;
    runtime.inner.state().parked_budget = held + approval.len() as u64;

    core.send(UpEvent::Frame(Frame::Text(approval.to_owned()))).unwrap();
    // Counted by the bridge once read, then by the session alone once handed over.
    let admitted = async {
        while held_for(&runtime, "p1", generation, &session) == held || runtime.inner.bridge.queued_bytes("p1", generation) > 0 {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(10), admitted).await.expect("the approval request was handed over");
    assert_eq!(read.load(Ordering::SeqCst), 1);
    assert!(runtime.inner.state().table.kept("p1", generation), "exactly at the budget it stays kept");

    let reply = format!(r#"{{"jsonrpc":"2.0","id":1,"result":{{"data":"{}"}}}}"#, incompressible(64 << 10, 1));
    core.send(UpEvent::Frame(Frame::Text(reply))).unwrap();
    let gone = async {
        while runtime.inner.state().table.contains("p1") {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(10), gone).await.expect("closed once the reply took it past the budget");
    assert!(session.is_closed(), "its transport session ended");
    let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session_id, challenge.challenge())).await;
    assert_eq!(answer["type"], RESUME_REFUSED_TYPE, "{answer}");
    runtime.close().await;
}

/// What the core holds back for the away phone counts toward the shared budget: with one byte waiting there, the frame that a session
/// was admitted with above, exactly at the budget, closes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_session_is_weighed_with_what_its_core_holds_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let (dialed, mut connections) = mpsc::unbounded_channel();
    let core = Arc::new(EndingCore { dialed, signalled: true, read: Arc::default(), waiting: 1 });
    let runtime = runtime_over(dir.path(), relay.port, Arc::new(Quiet), crate::DEVICE_KEYS, core).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    let (core, _end) = mixdog_rt::time::timeout(Duration::from_secs(5), connections.recv()).await.expect("the phone was bridged").unwrap();
    let (_, generation, session) = carried(&runtime, "p1").expect("a transport session");
    relay.leave(&device, "p1");
    relay.open(&device, "p2", CRED).await;
    assert!(runtime.inner.state().table.kept("p1", generation) && session.relay_parked(), "kept");

    let approval = r#"{"jsonrpc":"2.0","id":"approval-1","method":"approval/request","params":{"threadId":"t1","tool":"shell"}}"#;
    runtime.inner.state().parked_budget = (session.held_bytes() + approval.len()) as u64;
    core.send(UpEvent::Frame(Frame::Text(approval.to_owned()))).unwrap();
    let gone = async {
        while runtime.inner.state().table.contains("p1") {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(10), gone).await.expect("closed: the core holds the byte that is too many");
    assert!(session.is_closed(), "its transport session ended");
    runtime.close().await;
}

/// The step that keeps a session closes the kept sessions past their shared budget, the newest included when nothing older makes
/// room: such a session is released at once and its phone's resume is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_kept_past_the_shared_budget_is_closed_and_resumes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    runtime.inner.state().parked_budget = 1;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session_id) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    let (_, _, session) = carried(&runtime, "p1").expect("a transport session");
    assert!(session.held_bytes() > 1, "its unacknowledged e2ee-ready is held");
    relay.leave(&device, "p1");
    let challenge = relay.open(&device, "p2", CRED).await;
    assert!(!runtime.inner.state().table.contains("p1"), "closed in the step that kept it");
    assert!(session.is_closed(), "its transport session ended");
    let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session_id, challenge.challenge())).await;
    assert_eq!(answer["type"], RESUME_REFUSED_TYPE, "{answer}");
    runtime.close().await;
}

/// A core whose dials complete only once `open` is set, as a server core slow to answer over its SSH tunnel; each then connects as
/// [`IdleCore`]'s.
struct GatedCore(tokio::sync::watch::Receiver<bool>);

#[async_trait]
impl Dialer for GatedCore {
    async fn dial(&self, _: &str) -> Result<Box<dyn Upstream>, DialError> {
        let mut open = self.0.clone();
        let _ = open.wait_for(|open| *open).await;
        Ok(Box::new(Idle))
    }
}

/// A session whose core dial has not completed has no core connection: its resume on another leg is refused and its leg's end does
/// not keep it. Once the dial completed the same steps keep it and take it up.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_core_dial_is_pending_is_neither_resumed_nor_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let (open, gate) = tokio::sync::watch::channel(false);
    let runtime = runtime_over(dir.path(), relay.port, Arc::new(Quiet), crate::DEVICE_KEYS, Arc::new(GatedCore(gate))).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();

    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    let attached = async {
        while !carried(&runtime, "p1").is_some_and(|(key, generation, _)| runtime.inner.bridge.is_current(&key, generation)) {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(5), attached).await.expect("the handshake was taken and its dial started");
    let challenge = relay.open(&device, "p2", CRED).await;
    let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
    assert_eq!(answer["type"], RESUME_REFUSED_TYPE, "no core connection yet, nothing to take up: {answer}");
    relay.leave(&device, "p1");
    // Ordered behind the leave.
    let _ = relay.open(&device, "m1", OTHER_CRED).await;
    assert!(!runtime.inner.state().table.contains("p1"), "its leg's end closed it: no core connection to keep it for");

    open.send_replace(true);
    let (phone, session) = relay.pair_transport(&device, &pairing, "q1", CRED, true).await;
    bridged(&runtime, "q1").await;
    relay.leave(&device, "q1");
    let challenge = relay.open(&device, "q2", CRED).await;
    let answer = relay.ask(&device, "q2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
    assert_eq!(answer["type"], "e2ee-resumed", "once dialed it is kept and taken up: {answer}");
    runtime.close().await;
}

/// A reply larger than the relay takes is not written to the leg: its phone alone is told, with the sizes the relay would have named,
/// and its channel goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_past_the_relays_frame_limit_is_answered_by_a_refusal_the_phone_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let mut phone = relay.pair(&device, &pairing, "p1", CRED).await;
    let generation = runtime.inner.state().table.generation_of("p1").expect("the phone's open");
    let sink = RuntimeSink { inner: runtime.inner.clone() };
    let reply = |data: String| ToPhone::Frame { peer_id: "p1".into(), generation, frame: Frame::Text(json!({ "id": 1, "result": data }).to_string()) };

    sink.deliver(reply(incompressible(1_100_000, 1))).await;
    let told: Value = serde_json::from_slice(&phone.open(Wire::Text(&relay.to_client("p1").await.unwrap())).unwrap()).unwrap();
    assert_eq!((told["event"].as_str(), told["payload"]["limit"].as_u64()), (Some("relayPayloadRejected"), Some(1_048_576)), "not the oversize frame");
    assert!(told["payload"]["bytes"].as_u64().is_some_and(|bytes| bytes > 1_100_000), "{told}");

    sink.deliver(reply("small".into())).await;
    let next: Value = serde_json::from_slice(&phone.open(Wire::Text(&relay.to_client("p1").await.unwrap())).unwrap()).unwrap();
    assert_eq!(next["result"], "small");
    runtime.close().await;
}

/// On a transport session whose stream has no room (its phone acknowledges nothing), a relay that keeps naming the phone's refused
/// replies leaves one notice outstanding in the session, however many it names: the next is told only once that one is in the stream.
#[tokio::test(flavor = "multi_thread")]
async fn refusal_notices_on_a_full_transport_stream_stay_one_at_a_time() {
    const FLOOD: usize = 16;
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    runtime.inner.state().handshake_timeout = Duration::from_secs(600);
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let _ = relay.pair_transport(&device, &pairing, "p1", CRED, false).await;
    // Ordered behind the hello: its session is attached once this challenge arrives.
    let marker = relay.open(&device, "x1", CRED).await;
    let (_, generation, session) = carried(&runtime, "p1").expect("a transport session");
    let filler = format!(r#"{{"method":"fill","params":{{"data":"{}"}}}}"#, incompressible(256 << 10, 1));
    while session.backlog().1 {
        session.send(&filler, false).await.expect("in the stream");
    }
    assert_eq!(session.backlog(), (0, false), "the window is full and nothing waits");

    // Each refusal is followed by a round trip on another leg, so it was read and its notice handed over before the next.
    let wrong = resume_message(&crate::e2ee::ResumeKey::new([7; 32]), marker.challenge(), marker.challenge());
    for _ in 0..FLOOD {
        relay.send(&device, json!({ "type": "frame-too-large", "clientId": "p1", "bytes": 70_000_000, "limit": 67_108_864 }));
        assert_eq!(relay.ask(&device, "x1", &wrong).await["type"], RESUME_REFUSED_TYPE);
    }
    let queued = async {
        while session.backlog().0 == 0 {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(5), queued).await.expect("a notice waits for the stream");
    assert_eq!(session.backlog().0, 1, "one notice outstanding for {FLOOD} refusals");
    assert!(runtime.inner.state().table.waiting("p1", generation, Wait::Notice), "and its wait holds the next back");
    runtime.close().await;
}

/// A leg's end keeps the session in the table in one step and tells the session (`relay_detached`) in the next. A terminal delta the
/// bridge hands over between the two is admitted as kept, on the table's word that also weighed the budget: with the send window
/// full it waits in the session's queue, never settled as dropped, so the phone that resumes is sent it.
#[tokio::test(flavor = "multi_thread")]
async fn a_frame_handed_over_between_the_keep_and_the_sessions_detach_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let _ = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    let (key, generation, session) = carried(&runtime, "p1").expect("a transport session");
    let filler = format!(r#"{{"method":"fill","params":{{"data":"{}"}}}}"#, incompressible(256 << 10, 1));
    while session.backlog().1 {
        session.send(&filler, false).await.expect("in the stream");
    }
    assert_eq!(session.backlog(), (0, false), "the window is full and nothing waits");

    let until = mixdog_rt::time::Instant::now() + Duration::from_secs(600);
    assert!(runtime.inner.state().table.park(&key, generation, until, true).is_some(), "kept in the table");
    assert!(!session.relay_parked(), "the session has not heard it yet");
    let delta = format!(r#"{{"method":"process/outputDelta","feed":{{"id":"{TERMINAL_LANE_FEED}","epoch":"e1","seq":1}},"params":{{"data":"ls"}}}}"#);
    assert!(terminal_lane_output(delta.as_bytes()), "terminal output, which a full window drops on a leg");
    let sink = RuntimeSink { inner: runtime.inner.clone() };
    let _settling = sink.hand_over(ToPhone::Frame { peer_id: key.clone(), generation, frame: Frame::Text(delta) }).await;
    // The preceding 256 KiB filler ran on the async packer task; wait for it to finish draining `delta` into the coordinator queue.
    let queued = async {
        while session.backlog().0 == 0 {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(5), queued).await.expect("admitted as kept, it waits in the queue");
    assert_eq!(session.backlog().0, 1, "admitted as kept, it waits in the queue");
    assert!(!session.relay_parked(), "still admitted before the session heard of the keep");

    session.relay_detached();
    assert_eq!(session.backlog().0, 1, "and still waits once the session is kept");
    runtime.close().await;
}

/// Two tabs of one phone share a credential. The first tab's session is kept, and its resume is weighed once the second tab's leg
/// end (which keeps the second's session and gives up the first's) has let go of the move lock: the first's session was given up in
/// that leg end's own step, so the resume is refused; it is never answered as resumed and then closed by that leg end.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_weighed_after_a_sibling_tab_is_kept_is_never_closed_by_that_keep() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "a1", CRED, true).await;
    bridged(&runtime, "a1").await;
    let _ = relay.pair_transport(&device, &pairing, "b1", CRED, true).await;
    bridged(&runtime, "b1").await;
    relay.leave(&device, "a1");
    let challenge = relay.open(&device, "a2", CRED).await;
    let kept = {
        let state = runtime.inner.state();
        let generation = state.table.generation_of("a1").expect("the first tab's session is kept");
        state.table.transport("a1", generation).expect("its transport session")
    };
    assert!(kept.relay_parked());

    let resume = resume_from(&runtime, "a2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge()));
    let hooked = runtime.clone();
    *lock(&runtime.inner.after_move) = Some(Box::new(move || resume(hooked)));
    relay.leave(&device, "b1");
    let answer: Value = serde_json::from_str(&relay.to_client("a2").await.expect("an answer, not a close")).unwrap();
    assert_eq!(answer["type"], RESUME_REFUSED_TYPE, "the first tab's session was given up before the resume: {answer}");
    assert!(kept.is_closed(), "its transport session ended");
    let state = runtime.inner.state();
    assert!(!state.table.contains("a1"), "it is gone");
    let second = state.table.generation_of("b1").expect("the second tab's session");
    assert!(state.table.kept("b1", second), "is the one kept");
    drop(state);
    runtime.close().await;
}

/// A resume that replaces a leg the session is still attached on (the relay had not yet told the PC it ended), then that leg's close,
/// both sequentially and with the close arriving while the resume is held between its table step and telling the session: the old
/// leg is closed by the PC, its close reaches nothing, and the session stays on the new leg in the table and its coordinator alike.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_that_replaces_an_attached_leg_outlives_that_legs_close() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();

    for (old, new, credential, held) in [("p1", "p2", CRED, false), ("q1", "q2", OTHER_CRED, true)] {
        let (phone, session) = relay.pair_transport(&device, &pairing, old, credential, true).await;
        bridged(&runtime, old).await;
        let challenge = relay.open(&device, new, credential).await;
        let attached = carried(&runtime, old).expect("still on its first leg").2;
        assert!(!attached.relay_parked());
        let resume = resume_message(phone.resume_key().unwrap(), &session, challenge.challenge());
        if held {
            let (release, resuming) = held_move(&runtime, resume_from(&runtime, new, &resume)).await;
            let closing = on_thread(&runtime, move |runtime| runtime.leg_ended(old));
            mixdog_rt::time::sleep(Duration::from_millis(200)).await;
            release.send(()).unwrap();
            resuming.await.unwrap();
            closing.await.unwrap();
            let answer: Value = serde_json::from_str(&relay.to_client(new).await.expect("an answer, not a close")).unwrap();
            assert_eq!(answer["type"], "e2ee-resumed");
        } else {
            assert_eq!(relay.ask(&device, new, &resume).await["type"], "e2ee-resumed");
            relay.leave(&device, old);
            // Ordered behind the leave.
            let _ = relay.open(&device, &format!("{old}-later"), credential).await;
        }
        assert_eq!(relay.to_client(old).await, Err("resumed on another connection".to_owned()), "{old}: the PC closed the replaced leg");
        let (key, generation, resumed) = carried(&runtime, new).expect("the new leg carries the session");
        assert_eq!(key, old);
        assert!(Arc::ptr_eq(&resumed, &attached) && !resumed.relay_parked() && !resumed.is_closed(), "{old}: attached in its coordinator too");
        let state = runtime.inner.state();
        assert_eq!(state.table.relay_of(old, generation).as_deref(), Some(new), "{old}: not kept");
        assert_eq!(state.table.key_of(old), None, "{old}: the replaced leg reaches nothing");
    }
    runtime.close().await;
}

/// A kept session's window is kept at the proof, not only by the close armed for its end: a proof that arrives once the stay ended
/// takes nothing up, even while that close has not run yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_proven_after_its_window_is_refused_before_the_session_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    relay.leave(&device, "p1");
    let challenge = relay.open(&device, "p2", CRED).await;
    // Its stay ends now; the close armed for the ten-minute window is minutes away.
    {
        let mut state = runtime.inner.state();
        let generation = state.table.generation_of("p1").expect("kept");
        assert!(state.table.park("p1", generation, mixdog_rt::time::Instant::now(), true).is_some());
    }

    let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
    assert_eq!(answer["type"], RESUME_REFUSED_TYPE, "a stay that ended resumes nothing: {answer}");
    assert!(carried(&runtime, "p2").is_none(), "the new leg carries nothing");
    runtime.close().await;
}

/// What an unpair tells the desktop app, with the connections the registry still had attached under the credential at that moment:
/// those are what the composition ends the device's grants, leases and transfers by.
#[derive(Default)]
struct Unpairs {
    registry: std::sync::OnceLock<Arc<DeviceRegistry>>,
    seen: Mutex<Vec<(String, Vec<u64>)>>,
}

impl RemoteEvents for Unpairs {
    fn controller_key_delivered(&self, _: &str) {}
    fn owed_access_changed(&self) {}
    fn status(&self, _: Value) {}
    fn device_unpaired(&self, credential_id: &str) {
        let attached = self.registry.get().map(|registry| registry.connections_of(credential_id)).unwrap_or_default();
        lock(&self.seen).push((credential_id.to_owned(), attached));
    }
}

/// An unpair ends a kept session at once, with no leg to tell: its transport session ends, and the device's cleanup is told while the
/// kept session's core connection is still attached under the credential, so that connection's transfers and the device's grants
/// and leases end with it; the connection is detached after. A full handshake of the same phone gives up the session it kept.
#[tokio::test(flavor = "multi_thread")]
async fn an_unpair_or_a_new_handshake_ends_a_kept_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let events = Arc::new(Unpairs::default());
    let runtime = runtime_with(dir.path(), relay.port, events.clone()).await;
    let registry = runtime.registry();
    let _ = events.registry.set(registry.clone());
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();

    let _ = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    relay.leave(&device, "p1");
    let _ = relay.pair_transport(&device, &pairing, "p2", CRED, true).await;
    bridged(&runtime, "p2").await;
    // Ordered behind the hello on the same leg: the open's challenge arrives once the hello was taken.
    let _ = relay.open(&device, "p3", OTHER_CRED).await;
    assert!(!runtime.inner.state().table.contains("p1"), "the phone's full handshake gave up the session it kept");

    relay.leave(&device, "p2");
    let _ = relay.open(&device, "p4", OTHER_CRED).await;
    let (generation, session) = {
        let state = runtime.inner.state();
        let generation = state.table.generation_of("p2").expect("kept");
        (generation, state.table.transport("p2", generation).expect("its transport session"))
    };
    assert!(session.relay_parked(), "kept without a leg");
    // The core connection the kept session's phone holds (the bridge's dial names it so).
    const CONNECTION: u64 = 77;
    registry.connect_relay_in(CONNECTION, "p2", generation);
    assert_eq!(registry.connections_of(CRED), [CONNECTION], "the kept session's connection is attached under its credential");

    let _ = runtime.revoke_client(CRED).await;
    assert!(!runtime.inner.state().table.contains("p2"), "the unpair ended the kept session");
    assert!(session.is_closed(), "its transport session ended");
    assert_eq!(
        *lock(&events.seen),
        [(CRED.to_owned(), vec![CONNECTION])],
        "the cleanup was told once, with the kept session's connection still attached: its grants, leases and transfers end"
    );
    assert!(!registry.peer_attached(CONNECTION), "the kept session's connection is detached");
    assert!(registry.connections_of(CRED).is_empty(), "nothing of the credential stays attached");
    assert!(relay.arrived(|_, frame| frame["type"] == "close-client" && frame["clientId"] == "p2").is_empty(), "its ended leg is not addressed");
    runtime.close().await;
}

/// Past its window a kept session is closed, and its phone's resume is refused: the leg's challenge still takes a full hello, today's
/// reconnect.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_kept_past_its_window_is_closed_and_the_phone_reconnects_in_full() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await.with_resume_window(Duration::from_millis(50));
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, session) = relay.pair_transport(&device, &pairing, "p1", CRED, true).await;
    bridged(&runtime, "p1").await;
    relay.leave(&device, "p1");
    let challenge = relay.open(&device, "p2", CRED).await;
    let gone = async {
        while runtime.inner.state().table.contains("p1") {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(30), gone).await.expect("the kept session outlived its window");

    let answer = relay.ask(&device, "p2", &resume_message(phone.resume_key().unwrap(), &session, challenge.challenge())).await;
    assert_eq!(answer["type"], RESUME_REFUSED_TYPE);
    let (hello, mut channel) = create_client_handshake(&pairing, &challenge, ClientHandshakeOptions::default()).unwrap();
    relay.send(&device, json!({ "type": "frame", "clientId": "p2", "data": hello.to_string() }));
    let ready: Value = serde_json::from_slice(&channel.open(Wire::Text(&relay.to_client("p2").await.unwrap())).unwrap()).unwrap();
    assert_eq!(ready["type"], "e2ee-ready", "the refused leg completed a full handshake");
    runtime.close().await;
}

/// A phone that does not keep its session (an older version) is closed at its leg's end, as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_without_resume_is_closed_when_its_leg_ends() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let _ = relay.pair_transport(&device, &pairing, "p1", CRED, false).await;
    let _ = relay.open(&device, "p2", OTHER_CRED).await;
    assert!(runtime.inner.state().table.established("p1"), "the transport session runs");
    relay.leave(&device, "p1");
    let _ = relay.open(&device, "p3", OTHER_CRED).await;
    assert!(!runtime.inner.state().table.contains("p1"), "closed at its leg's end");
    runtime.close().await;
}

/// A hello made with the phone's device key `key`: it presents the key and signs the handshake with it.
fn keyed(key: &SecretKey) -> ClientHandshakeOptions {
    ClientHandshakeOptions { device_key: Some(key.clone()), ..Default::default() }
}

/// How the PC takes the phone the relay names `credential`.
async fn device_check(runtime: &RemoteRuntime, credential: &str) -> DeviceCheck {
    lock(&runtime.inner.roster().await.unwrap()).device_check(credential)
}

/// A phone's pairing claim `claim_id` for the credential `client_id`, its approval to be sealed to `pair`.
fn claim_for(claim_id: &str, client_id: &str, pair: &ClaimKeyPair) -> Value {
    json!({
        "type": "client-claim", "claimId": claim_id, "clientId": client_id, "name": "Pixel 9",
        "publicKey": pair.public_key, "expiresAt": now_ms() + 60_000,
    })
}

/// The approval of `claim_id` the PC sent, as the phone holding `pair` opens it.
async fn approval_of(relay: &mut Relay, claim_id: &str, pair: &ClaimKeyPair) -> OpenedApproval {
    let (_, frame) = relay.frame(|_, frame| frame["type"] == "claim-approve" && frame["claimId"] == claim_id).await;
    let sealed: crate::e2ee::SealedBox = serde_json::from_value(frame["sealed"].clone()).unwrap();
    open_sealed_approval(&sealed, pair).expect("sealed to the claimant")
}

/// A hello signed with `key` that presents the approval secret `secret`.
fn confirming(key: &SecretKey, secret: &str) -> ClientHandshakeOptions {
    ClientHandshakeOptions { device_key: Some(key.clone()), hello_fields: vec![("deviceApproval".into(), json!(secret))], ..Default::default() }
}

/// What this proves holds only once a device paired before device keys has bound its key: its first hello signed with a device
/// key binds that key to its credential before the session is used, and from then on the relay naming the credential is not
/// enough. Another paired phone (it holds the same pairing secret) that the relay names as the bound device is refused, without a
/// key and with its own, and leaves the device's session alone; the device itself connects again. Before that first signed hello
/// the credential is open: see [`a_device_paired_before_device_keys_can_be_taken_first_and_the_pc_records_it`]. A paired phone that
/// has bound no key (an older page) still connects on the pairing secret alone, as before.
#[tokio::test(flavor = "multi_thread")]
async fn once_bound_a_device_key_is_the_only_one_its_credential_takes() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, other_phone) = (SecretKey::generate(), SecretKey::generate());
    assert_eq!(device_check(&runtime, CRED).await, DeviceCheck::Unbound, "paired before device keys");

    relay.hello(&device, &pairing, "p1", CRED, keyed(&phone)).await.expect("the device's first signed hello");
    assert!(matches!(device_check(&runtime, CRED).await, DeviceCheck::Bound(_)), "its key is bound");

    let unkeyed = relay.hello(&device, &pairing, "x1", CRED, ClientHandshakeOptions::default()).await;
    assert_eq!(unkeyed.err().as_deref(), Some(DEVICE_KEY_REQUIRED), "another paired phone on the pairing secret alone");
    let foreign = relay.hello(&device, &pairing, "x2", CRED, keyed(&other_phone)).await;
    assert_eq!(foreign.err().as_deref(), Some(DEVICE_KEY_TAKEN), "another paired phone with a key of its own");
    assert!(runtime.inner.state().table.established("p1"), "the device's session was not touched");
    relay.hello(&device, &pairing, "p2", CRED, keyed(&phone)).await.expect("the device itself, with its key");

    for id in ["o1", "o2"] {
        relay.hello(&device, &pairing, id, OTHER_CRED, ClientHandshakeOptions::default()).await.expect("an older page connects as before");
    }
    assert_eq!(device_check(&runtime, OTHER_CRED).await, DeviceCheck::Unbound, "nothing was bound for it");
    runtime.close().await;
}

/// Once bound, a device is taken only with its key, whatever the relay does and across a restart of the PC: not a hello without it
/// (an older page), not a signed hello the relay stripped the key from (its proof covers the members, so it no longer verifies),
/// not one whose signature the relay altered, and not one whose challenge lost its `deviceKey` offer in transit (closed with the
/// reason that has the phone say the offer was withheld). The device's own signed hello still is.
#[tokio::test(flavor = "multi_thread")]
async fn a_bound_device_cannot_be_taken_back_to_the_pairing_secret() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let first = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = first.inner.live().unwrap().identity.pairing();
    let phone = SecretKey::generate();
    relay.hello(&device, &pairing, "p1", CRED, keyed(&phone)).await.expect("bound");
    first.close().await;

    let restarted = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    assert!(matches!(device_check(&restarted, CRED).await, DeviceCheck::Bound(_)), "the binding outlived the PC's restart");

    let unkeyed = relay.hello(&device, &pairing, "x1", CRED, ClientHandshakeOptions::default()).await;
    assert_eq!(unkeyed.err().as_deref(), Some(DEVICE_KEY_REQUIRED), "an older page");

    let challenge = relay.open(&device, "x2", CRED).await;
    let (mut stripped, _) = create_client_handshake(&pairing, &challenge, keyed(&phone)).unwrap();
    for member in ["devicePublicKey", "deviceSignature"] {
        stripped.as_object_mut().unwrap().shift_remove(member);
    }
    relay.send(&device, json!({ "type": "frame", "clientId": "x2", "data": stripped.to_string() }));
    assert_eq!(relay.to_client("x2").await, Err(AUTH_FAILED.to_owned()), "the key stripped from the hello");

    let challenge = relay.open(&device, "x3", CRED).await;
    let (mut altered, _) = create_client_handshake(&pairing, &challenge, keyed(&phone)).unwrap();
    let signature = altered["deviceSignature"].as_str().unwrap().to_owned();
    let flipped = if signature.starts_with('A') { "B" } else { "A" };
    altered["deviceSignature"] = json!(format!("{flipped}{}", &signature[1..]));
    relay.send(&device, json!({ "type": "frame", "clientId": "x3", "data": altered.to_string() }));
    assert_eq!(relay.to_client("x3").await, Err(AUTH_FAILED.to_owned()), "an altered signature");

    relay.send(&device, json!({ "type": "client-open", "clientId": "x4", "browserClientId": CRED }));
    let mut offered: Value = serde_json::from_str(&relay.to_client("x4").await.unwrap()).unwrap();
    assert_eq!(offered["deviceKey"], 1, "the PC offers device keys");
    offered.as_object_mut().unwrap().shift_remove("deviceKey");
    let options = ClientHandshakeOptions { transport: true, device_key: Some(phone.clone()), ..Default::default() };
    let (hello, _) = create_client_handshake(&pairing, &Challenge::parse(offered).unwrap(), options).unwrap();
    assert!(hello.get("devicePublicKey").is_none(), "no offer seen, no key presented");
    relay.send(&device, json!({ "type": "frame", "clientId": "x4", "data": hello.to_string() }));
    assert_eq!(relay.to_client("x4").await, Err(DEVICE_KEY_REQUIRED.to_owned()), "the offer stripped from the challenge");

    relay.hello(&device, &pairing, "p2", CRED, keyed(&phone)).await.expect("the device itself");
    restarted.close().await;
}

/// An unpair makes the device's key useless for good: once the relay confirmed the unpair (nothing of it is queued any more), any
/// phone the relay names as the device is refused at the open, more than once. (Before the relay confirms, see
/// [`an_unpaired_device_is_closed_now_and_refused_at_a_later_open_whatever_the_relay_did`].) The other paired device is untouched:
/// its session stays, and it connects again with its own key.
#[tokio::test(flavor = "multi_thread")]
async fn an_unpair_ends_that_devices_key_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, other_phone) = (SecretKey::generate(), SecretKey::generate());
    relay.hello(&device, &pairing, "p1", CRED, keyed(&phone)).await.expect("the device binds its key");
    relay.hello(&device, &pairing, "q1", OTHER_CRED, keyed(&other_phone)).await.expect("the other device binds its key");

    runtime.revoke_client(CRED).await.unwrap();
    assert_eq!(device_check(&runtime, CRED).await, DeviceCheck::Unpaired);
    assert!(lock(&runtime.inner.roster().await.unwrap()).pending().is_empty(), "the relay confirmed the unpair: nothing of it is queued");
    for id in ["p2", "p3"] {
        relay.send(&device, json!({ "type": "client-open", "clientId": id, "browserClientId": CRED }));
        assert_eq!(relay.to_client(id).await, Err(UNPAIRED_CLOSE.to_owned()), "refused at the open");
    }

    assert!(runtime.inner.state().table.established("q1"), "the other device's session stays");
    relay.hello(&device, &pairing, "q2", OTHER_CRED, keyed(&other_phone)).await.expect("the other device connects again");
    runtime.close().await;
}

/// A phone the relay names as a bound device but that cannot sign as it takes nothing of the device's: its kept session stays kept
/// for the device to resume. The device's first signed hello ends the sessions of its credential made on the pairing secret alone
/// (what another paired phone could have opened as it until then).
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_that_cannot_sign_as_the_device_takes_nothing_of_its_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let phone = SecretKey::generate();
    let transport =
        |key: &SecretKey| ClientHandshakeOptions { transport: true, binary_records: true, resume: true, device_key: Some(key.clone()), ..Default::default() };

    let _unsigned = relay.pair(&device, &pairing, "s1", CRED).await;
    let challenge = relay.open(&device, "p1", CRED).await;
    let session = challenge.challenge().to_owned();
    let (hello, kept) = create_client_handshake(&pairing, &challenge, transport(&phone)).unwrap();
    relay.send(&device, json!({ "type": "frame", "clientId": "p1", "data": hello.to_string() }));
    assert_eq!(relay.to_client("s1").await, Err(DEVICE_KEY_BOUND.to_owned()), "the pairing-secret session of its credential ended");
    bridged(&runtime, "p1").await;
    relay.leave(&device, "p1");

    let unkeyed = relay.hello(&device, &pairing, "x1", CRED, ClientHandshakeOptions::default()).await;
    assert_eq!(unkeyed.err().as_deref(), Some(DEVICE_KEY_REQUIRED));
    let challenge = relay.open(&device, "x2", CRED).await;
    let (foreign, _) = create_client_handshake(&pairing, &challenge, transport(&SecretKey::generate())).unwrap();
    relay.send(&device, json!({ "type": "frame", "clientId": "x2", "data": foreign.to_string() }));
    assert_eq!(relay.to_client("x2").await, Err(DEVICE_KEY_TAKEN.to_owned()));
    assert!(runtime.inner.state().table.contains("p1"), "the device's session is still kept");

    let leg = relay.open(&device, "p2", CRED).await;
    let answer = relay.ask(&device, "p2", &resume_message(kept.resume_key().unwrap(), &session, leg.challenge())).await;
    assert!(verify_resumed(kept.resume_key().unwrap(), &session, leg.challenge(), &answer), "the device took its session up: {answer}");
    runtime.close().await;
}

/// 1.5.5 on this PC's files: its own roster code as it shipped ([`crate::identity::roster_1_5_5`]), run while no runtime is open.
/// What an upgrade starts from, and what a rollback to that version does to the roster file.
mod v1_5_5 {
    use std::sync::{Arc, Mutex};

    use mixdog_rt::{CancellationToken, InLane, LaneToken};

    use crate::identity::roster_1_5_5::{ClientInfo, Roster};

    fn on_lane<R: Send + 'static>(job: impl FnOnce(&InLane<mixdog_rt::DurabilityIo>) -> R + Send + 'static) -> R {
        let out = Arc::new(Mutex::new(None));
        let slot = out.clone();
        mixdog_rt::testing::tokens()
            .durability_io
            .submit(&CancellationToken::new(), move |lane| {
                *slot.lock().unwrap() = Some(job(lane));
            })
            .unwrap();
        out.lock().unwrap().take().unwrap()
    }

    fn row(id: &str) -> ClientInfo {
        ClientInfo {
            id: id.to_owned(),
            name: "Pixel 9".into(),
            platform: "Android".into(),
            browser: "Chrome".into(),
            created_at: 1_760_000_000_000,
            last_seen_at: 1_765_000_000_000,
            online: false,
            pending_removal: false,
        }
    }

    /// The file 1.5.5 leaves: its relay `listed` these devices, and these phones delivered their controller keys.
    pub fn write(dir: &std::path::Path, listed: &[&str], controller_keys: &[(&str, String)]) {
        relist(dir, listed);
        let (dir, keys) = (dir.to_owned(), controller_keys.iter().map(|(id, key)| ((*id).to_owned(), key.clone())).collect::<Vec<_>>());
        on_lane(move |lane| {
            let mut roster = Roster::load(lane, &dir).unwrap();
            for (id, key) in keys {
                roster.set_controller_key(lane, &id, &key).unwrap();
            }
        });
    }

    /// 1.5.5 taking in its relay's listing of `listed` (its `remember`, which writes the file only when the list changed). The file
    /// as it is then.
    #[allow(clippy::disallowed_methods, reason = "Test-only read of what that version left.")]
    pub fn relist(dir: &std::path::Path, listed: &[&str]) -> serde_json::Value {
        let (path, rows) = (dir.to_owned(), listed.iter().map(|id| row(id)).collect::<Vec<_>>());
        on_lane(move |lane| Roster::load(lane, &path).unwrap().remember(lane, &rows).unwrap());
        serde_json::from_slice(&std::fs::read(dir.join("clients.json")).unwrap()).unwrap()
    }

    /// 1.5.5 taking in the rows `rows` (a roster file's `clients`) as its listing: the roster file it writes then.
    #[allow(clippy::disallowed_methods, reason = "Test-only read of what that version wrote.")]
    pub fn remember(dir: &std::path::Path, rows: serde_json::Value) -> Vec<u8> {
        let (path, rows): (_, Vec<ClientInfo>) = (dir.to_owned(), serde_json::from_value(rows).unwrap());
        on_lane(move |lane| Roster::load(lane, &path).unwrap().remember(lane, &rows).unwrap());
        std::fs::read(dir.join("clients.json")).unwrap()
    }

    /// 1.5.5 unpairing `id`, its relay confirming it (`queue_revoke`, then `applied`).
    pub fn unpair(dir: &std::path::Path, id: &str) {
        let (path, id) = (dir.to_owned(), id.to_owned());
        on_lane(move |lane| {
            let mut roster = Roster::load(lane, &path).unwrap();
            roster.queue_revoke(lane, &id).unwrap();
            let revocation = roster.revocation(&id).unwrap();
            roster.applied(lane, &id, revocation).unwrap();
        });
    }
}

/// The device book the runtime keeps beside its roster.
#[allow(clippy::disallowed_methods, reason = "Test-only read of what the runtime wrote.")]
fn book_file(dir: &std::path::Path) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join("devices.json")).unwrap()).unwrap()
}

/// The file the runtime keeps its roster in.
#[allow(clippy::disallowed_methods, reason = "Test-only read of what the runtime wrote.")]
fn roster_file(dir: &std::path::Path) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join("clients.json")).unwrap()).unwrap()
}

/// The bytes of a file the runtime wrote.
#[allow(clippy::disallowed_methods, reason = "Test-only read of what the runtime wrote.")]
fn file_bytes(path: &std::path::Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

/// Puts a directory where the runtime writes the file `name` in `dir`, so that its writes of it fail; the file it held is kept
/// aside for [`unblock`].
#[allow(clippy::disallowed_methods, reason = "Test-only fault: the runtime's writes of the file fail.")]
fn block(dir: &std::path::Path, name: &str) {
    let path = dir.join(name);
    if path.exists() {
        std::fs::rename(&path, dir.join(format!("{name}.aside"))).unwrap();
    }
    std::fs::create_dir(&path).unwrap();
}

/// Ends [`block`]: the file is back as it was.
#[allow(clippy::disallowed_methods, reason = "Test-only fault, undone.")]
fn unblock(dir: &std::path::Path, name: &str) {
    let path = dir.join(name);
    std::fs::remove_dir(&path).unwrap();
    let aside = dir.join(format!("{name}.aside"));
    if aside.exists() {
        std::fs::rename(aside, &path).unwrap();
    }
}

const KEYED_CRED: &str = "c0ffeec0ffeec0ffeec0ffeec0ffee00";
const STRANGER: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

/// After an upgrade from 1.5.5 every phone it paired connects on its first attempt, the phones already on the relay included
/// (re-announced as the PC's leg opens, before any listing is in): one its roster lists, one that only delivered a controller key
/// (the relay does not list it, so the roster's controller key alone pairs it), and one its roster missed (paired after its last
/// listing). The last waits for the listing its own open asks for (the listing the leg's opening asked for is never answered here).
/// That listing is the one time this PC takes the relay's word that a credential is paired, which is what lets the missed phone in,
/// and what would let in anything else the relay chose to list then; each device it takes in is logged, and no later listing adds
/// one.
#[tokio::test(flavor = "multi_thread")]
async fn every_phone_paired_on_1_5_5_connects_after_the_upgrade_and_only_the_first_listing_is_believed() {
    let dir = tempfile::tempdir().unwrap();
    v1_5_5::write(dir.path(), &[CRED], &[(KEYED_CRED, generate_claim_key_pair().public_key)]);
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    relay.hold_listings(1);
    let events = Arc::new(Logged::default());
    let runtime = keyed_runtime_with(dir.path(), relay.port, events.clone()).await;
    let device = relay.leg().await;
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let phone = SecretKey::generate();

    relay.hello(&device, &pairing, "a1", CRED, keyed(&phone)).await.expect("a listed phone with a device key");
    relay.hello(&device, &pairing, "c1", KEYED_CRED, ClientHandshakeOptions::default()).await.expect("a controller-key phone, older page");
    relay.hello(&device, &pairing, "b1", OTHER_CRED, ClientHandshakeOptions::default()).await.expect("a phone the roster missed");

    assert!(matches!(device_check(&runtime, CRED).await, DeviceCheck::Bound(_)));
    assert_eq!(device_check(&runtime, OTHER_CRED).await, DeviceCheck::Unbound);
    assert_eq!(device_check(&runtime, KEYED_CRED).await, DeviceCheck::Unbound);
    let book = book_file(dir.path());
    assert_eq!(book["listed"], true, "the first listing is taken in and written");
    assert_eq!(book["keys"][CRED]["key"], json!(public_of(&phone)), "the device key bound on the first attempt is written");
    let lines = events.lines();
    assert!(lines.iter().any(|line| line.contains(&short_id(OTHER_CRED)) && line.contains("first listing")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains(&short_id(CRED)) && line.contains("secured")), "{lines:?}");

    relay.lists(STRANGER);
    runtime.list_clients().await.unwrap();
    assert_eq!(device_check(&runtime, STRANGER).await, DeviceCheck::Unpaired, "a later listing adds nothing");
    relay.send(&device, json!({ "type": "client-open", "clientId": "s1", "browserClientId": STRANGER }));
    assert_eq!(relay.to_client("s1").await, Err(UNPAIRED_CLOSE.to_owned()));
    runtime.close().await;
}

/// A phone the 1.5.5 roster missed is turned away only while the relay answers no listing at all, and not as unpaired: once the
/// control timeout ends the wait it is closed with a reason the phone redials on, and its next attempt, which asks again, gets in.
/// A phone the roster lists connects meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_missing_from_the_1_5_5_roster_waits_only_while_the_relay_withholds_its_listing() {
    let dir = tempfile::tempdir().unwrap();
    v1_5_5::write(dir.path(), &[CRED], &[]);
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    relay.hold_listings(2);
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();

    relay.send(&device, json!({ "type": "client-open", "clientId": "b1", "browserClientId": OTHER_CRED }));
    relay.pair(&device, &pairing, "a1", CRED).await;
    assert_eq!(relay.to_client("b1").await, Err(NOT_LISTED_YET.to_owned()), "turned away, not unpaired");
    assert_eq!(device_check(&runtime, OTHER_CRED).await, DeviceCheck::NotListedYet);

    relay.pair(&device, &pairing, "b2", OTHER_CRED).await;
    assert_eq!(device_check(&runtime, OTHER_CRED).await, DeviceCheck::Unbound);
    runtime.close().await;
}

/// A rollback to 1.5.5 leaves the device book alone: that version neither reads nor writes `devices.json`, and drops the mark this
/// version puts in the roster when it rewrites it. Back on this version a bound device stays bound (a phone with the pairing
/// secret alone is still refused as it), and a device 1.5.5 paired meanwhile is taken in as one paired before device keys.
#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_to_1_5_5_keeps_every_binding_and_takes_in_what_it_paired() {
    let dir = tempfile::tempdir().unwrap();
    v1_5_5::write(dir.path(), &[CRED, OTHER_CRED], &[]);
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    let upgraded = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = upgraded.inner.live().unwrap().identity.pairing();
    let phone = SecretKey::generate();
    relay.hello(&device, &pairing, "p1", CRED, keyed(&phone)).await.expect("bound");
    upgraded.close().await;
    let book = file_bytes(&dir.path().join("devices.json"));
    assert_eq!(roster_file(dir.path())["deviceBook"], true);

    let rolled_back = v1_5_5::relist(dir.path(), &[CRED, OTHER_CRED, KEYED_CRED]);
    assert!(rolled_back.get("deviceBook").is_none(), "1.5.5 writes the roster without the mark");
    assert_eq!(file_bytes(&dir.path().join("devices.json")), book, "and never touches the book");

    let again = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    assert!(matches!(device_check(&again, CRED).await, DeviceCheck::Bound(_)), "the binding outlived the rollback");
    let unkeyed = relay.hello(&device, &pairing, "x1", CRED, ClientHandshakeOptions::default()).await;
    assert_eq!(unkeyed.err().as_deref(), Some(DEVICE_KEY_REQUIRED), "no window reopened for it");
    relay.hello(&device, &pairing, "p2", CRED, keyed(&phone)).await.expect("the device itself");
    assert_eq!(device_check(&again, KEYED_CRED).await, DeviceCheck::Unbound, "paired while rolled back");
    relay.pair(&device, &pairing, "k1", KEYED_CRED).await;
    again.close().await;
}

/// A credential this PC unpaired never comes back through the relay's word: not through a listing that still names it (the relay
/// confirmed the unpair, then lists it anyway), and not through a rollback to 1.5.5 whose roster names it again. The other device
/// is untouched.
#[tokio::test(flavor = "multi_thread")]
async fn an_unpaired_credential_never_comes_back_through_a_listing_or_a_rollback() {
    let dir = tempfile::tempdir().unwrap();
    v1_5_5::write(dir.path(), &[CRED, OTHER_CRED], &[]);
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    let first = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = first.inner.live().unwrap().identity.pairing();
    first.revoke_client(CRED).await.unwrap();
    assert!(lock(&first.inner.roster().await.unwrap()).pending().is_empty(), "the relay confirmed the unpair");
    first.list_clients().await.unwrap();
    assert_eq!(device_check(&first, CRED).await, DeviceCheck::Unpaired, "a listing that still names it");
    relay.send(&device, json!({ "type": "client-open", "clientId": "x1", "browserClientId": CRED }));
    assert_eq!(relay.to_client("x1").await, Err(UNPAIRED_CLOSE.to_owned()));
    first.close().await;

    v1_5_5::relist(dir.path(), &[CRED, OTHER_CRED]);
    let again = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    assert_eq!(device_check(&again, CRED).await, DeviceCheck::Unpaired, "a 1.5.5 roster that names it again");
    relay.send(&device, json!({ "type": "client-open", "clientId": "x2", "browserClientId": CRED }));
    assert_eq!(relay.to_client("x2").await, Err(UNPAIRED_CLOSE.to_owned()));
    relay.pair(&device, &pairing, "o1", OTHER_CRED).await;
    again.close().await;
}

/// A credential approved on this version takes only the key whose id it is, and becomes a paired device only when that key's hello
/// presents the approval secret sealed to the claimant. The claim names the id of the phone's device key; the approval names that id
/// and carries the secret. Another paired phone (it holds the pairing secret) that the relay names as it is refused with its own key
/// (even with the secret), recorded and logged, and refused without a key; a hello signed with the phone's key but without the
/// secret, or with another, confirms nothing; the phone itself then connects and binds its key. A claim for an id that is no device
/// key's is refused without a prompt.
#[tokio::test(flavor = "multi_thread")]
async fn an_impostor_cannot_bind_a_credential_approved_on_this_version() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let events = Arc::new(Logged::default());
    let runtime = keyed_runtime_with(dir.path(), relay.port, events.clone()).await;
    let device = relay.leg().await;
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, impostor) = (SecretKey::generate(), SecretKey::generate());
    let approved = id_of(&phone);
    let claimant = generate_claim_key_pair();

    relay.send(&device, claim_for("claim-legacy", STRANGER, &claimant));
    relay.frame(|_, frame| frame["type"] == "claim-deny" && frame["claimId"] == "claim-legacy").await;
    relay.send(&device, claim_for("claim-1", &approved, &claimant));
    runtime.list_clients().await.unwrap();
    assert_eq!(runtime.section_value().claims.len(), 1, "only the device key's id is asked about");
    assert!(runtime.resolve_claim("claim-1", true).await.unwrap());
    let opened = approval_of(&mut relay, "claim-1", &claimant).await;
    assert_eq!(opened.client_id.as_deref(), Some(approved.as_str()), "the approval names the id the phone claimed");
    let secret = opened.approval.expect("the approval carries its secret");
    assert!(matches!(device_check(&runtime, &approved).await, DeviceCheck::Approved(_)), "approved, not paired yet");

    let foreign = relay.hello(&device, &pairing, "x1", &approved, confirming(&impostor, &secret)).await;
    assert_eq!(foreign.err().as_deref(), Some(DEVICE_KEY_TAKEN), "the impostor's own key binds nothing, the secret or not");
    let unkeyed = relay.hello(&device, &pairing, "x2", &approved, ClientHandshakeOptions::default()).await;
    assert_eq!(unkeyed.err().as_deref(), Some(DEVICE_KEY_REQUIRED), "nor does the pairing secret alone");
    let unconfirmed = relay.hello(&device, &pairing, "x3", &approved, keyed(&phone)).await;
    assert_eq!(unconfirmed.err().as_deref(), Some(AUTH_FAILED), "the key without the approval's secret confirms nothing");
    let (other_secret, _) = crate::e2ee::approval_secret();
    let guessed = relay.hello(&device, &pairing, "x4", &approved, confirming(&phone, &other_secret)).await;
    assert_eq!(guessed.err().as_deref(), Some(AUTH_FAILED), "nor does another secret");
    assert!(matches!(device_check(&runtime, &approved).await, DeviceCheck::Approved(_)));

    relay.hello(&device, &pairing, "p1", &approved, confirming(&phone, &secret)).await.expect("the phone itself");
    assert_eq!(device_check(&runtime, &approved).await, DeviceCheck::Bound(public_of(&phone)));
    relay.hello(&device, &pairing, "p2", &approved, keyed(&phone)).await.expect("once bound, its key alone");
    runtime.list_clients().await.unwrap();
    let section = runtime.section_value();
    let row = section.clients.iter().find(|row| row["id"] == json!(approved)).expect("listed");
    assert_eq!(row["deviceKey"]["state"], "secured");
    assert!(row["deviceKey"]["refusedAt"].is_number(), "the refused key is shown: {row}");
    let lines = events.lines();
    assert!(lines.iter().any(|line| line.contains(&short_id(STRANGER)) && line.contains("refused unasked")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains(&short_id(&approved)) && line.contains(&short_id(&id_of(&impostor)))), "{lines:?}");
    runtime.close().await;
}

/// A relay that puts another device's id in a phone's claim gets nothing for that device from the approval the user gives the
/// phone: the approval names that id (the real phone refuses it: `shared/remote-e2ee.ts`), and its secret is sealed to the real
/// phone alone, so the device the id belongs to, unpaired here but still holding the pairing secret and its key, stays refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_claim_whose_id_the_relay_changed_approves_nothing_for_that_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let former = SecretKey::generate();
    let former_id = id_of(&former);

    // A device paired here, then unpaired (the relay confirmed it); it kept the pairing secret and its key.
    let its_claim = generate_claim_key_pair();
    relay.send(&device, claim_for("claim-0", &former_id, &its_claim));
    runtime.list_clients().await.unwrap();
    runtime.resolve_claim("claim-0", true).await.unwrap();
    let secret = approval_of(&mut relay, "claim-0", &its_claim).await.approval.unwrap();
    relay.hello(&device, &pairing, "f1", &former_id, confirming(&former, &secret)).await.expect("paired");
    runtime.revoke_client(&former_id).await.unwrap();
    assert_eq!(device_check(&runtime, &former_id).await, DeviceCheck::Unpaired);

    // A new phone claims; the relay puts the former device's id in its claim, and the user approves the phone.
    let claimant = generate_claim_key_pair();
    relay.send(&device, claim_for("claim-1", &former_id, &claimant));
    runtime.list_clients().await.unwrap();
    assert!(runtime.resolve_claim("claim-1", true).await.unwrap());
    let opened = approval_of(&mut relay, "claim-1", &claimant).await;
    assert_eq!(opened.client_id.as_deref(), Some(former_id.as_str()), "the approval names the id the relay put in, which the phone refuses");

    // The former device, its own key and the pairing secret in hand, without the secret sealed to the phone.
    let refused = relay.hello(&device, &pairing, "f2", &former_id, keyed(&former)).await;
    assert_eq!(refused.err().as_deref(), Some(AUTH_FAILED), "the approval is not the former device's");
    let (guess, _) = crate::e2ee::approval_secret();
    let refused = relay.hello(&device, &pairing, "f3", &former_id, confirming(&former, &guess)).await;
    assert_eq!(refused.err().as_deref(), Some(AUTH_FAILED));
    assert!(matches!(device_check(&runtime, &former_id).await, DeviceCheck::Approved(_)), "approved, never paired");
    runtime.close().await;
}

/// An approval is sent only once it is in the device book: one that cannot be written is not sent, the claim is denied, the window
/// is told it failed, and the credential is not approved.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_that_cannot_be_written_is_denied_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    let approved = id_of(&SecretKey::generate());
    relay.send(&device, claim_for("claim-1", &approved, &generate_claim_key_pair()));
    runtime.list_clients().await.unwrap();

    block(dir.path(), "devices.json");
    let resolved = runtime.resolve_claim("claim-1", true).await;
    unblock(dir.path(), "devices.json");
    assert!(resolved.is_err(), "the window is told the approval failed");
    let (_, answer) = relay.frame(|_, frame| matches!(frame["type"].as_str(), Some("claim-approve" | "claim-deny")) && frame["claimId"] == "claim-1").await;
    assert_eq!(answer["type"], "claim-deny", "no approval left");
    assert_eq!(device_check(&runtime, &approved).await, DeviceCheck::Unpaired, "nothing was approved");
    runtime.close().await;
}

/// The paired-device list is the device book's: a device that is paired here but that the relay leaves out of its listing is still
/// shown, in the state section and in the listing answered to the window, so the relay cannot hide a device that has access.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_the_relay_leaves_out_of_its_listing_is_still_shown() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::listing(true, &[OTHER_CRED]).await;
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    relay.hello(&device, &pairing, "p1", CRED, keyed(&SecretKey::generate())).await.expect("a paired device");
    let listed = runtime.list_clients().await.unwrap();
    assert!(listed.iter().any(|row| row["id"] == json!(CRED)), "{listed:?}");
    let section = runtime.section_value();
    assert!(section.clients.iter().any(|row| row["id"] == json!(CRED) && row["deviceKey"]["state"] == "secured"), "{:?}", section.clients);
    assert!(section.info["relay"]["clients"].as_array().unwrap().iter().any(|row| row["id"] == json!(CRED)));
    runtime.close().await;
}

/// The window a device paired before device keys has, shown as it is: until its own first signed hello, another paired phone the
/// relay names as it binds a key of its own first, and is then taken as it. The PC cannot tell which was the device; it logs the
/// binding, and when the real device then signs with its own key it is refused with the reason that tells it another device took
/// its place, and that refusal is logged and shown beside the device, for the user to remove it and pair it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_paired_before_device_keys_can_be_taken_first_and_the_pc_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    let events = Arc::new(Logged::default());
    let runtime = keyed_runtime_with(dir.path(), relay.port, events.clone()).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let (phone, impostor) = (SecretKey::generate(), SecretKey::generate());

    relay.hello(&device, &pairing, "x1", CRED, keyed(&impostor)).await.expect("the impostor binds first: the window");
    let refused = relay.hello(&device, &pairing, "p1", CRED, keyed(&phone)).await;
    assert_eq!(refused.err().as_deref(), Some(DEVICE_KEY_TAKEN), "the real device is told another device took its place");

    runtime.list_clients().await.unwrap();
    let section = runtime.section_value();
    let row = section.clients.iter().find(|row| row["id"] == json!(CRED)).expect("listed");
    assert_eq!(row["deviceKey"]["state"], "secured");
    assert!(row["deviceKey"]["securedAt"].is_number() && row["deviceKey"]["refusedAt"].is_number(), "{row}");
    let other = section.clients.iter().find(|row| row["id"] == json!(OTHER_CRED)).expect("listed");
    assert_eq!(other["deviceKey"]["state"], "open", "not connected since: still open");
    let lines = events.lines();
    assert!(lines.iter().any(|line| line.contains(&short_id(CRED)) && line.contains("secured")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains(&short_id(CRED)) && line.contains(&short_id(&id_of(&phone)))), "{lines:?}");

    runtime.revoke_client(CRED).await.unwrap();
    relay.send(&device, json!({ "type": "client-open", "clientId": "x2", "browserClientId": CRED }));
    assert_eq!(relay.to_client("x2").await, Err(UNPAIRED_CLOSE.to_owned()), "removing the device ends the impostor");
    runtime.close().await;
}

/// What this proves is narrow: a relay that strips the device members from a hello the phone already signed, in either hello form,
/// gets a hello that no longer verifies (its proof covers them), and nothing is bound, refused or recorded on it; the device's next
/// hello binds its key. It is not the attack on a device paired before device keys: there the relay removes the offer from the
/// challenge before the phone answers, and the phone's keyless hello is taken (see
/// [`a_device_the_relay_keeps_off_its_key_is_shown_refused_once_another_device_binds_it`], and the page's own refusal once it has
/// seen the offer, `apps/mobile/src/relay-session.test.ts`).
#[tokio::test(flavor = "multi_thread")]
async fn a_signed_hello_whose_device_members_are_stripped_fails_and_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let phone = SecretKey::generate();
    for (id, transport) in [("x1", false), ("x2", true)] {
        let challenge = relay.open(&device, id, CRED).await;
        let options = ClientHandshakeOptions { transport, binary_records: transport, device_key: Some(phone.clone()), ..Default::default() };
        let (mut stripped, _) = create_client_handshake(&pairing, &challenge, options).unwrap();
        for member in ["devicePublicKey", "deviceSignature"] {
            stripped.as_object_mut().unwrap().shift_remove(member);
        }
        relay.send(&device, json!({ "type": "frame", "clientId": id, "data": stripped.to_string() }));
        assert_eq!(relay.to_client(id).await, Err(AUTH_FAILED.to_owned()), "stripped from a hello with transport {transport}");
        assert_eq!(device_check(&runtime, CRED).await, DeviceCheck::Unbound);
    }
    runtime.list_clients().await.unwrap();
    let row = runtime.section_value().clients.into_iter().find(|row| row["id"] == json!(CRED)).expect("listed");
    assert!(row["deviceKey"].get("refusedAt").is_none(), "no refusal recorded: {row}");
    relay.hello(&device, &pairing, "p1", CRED, keyed(&phone)).await.expect("the device's own hello");
    assert_eq!(device_check(&runtime, CRED).await, DeviceCheck::Bound(public_of(&phone)));
    runtime.close().await;
}

/// A relay that removes the device-key offer from the challenges of a device paired before device keys keeps it on the pairing
/// secret, and can then name another paired phone as it, which binds its own key first. The device's next hello, still without a
/// key, is refused, and that refusal is recorded, logged and shown beside the device as a refused key is: the device is not passed
/// over as secured.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_the_relay_keeps_off_its_key_is_shown_refused_once_another_device_binds_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    let events = Arc::new(Logged::default());
    let runtime = keyed_runtime_with(dir.path(), relay.port, events.clone()).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();

    relay.hello(&device, &pairing, "d1", CRED, ClientHandshakeOptions::default()).await.expect("the device, its offer removed");
    relay.leave(&device, "d1");
    relay.hello(&device, &pairing, "x1", CRED, keyed(&SecretKey::generate())).await.expect("another paired phone binds first");
    let refused = relay.hello(&device, &pairing, "d2", CRED, ClientHandshakeOptions::default()).await;
    assert_eq!(refused.err().as_deref(), Some(DEVICE_KEY_REQUIRED), "the device, still without its key");

    runtime.list_clients().await.unwrap();
    let section = runtime.section_value();
    let row = section.clients.iter().find(|row| row["id"] == json!(CRED)).expect("listed");
    assert!(row["deviceKey"]["refusedAt"].is_number(), "the refusal is shown: {row}");
    let lines = events.lines();
    assert!(lines.iter().any(|line| line.contains(&short_id(CRED)) && line.contains("without a device key")), "{lines:?}");
    runtime.close().await;
}

/// A relay that removes the device-key offer from the challenge a phone answers with its transport hello breaks that hello's proof,
/// which covers the challenge as the phone saw it. The PC tells that hello apart from one that does not prove the pairing secret: it
/// is closed with the reason a phone that never saw the offer reads as the offer withheld (it says so, its pairing kept, instead of
/// giving the pairing up), and nothing is bound or recorded on it. A hello without the pairing secret is still refused as one; the
/// device's own hello is taken after.
#[tokio::test(flavor = "multi_thread")]
async fn a_hello_answering_a_challenge_stripped_of_its_offer_is_told_the_offer_was_withheld() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::start(true).await;
    let runtime = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();
    let stranger = PairingMaterial { pairing_secret: crate::e2ee::ServerIdentity::generate().pairing_secret, ..pairing.clone() };
    let phone = SecretKey::generate();
    for (id, material, closed) in [("x1", &stranger, AUTH_FAILED), ("d1", &pairing, DEVICE_KEY_REQUIRED)] {
        relay.send(&device, json!({ "type": "client-open", "clientId": id, "browserClientId": CRED }));
        let mut offered: Value = serde_json::from_str(&relay.to_client(id).await.unwrap()).unwrap();
        offered.as_object_mut().unwrap().shift_remove("deviceKey");
        let options = ClientHandshakeOptions { transport: true, device_key: Some(phone.clone()), ..Default::default() };
        let (hello, _) = create_client_handshake(material, &Challenge::parse(offered).unwrap(), options).unwrap();
        relay.send(&device, json!({ "type": "frame", "clientId": id, "data": hello.to_string() }));
        assert_eq!(relay.to_client(id).await, Err(closed.to_owned()), "{id}");
    }
    assert_eq!(device_check(&runtime, CRED).await, DeviceCheck::Unbound, "nothing bound");
    runtime.list_clients().await.unwrap();
    let row = runtime.section_value().clients.into_iter().find(|row| row["id"] == json!(CRED)).expect("listed");
    assert!(row["deviceKey"].get("refusedAt").is_none(), "nothing recorded: {row}");
    relay.hello(&device, &pairing, "d2", CRED, keyed(&phone)).await.expect("the device's own hello");
    runtime.close().await;
}

/// An unpair is in force once the device book holds it, even when the roster written after the book cannot be: it is reported done,
/// the device's connection is closed and the relay asked, and a restart, which finds no queued revocation in that roster, queues it
/// again from the book.
#[tokio::test(flavor = "multi_thread")]
async fn an_unpair_whose_roster_cannot_be_written_is_done_and_queued_again_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    let first = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = first.inner.live().unwrap().identity.pairing();
    relay.pair(&device, &pairing, "p1", CRED).await;
    first.list_clients().await.unwrap();

    block(dir.path(), "clients.json");
    first.revoke_client(CRED).await.expect("done: the book holds the unpair");
    assert_eq!(device_check(&first, CRED).await, DeviceCheck::Unpaired);
    relay.frame(|_, frame| frame["type"] == "close-client" && frame["clientId"] == "p1").await;
    relay.frame(|_, frame| frame["type"] == "revoke-client" && frame["clientId"] == CRED).await;
    first.close().await;
    unblock(dir.path(), "clients.json");

    let again = keyed_runtime(dir.path(), relay.port).await;
    assert_eq!(device_check(&again, CRED).await, DeviceCheck::Unpaired, "a restart finds it unpaired");
    relay.leg().await;
    relay.frame(|_, frame| frame["type"] == "revoke-client" && frame["clientId"] == CRED).await;
    assert_eq!(device_check(&again, OTHER_CRED).await, DeviceCheck::Unbound, "the other device is untouched");
    again.close().await;
}

/// A rollback to 1.5.5 at once after the upgrade, run by 1.5.5's own roster code: a device that only the relay's first listing named
/// (the 1.5.5 roster had missed it), removed while rolled back, stays removed once this version runs again, and the phone paired
/// again from the 1.5.5 page, under a new credential, connects on that one.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_only_the_first_listing_named_and_removed_while_rolled_back_stays_removed() {
    let dir = tempfile::tempdir().unwrap();
    v1_5_5::write(dir.path(), &[CRED], &[]);
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    let upgraded = keyed_runtime(dir.path(), relay.port).await;
    relay.leg().await;
    upgraded.list_clients().await.unwrap();
    assert_eq!(device_check(&upgraded, OTHER_CRED).await, DeviceCheck::Unbound, "taken in from the first listing");
    upgraded.close().await;

    v1_5_5::unpair(dir.path(), OTHER_CRED);
    let rolled_back = v1_5_5::relist(dir.path(), &[CRED, KEYED_CRED]);
    assert!(rolled_back.get("deviceBook").is_none(), "1.5.5 wrote the roster");

    let again = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = again.inner.live().unwrap().identity.pairing();
    assert_eq!(device_check(&again, OTHER_CRED).await, DeviceCheck::Unpaired, "removed while rolled back");
    relay.send(&device, json!({ "type": "client-open", "clientId": "x1", "browserClientId": OTHER_CRED }));
    assert_eq!(relay.to_client("x1").await, Err(UNPAIRED_CLOSE.to_owned()));
    assert_eq!(device_check(&again, KEYED_CRED).await, DeviceCheck::Unbound, "paired again while rolled back");
    relay.pair(&device, &pairing, "k1", KEYED_CRED).await;
    again.close().await;
}

/// An unpair is reported done only once it is on disk: one whose record cannot be written is reported failed, and the device stays
/// paired in memory as on disk, so a restart finds what the PC showed.
#[tokio::test(flavor = "multi_thread")]
async fn an_unpair_that_cannot_be_written_is_reported_failed_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    let first = keyed_runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    let pairing = first.inner.live().unwrap().identity.pairing();
    relay.pair(&device, &pairing, "p1", CRED).await;
    first.list_clients().await.unwrap();

    block(dir.path(), "devices.json");
    assert!(first.revoke_client(CRED).await.is_err(), "not reported done");
    assert_eq!(device_check(&first, CRED).await, DeviceCheck::Unbound, "still paired, as the disk says");
    unblock(dir.path(), "devices.json");
    first.close().await;

    let again = keyed_runtime(dir.path(), relay.port).await;
    assert_eq!(device_check(&again, CRED).await, DeviceCheck::Unbound, "a restart finds the same");
    again.close().await;
}

/// What the device book cannot record is not passed over. The devices the relay's first listing after the upgrade takes in are
/// logged even when the roster written after the book cannot be, and a restart keeps them paired; a refused key whose record cannot
/// be written is still refused, and logged as not recorded.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_device_book_cannot_record_is_still_logged_and_unpairs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    v1_5_5::write(dir.path(), &[CRED], &[]);
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    relay.hold_listings(1);
    let events = Arc::new(Logged::default());
    let first = keyed_runtime_with(dir.path(), relay.port, events.clone()).await;
    let _device = relay.leg().await;
    relay.frame(|_, frame| frame["type"] == "list-clients").await;

    block(dir.path(), "clients.json");
    assert!(first.list_clients().await.is_err(), "the roster was not written");
    unblock(dir.path(), "clients.json");
    let lines = events.lines();
    assert!(lines.iter().any(|line| line.contains(&short_id(OTHER_CRED)) && line.contains("first listing")), "{lines:?}");
    assert_eq!(device_check(&first, OTHER_CRED).await, DeviceCheck::Unbound);
    first.close().await;

    let again = keyed_runtime_with(dir.path(), relay.port, events.clone()).await;
    assert_eq!(device_check(&again, OTHER_CRED).await, DeviceCheck::Unbound, "the roster left beside the book unpairs nothing");
    let device = relay.leg().await;
    let pairing = again.inner.live().unwrap().identity.pairing();
    relay.hello(&device, &pairing, "p1", CRED, keyed(&SecretKey::generate())).await.expect("bound");
    block(dir.path(), "devices.json");
    let refused = relay.hello(&device, &pairing, "x1", CRED, keyed(&SecretKey::generate())).await;
    unblock(dir.path(), "devices.json");
    assert_eq!(refused.err().as_deref(), Some(DEVICE_KEY_TAKEN), "refused, recorded or not");
    let lines = events.lines();
    assert!(lines.iter().any(|line| line.contains(&short_id(CRED)) && line.contains("not recorded")), "{lines:?}");
    again.close().await;
}

/// What a dev build with device keys on left beside the roster in `dir`: a device book that unpairs `CRED`, the mark that one was
/// made, and the roster's `deviceBook` member.
#[allow(clippy::disallowed_methods, reason = "Test-only fixture: the files a dev build left.")]
fn dev_build_leftovers(dir: &std::path::Path) {
    let book = json!({
        "unbound": [], "committed": {}, "keys": {}, "unpaired": [CRED], "refused": {}, "listed": true, "rosters": [], "repairRequired": false,
    });
    std::fs::write(dir.join("devices.json"), book.to_string()).unwrap();
    std::fs::write(dir.join("devices.made"), b"1").unwrap();
    let mut roster = roster_file(dir);
    roster["deviceBook"] = json!(true);
    std::fs::write(dir.join("clients.json"), roster.to_string()).unwrap();
}

/// With device keys off, as this version ships, the PC is 1.5.5 to its phones and on its files, over what a dev build with them on
/// left (a device book unpairing a listed device, the mark that one was made, the roster's `deviceBook` member), which it neither
/// reads nor touches. Its challenge offers no device key. Every phone the relay names by a credential connects on the pairing secret
/// alone, at once: the one the dev build's book unpaired, one that only delivered a controller key, and one the roster never listed
/// while the relay answers no listing. Its device list is the relay's listing, with no device-key state. Its roster file is byte for
/// byte what 1.5.5 writes from the same listing, over a copy of the same files.
#[tokio::test(flavor = "multi_thread")]
async fn with_device_keys_off_a_pc_connects_lists_and_keeps_its_files_as_1_5_5() {
    let (dir, twin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    v1_5_5::write(dir.path(), &[CRED], &[(KEYED_CRED, generate_claim_key_pair().public_key)]);
    dev_build_leftovers(dir.path());
    for name in ["clients.json", "devices.json", "devices.made"] {
        let bytes = file_bytes(&dir.path().join(name));
        write_fixture(&twin.path().join(name), bytes);
    }
    let (book, made) = (file_bytes(&dir.path().join("devices.json")), file_bytes(&dir.path().join("devices.made")));
    let mut relay = Relay::listing(true, &[CRED, OTHER_CRED]).await;
    relay.hold_listings(1);
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();

    relay.send(&device, json!({ "type": "client-open", "clientId": "c0", "browserClientId": CRED }));
    let offered: Value = serde_json::from_str(&relay.to_client("c0").await.unwrap()).unwrap();
    assert!(offered.get("deviceKey").is_none(), "no device key is offered: {offered}");
    for (id, credential) in [("p1", CRED), ("k1", KEYED_CRED), ("o1", OTHER_CRED)] {
        relay.pair(&device, &pairing, id, credential).await;
    }

    let listed = runtime.list_clients().await.unwrap();
    assert_eq!(listed.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), [CRED, OTHER_CRED], "the relay's listing");
    assert!(listed.iter().all(|row| row.get("deviceKey").is_none()), "{listed:?}");
    runtime.close().await;

    let written = roster_file(dir.path());
    assert!(written.get("deviceBook").is_none(), "the dev build's member went with the first write");
    assert_eq!(file_bytes(&dir.path().join("clients.json")), v1_5_5::remember(twin.path(), written["clients"].clone()), "1.5.5's bytes");
    assert_eq!(file_bytes(&dir.path().join("devices.json")), book, "the dev build's book is never touched");
    assert_eq!(file_bytes(&dir.path().join("devices.made")), made, "nor its mark");
    assert!(!dir.path().join("devices.json.corrupt").exists(), "nor read");
}

/// Writes `bytes` to `path` (a test fixture's copy).
#[allow(clippy::disallowed_methods, reason = "Test-only fixture copy.")]
fn write_fixture(path: &std::path::Path, bytes: Vec<u8>) {
    std::fs::write(path, bytes).unwrap();
}

/// With device keys off a claim is approved as 1.5.5 approved it: asked about whatever credential id it names, and answered with
/// the pairing material alone (no credential id, no approval secret), which is all the phone's first hello needs. An unpair the relay
/// refused stays queued and refuses the device at the open, and approving the device again withdraws it: the phone connects at once.
/// No device book is made.
#[tokio::test(flavor = "multi_thread")]
async fn with_device_keys_off_a_pc_approves_and_unpairs_as_1_5_5() {
    let dir = tempfile::tempdir().unwrap();
    let mut relay = Relay::listing(false, &[CRED]).await;
    let runtime = runtime(dir.path(), relay.port).await;
    let device = relay.leg().await;
    relay.frame(|_, frame| frame["type"] == "list-clients").await;
    let pairing = runtime.inner.live().unwrap().identity.pairing();

    assert!(runtime.revoke_client(CRED).await.is_err(), "the relay refused the unpair");
    assert_eq!(lock(&runtime.inner.roster().await.unwrap()).pending(), [CRED.to_owned()], "queued");
    relay.send(&device, json!({ "type": "client-open", "clientId": "x1", "browserClientId": CRED }));
    assert_eq!(relay.to_client("x1").await, Err(UNPAIRED_CLOSE.to_owned()), "refused while queued");

    let claimant = generate_claim_key_pair();
    relay.send(&device, claim_for("claim-1", CRED, &claimant));
    runtime.list_clients().await.unwrap();
    assert_eq!(runtime.section_value().claims.len(), 1, "an id that is no device key's is asked about");
    assert!(runtime.resolve_claim("claim-1", true).await.unwrap());
    let opened = approval_of(&mut relay, "claim-1", &claimant).await;
    assert_eq!((opened.client_id, opened.approval), (None, None), "the pairing material alone");
    assert_eq!(opened.material, pairing);
    assert!(lock(&runtime.inner.roster().await.unwrap()).pending().is_empty(), "approving it again withdrew the unpair");
    relay.pair(&device, &pairing, "p1", CRED).await;
    assert!(!dir.path().join("devices.json").exists() && !dir.path().join("devices.made").exists(), "no device book");
    runtime.close().await;
}
