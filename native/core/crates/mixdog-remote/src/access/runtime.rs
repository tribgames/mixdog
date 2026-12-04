//! The live remote-access runtime (`createRelayLeg` + `startRemoteRelay` + the claim arbiter of the
//! Node product): activation, one relay leg with redial, the phone channels, pairing claims, the
//! pair code, paired-device bookkeeping and the single publisher of the `remote` section.
//!
//! One state value behind one short lock; nothing is awaited while it is held. Phone traffic is
//! decrypted here and handed to the bridge byte for byte (R25); a slow phone stalls only its own
//! bridge task.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_rt::{CancellationToken, DurabilityIo, InLane, LaneToken};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::settings::{AccessSettings, SettingsView};
use crate::bridge::{Bridge, Dialer, Frame, PhoneSink, ToPhone};
use crate::clients::{ClaimBindings, ClaimRequest, ClaimStep, ClientTable, ReadyContext, Received, challenge_flags, parse_client_list, revoke_payload};
use crate::e2ee::{Sealed, ServerIdentity};
use crate::identity::{
    ClientInfo, ControllerKeyRecord, DeviceFiles, DeviceIdentity, OwedAccess, Roster, SecretError, load_or_create_e2ee_identity, load_or_create_pairing_token,
    rotate_e2ee_identity, rotate_pairing_token,
};
use crate::leg::caps::{NativePlatform, RelayCaps};
use crate::leg::control::{ControlError, ControlRequests};
use crate::leg::frame::{Payload, encode_binary_frame, json_frame};
use crate::leg::inbound::Inbound;
use crate::leg::socket::{LegConfig, LegEvent, Outgoing, revoke_registration, run_leg, validated_relay_url};
use crate::leg::{MAX_WS_PAYLOAD_BYTES, open_envelopes};
use crate::pair_code::{NotHeld, PairCode, PairCodeEffects, PairCodeView, PairOwner};
use crate::push::native::{NativePushInput, NativePushStore, NativePushSubscription, bind_envelope, invalid_token_of, unbind_envelope};
use crate::push::native_crypto::{NativePushContent, Reason, collapse_key, encrypt_native_push_fresh};
use crate::push::web::{RelayWebPush, WebPushTarget, encrypt_for_target};
use crate::registry::DeviceRegistry;
use crate::section::{RemoteSection, claim_value};
use crate::transport::coordinator::WriteGate;

/// A claim that nobody answered is denied this long after it arrived (`REMOTE_CLAIM_TIMEOUT_MS`).
pub const CLAIM_TIMEOUT_MS: u64 = 295_000;
const RETRY_BASE: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(300);
const HOST_NAME_MAX: usize = 80;
const OUT_QUEUE: usize = 256;

const RELAY_UNAVAILABLE: &str = "The relay is not connected right now.";
/// The close reason of a phone whose frames the core is not taking as fast as it sends them.
const BACKLOG_EXCEEDED: &str = "remote client backlog exceeded";
/// The close reason of a client whose device is unpaired: the phones (1.4 and later, `isInvalidRemotePairingClose`) read it as a
/// pairing that no longer authenticates, stop redialing and offer to pair again.
const UNPAIRED_CLOSE: &str = "relay encryption authentication failed";
/// How long a phone has to finish its end-to-end handshake after `client-open`.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// A device with no registration on any push path (push-notifier.ts `sendTest`, `outcome.targets === 0`).
const PUSH_NOT_ALLOWED: &str = "This device has not allowed notifications from this PC yet.";
/// The body of an error notification when the PC gives no words of its own
/// (desktop-turn-notifier.ts `TURN_FAILED_TEXT`).
const TURN_FAILED_TEXT: &str = "The turn stopped with an error.";

/// What the paths of one delivery came to. `targets` counts the device's registrations on every path (Node's `outcome.targets`):
/// it separates "never allowed" from "could not send".
#[derive(Default)]
struct PushTally {
    sent: usize,
    targets: usize,
    failures: Vec<String>,
}

impl PushTally {
    fn record_send(&mut self, handed_over: bool) {
        if handed_over {
            self.sent += 1;
        } else {
            self.failures.push(RELAY_UNAVAILABLE.into());
        }
    }
}

fn push_payload(push: &PushDelivery, host_id: &str) -> String {
    let reason = push.reason.name();
    let mut data = serde_json::Map::new();
    data.insert("sessionId".into(), json!(push.session_id));
    data.insert("reason".into(), json!(reason));
    let mut payload = serde_json::Map::new();
    if !host_id.is_empty() {
        payload.insert("hostId".into(), json!(host_id));
        data.insert("hostId".into(), json!(host_id));
    }
    payload.insert("sessionId".into(), json!(push.session_id));
    payload.insert("title".into(), json!(push.title));
    payload.insert("body".into(), json!(push.body));
    payload.insert("reason".into(), json!(reason));
    payload.insert("data".into(), Value::Object(data));
    mixdog_js::json_stringify(&Value::Object(payload))
}

/// One decided notification for one paired device.
#[derive(Clone, Debug)]
pub struct PushDelivery {
    pub device_id: String,
    pub session_id: String,
    pub title: String,
    pub body: String,
    pub reason: Reason,
    /// This PC's relay device id: the phone opens the session on the PC that sent it.
    pub host_id: String,
    /// The tool approval an approval-pending push is about: its id (already clipped to 120
    /// units) and whether the phone may offer Allow. Native content only, inside the
    /// encryption; `allowOnce` is written only when true.
    pub approval: Option<(String, bool)>,
}

/// Writes a frame to the open relay leg; false when there is none.
pub type LegSend = Box<dyn FnMut(Value) -> bool + Send>;
/// The remote section publisher's entry for the pair code.
pub type PairCodeSink = Box<dyn FnMut(Option<&PairCodeView>) + Send>;
/// What the core ticker runs at the pair code's deadline; it only wakes the runtime.
pub type OnTick = Arc<dyn Fn() + Send + Sync>;

/// The pieces the composition's `PairCodeEffects` is built from. The runtime creates them first
/// (it owns the leg and the section), so the effects can name them without a cycle.
pub struct PairWiring {
    pub leg: LegSend,
    pub publish: PairCodeSink,
    pub on_tick: OnTick,
}

/// Builds the pair-code effects from the runtime's wiring (adds the core ticker).
pub type PairEffectsFactory = Box<dyn FnOnce(PairWiring) -> Box<dyn PairCodeEffects + Send> + Send>;

/// The current leg's outgoing queue, shared with the pair-code effects and the sink.
#[derive(Clone, Default)]
pub struct LegLink {
    out: Arc<Mutex<Option<mpsc::Sender<Outgoing>>>>,
}

impl LegLink {
    fn slot(&self) -> MutexGuard<'_, Option<mpsc::Sender<Outgoing>>> {
        self.out.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, out: Option<mpsc::Sender<Outgoing>>) {
        *self.slot() = out;
    }

    /// Queues one envelope; false when no leg is open or its queue is full.
    pub fn send(&self, envelope: &Value) -> bool {
        self.send_out(Outgoing::Text(envelope.to_string()))
    }

    fn send_out(&self, out: Outgoing) -> bool {
        self.slot().as_ref().is_some_and(|tx| tx.try_send(out).is_ok())
    }

    /// The closure `ComposedPairCodeEffects` takes as its `LegSend`.
    pub fn sender(&self) -> LegSend {
        let link = self.clone();
        Box::new(move |envelope| link.send(&envelope))
    }

    /// Room for one message in the leg's queue, held until it is used: what is written with it enters the leg in the step it is
    /// written.
    async fn reserve(&self) -> Option<mpsc::OwnedPermit<Outgoing>> {
        let tx = self.slot().clone()?;
        tx.reserve_owned().await.ok()
    }

    async fn send_wait(&self, out: Outgoing) -> bool {
        let tx = self.slot().clone();
        match tx {
            Some(tx) => tx.send(out).await.is_ok(),
            None => false,
        }
    }
}

/// The leg's outgoing queue is the owner of the media lane's room: the queue's own drain frees the slots, and the wait is the
/// channel's wait for them, so a pump parked behind the socket backlog is woken by the drain and by nothing else. Over the backlog
/// limit means more than `limit / QUEUED_MESSAGE_BYTES` messages queued (the lane measured the socket this way before it waited on
/// events); room is that many fewer than the queue holds. A leg that is gone or replaced answers at once, and the lane looks again.
impl crate::media::Room for LegLink {
    fn room(&self) -> crate::media::RoomWait {
        let link = self.clone();
        Box::pin(async move {
            let Some(tx) = link.slot().clone() else { return };
            let allowed = (crate::media::MEDIA_SOCKET_BACKLOG_BYTES / QUEUED_MESSAGE_BYTES) as usize;
            let max = tx.max_capacity();
            if max > allowed {
                drop(tx.reserve_many(max - allowed).await);
            }
        })
    }
}

/// What the runtime tells the desktop app beyond the `remote` section.
pub trait RemoteEvents: Send + Sync {
    /// An accepted controller key: the desktop app enrolls it (every connection delivers again).
    fn controller_key_delivered(&self, public_key: &str);
    /// A pairing removal owed PC access revocations.
    fn owed_access_changed(&self);
    /// A relay leg failed to come up (status `failed`) or recovered.
    fn status(&self, value: Value);
    /// A device is being unpaired, before the relay is asked (`remote-relay.ts` `revokeClient`): its download grants, link grants and
    /// transfers end now. Its connections are still attached under its credential.
    fn device_unpaired(&self, _credential_id: &str) {}
    /// The relay handle is closed (`remote-relay.ts` `close`: remote access switched off, the identities rotated, the core stopping),
    /// before the leg goes: every download grant and transfer ends now. A suspend, a resume or a lost leg that is redialed is no close
    /// (Node's `suspend` and `resume` keep the handle and its downloads).
    fn relay_closed(&self) {}
    /// The relay confirmed the unpair (`remote-relay-session-wiring.ts` `forgetClient`): the runtime has dropped the device's push
    /// registrations; its notification preferences go with them.
    fn device_forgotten<'a>(&'a self, _credential_id: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
    /// The relay refused an oversize frame of this core's leg and named no client (`relay-payload-refused`,
    /// `remote-relay-inbound.ts`): the windows show a toast with the size and the ceiling, when the relay reported them.
    fn relay_payload_refused(&self, _bytes: Option<u64>, _limit: Option<u64>) {}
    /// The relay says a phone's socket closed (`client-close`), with the close code and reason it read (`None`/"" from a relay
    /// that names none): the one place the core learns why a phone's link ended.
    fn phone_left(&self, _client_id: &str, _code: Option<u16>, _reason: &str) {}
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteError {
    #[error("Remote access is not running.")]
    NotRunning,
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Failed(String),
}

impl From<ControlError> for RemoteError {
    fn from(error: ControlError) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<SecretError> for RemoteError {
    fn from(error: SecretError) -> Self {
        Self::Failed(error.to_string())
    }
}

pub struct RuntimeConfig {
    /// The directory of the remote-access files (settings, activation, identities, roster).
    pub dir: PathBuf,
    /// The resolved relay URL; `None` keeps the leg off.
    pub relay_url: Option<String>,
    pub app_version: Option<(String, Option<String>)>,
    pub durability: DurabilityIo,
    pub dialer: Arc<dyn Dialer>,
    pub registry: Arc<DeviceRegistry>,
    pub section: Arc<RemoteSection>,
    pub settings: Arc<AccessSettings>,
    pub link: LegLink,
    pub events: Arc<dyn RemoteEvents>,
}

struct PendingClaim {
    request: ClaimRequest,
    cancel: CancellationToken,
}

/// Everything that exists while a leg is up (or being redialed).
struct Live {
    identity: Arc<ServerIdentity>,
    pairing_token: String,
    device: DeviceIdentity,
    controls: Arc<ControlRequests>,
    cancel: CancellationToken,
    /// The relay connection now open, a child of `cancel`: cancelled when that connection is lost, replaced at the next open.
    connection: Mutex<CancellationToken>,
}

struct State {
    live: Option<Arc<Live>>,
    connected: bool,
    /// The relay answered a client listing on this leg (Node's descriptor was null until relay.listClients() succeeded): what the section's `info.connected` means. Reset with the leg.
    listed: bool,
    /// The devices the relay's latest listing on this leg reported online (Node showed the relay's `online` flag, the roster
    /// keeps none). Reset with the leg.
    online: BTreeSet<String>,
    caps: RelayCaps,
    table: ClientTable,
    claims: ClaimBindings,
    pending_claims: BTreeMap<String, PendingClaim>,
    pair_code: PairCode,
    pair_effects: Box<dyn PairCodeEffects + Send>,
    /// Shared with the lane jobs that change it: a job that never runs leaves the store here.
    native: Option<Arc<Mutex<NativePushStore>>>,
    /// Relay-owned Web Push targets of the current leg; `None` while the relay is off.
    web: Option<RelayWebPush>,
    retry: Duration,
    retry_cancel: Option<CancellationToken>,
    handshake_timeout: Duration,
}

struct Inner {
    cfg: RuntimeConfig,
    state: Mutex<State>,
    roster: tokio::sync::OnceCell<Arc<Mutex<Roster>>>,
    /// Starts, rotations and stops run one at a time; a permit is held across the relay dial.
    gate: tokio::sync::Semaphore,
    /// One drain of the replaced relay registrations at a time: every leg open runs one, after the one before it.
    device_drain: tokio::sync::Semaphore,
    bridge: Bridge,
    /// Whether the relay leg is open, written wherever `State::connected` changes (the leg opening,
    /// being lost, being closed): what a caller waits on instead of polling `is_connected`.
    link_up: tokio::sync::watch::Sender<bool>,
    /// TURN/STUN credentials the relay issues over this leg, cached for the live view and the transport.
    ice: crate::ice::RemoteIceServers,
    /// Where gallery files and download leases come from; nothing until the composition sets it.
    sources: Arc<SourcesSlot>,
    /// The relay's HTTP media lane (`media-request` envelopes).
    media_lane: crate::media::RelayMediaLane,
}

/// The media sources the composition installs; every request is a 404 until then.
struct SourcesSlot(Mutex<Arc<dyn crate::media::MediaSources>>);

struct NoSources;

#[async_trait]
impl crate::media::MediaSources for NoSources {
    async fn gallery(&self, _asset_id: &str, _variant: &str) -> Result<Option<Box<dyn crate::media::ByteSource>>, crate::media::SourceFailure> {
        Ok(None)
    }

    async fn download(&self, _asset_id: &str, _device: &str) -> Option<Box<dyn crate::media::ByteSource>> {
        None
    }
}

#[async_trait]
impl crate::media::MediaSources for SourcesSlot {
    async fn gallery(&self, asset_id: &str, variant: &str) -> Result<Option<Box<dyn crate::media::ByteSource>>, crate::media::SourceFailure> {
        let sources = lock(&self.0).clone();
        sources.gallery(asset_id, variant).await
    }

    async fn download(&self, asset_id: &str, device: &str) -> Option<Box<dyn crate::media::ByteSource>> {
        let sources = lock(&self.0).clone();
        sources.download(asset_id, device).await
    }

    async fn project_file(&self, asset_id: &str, device: &str) -> Option<Box<dyn crate::media::ByteSource>> {
        let sources = lock(&self.0).clone();
        sources.project_file(asset_id, device).await
    }
}

/// Bytes one queued leg message is counted as when the media lane measures the socket backlog.
const QUEUED_MESSAGE_BYTES: u64 = 96 * 1024;

/// The transport sessions' view of the runtime.
struct SessionEnvironment {
    inner: std::sync::Weak<Inner>,
    /// The client open this session belongs to: what it reports and ends is that open's, never a replacement's.
    generation: u64,
}

fn peer_ice_servers(servers: Vec<crate::ice::IceServer>) -> Vec<crate::webrtc::config::IceServer> {
    servers.into_iter().map(|s| crate::webrtc::config::IceServer { urls: s.urls, username: s.username, credential: s.credential }).collect()
}

impl crate::transport::session::SessionEnv for SessionEnvironment {
    fn relay_write(&self, client_id: &str, message: Vec<u8>) -> futures::future::BoxFuture<'static, bool> {
        let inner = self.inner.upgrade();
        let frame = encode_binary_frame(client_id, &message, false, false);
        Box::pin(async move {
            match (inner, frame) {
                (Some(inner), Some(frame)) => inner.cfg.link.send_wait(Outgoing::Binary(frame)).await,
                _ => false,
            }
        })
    }

    fn deliver(&self, client_id: &str, text: String) -> futures::future::BoxFuture<'static, ()> {
        let (inner, client_id, generation) = (self.inner.upgrade(), client_id.to_owned(), self.generation);
        Box::pin(async move {
            if let Some(inner) = inner
                && !inner.bridge.from_phone(&client_id, generation, Frame::Text(text))
            {
                RemoteRuntime { inner }.close_client(&client_id, generation, BACKLOG_EXCEEDED);
            }
        })
    }

    fn ended(&self, client_id: &str, reason: &str) {
        if let Some(inner) = self.inner.upgrade() {
            RemoteRuntime { inner }.close_client(client_id, self.generation, &format!("remote transport {reason}"));
        }
    }

    fn resolve_ice(&self) -> futures::future::BoxFuture<'static, Vec<crate::webrtc::config::IceServer>> {
        let inner = self.inner.upgrade();
        Box::pin(async move {
            let Some(inner) = inner else { return Vec::new() };
            peer_ice_servers(RemoteRuntime { inner }.resolve_ice().await)
        })
    }

    fn ice_in_hand(&self) -> Option<Vec<crate::webrtc::config::IceServer>> {
        RemoteRuntime { inner: self.inner.upgrade()? }.ice_in_hand().map(peer_ice_servers)
    }

    fn live(&self, client_id: &str) {
        if let Some(inner) = self.inner.upgrade() {
            inner.cfg.registry.note_peer_live_in(self.generation, client_id);
        }
    }

    fn background(&self, client_id: &str) {
        if let Some(inner) = self.inner.upgrade() {
            inner.cfg.registry.set_peer_background_in(self.generation, client_id);
        }
    }

    fn media_sources(&self) -> Arc<dyn crate::media::MediaSources> {
        match self.inner.upgrade() {
            Some(inner) => inner.sources.clone(),
            None => Arc::new(NoSources),
        }
    }
}

#[derive(Clone)]
pub struct RemoteRuntime {
    inner: Arc<Inner>,
}

/// The phone-bound half of the bridge: seals each core frame for its phone and writes it to the
/// leg. A phone whose channel is gone is dropped.
#[derive(Clone)]
pub struct RuntimeSink {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_credential_id(value: &str) -> bool {
    (8..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase() || b == b'-')
}

/// The text of a decrypted phone frame as Node reads it (`decryptJson`, remote-e2ee.ts:692): a non-fatal `TextDecoder`
/// (each invalid UTF-8 sequence U+FFFD, a leading BOM dropped), then `JSON.parse`. `None` when it is not JSON, which
/// closes the client with 'invalid encrypted relay frame' (remote-relay-client-lifecycle.ts:95-98) before the core sees it.
fn phone_text(bytes: Vec<u8>) -> Option<String> {
    let mut text = String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    if text.starts_with('\u{feff}') {
        text.drain(..'\u{feff}'.len_utf8());
    }
    serde_json::from_str::<serde::de::IgnoredAny>(&mixdog_js::json_well_formed_str(&text)).ok()?;
    Some(text)
}

/// A size the relay reported (`positiveSize`, `remote-payload-limit.ts`): a positive number, a numeric string read as one.
fn positive_size(value: Option<&Value>) -> Option<u64> {
    let number = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (number.is_finite() && number > 0.0).then(|| number.floor() as u64)
}

/// The authenticated event a phone is told of a refusal of its reply with (`relayPayloadRejectedFrame`): no call is named, since
/// the relay's notice says whose frame it was only by the client.
fn relay_payload_rejected_frame(bytes: Option<u64>, limit: Option<u64>) -> Value {
    json!({ "event": "relayPayloadRejected", "payload": { "bytes": bytes, "limit": limit } })
}

#[cfg(test)]
mod tests {
    use super::{phone_text, positive_size, relay_payload_rejected_frame};
    use serde_json::json;

    /// `positiveSize`: a positive number or numeric string is floored; zero, negative, non-numeric and absent read as unknown.
    #[test]
    fn a_reported_size_is_a_positive_number_or_none() {
        assert_eq!(positive_size(Some(&json!(1234))), Some(1234));
        assert_eq!(positive_size(Some(&json!(12.9))), Some(12));
        assert_eq!(positive_size(Some(&json!("4096"))), Some(4096));
        for refused in [json!(0), json!(-5), json!("abc"), json!(null), json!(true), json!([])] {
            assert_eq!(positive_size(Some(&refused)), None);
        }
        assert_eq!(positive_size(None), None);
    }

    /// The phone's event carries the size and the ceiling, null where the relay did not report them, and no call id or scope.
    #[test]
    fn the_phone_is_told_of_a_refusal_by_an_event_without_a_call() {
        assert_eq!(
            relay_payload_rejected_frame(Some(70_000_000), Some(67_108_864)),
            json!({ "event": "relayPayloadRejected", "payload": { "bytes": 70_000_000, "limit": 67_108_864 } })
        );
        assert_eq!(relay_payload_rejected_frame(None, None), json!({ "event": "relayPayloadRejected", "payload": { "bytes": null, "limit": null } }));
    }

    /// The decode of the recorded cases (native/core/fixtures/inbound-lone-surrogate: alias-invalid-byte,
    /// alias-truncated-sequence, alias-bom-frame, refused-*): invalid bytes read as U+FFFD, a leading BOM dropped, a
    /// lone surrogate escape kept for the core's decoder, and what is not JSON refused.
    #[test]
    fn a_phone_frame_is_read_as_nodes_text_decoder_and_json_parse_read_it() {
        assert_eq!(phone_text(b"{\"a\":\"ab\xffcd\"}".to_vec()).as_deref(), Some("{\"a\":\"ab\u{fffd}cd\"}"));
        assert_eq!(phone_text(b"{\"a\":\"ab\xe2\x82cd\"}".to_vec()).as_deref(), Some("{\"a\":\"ab\u{fffd}cd\"}"));
        assert_eq!(phone_text(b"\xef\xbb\xbf{\"a\":1}".to_vec()).as_deref(), Some("{\"a\":1}"));
        assert_eq!(phone_text(br#"{"a":"\ud800"}"#.to_vec()).as_deref(), Some(r#"{"a":"\ud800"}"#));
        let refused: [&[u8]; 4] = [b"{\"a\":", b"{\"a\":\"\\ud800", b"\xff{\"a\":1}", b""];
        for refused in refused {
            assert_eq!(phone_text(refused.to_vec()), None);
        }
    }
}

impl Inner {
    /// Seals one frame for a phone and writes it to the leg: binary relay frames when the relay
    /// takes them, otherwise JSON text frames. A `droppable` frame is one the relay may skip for a
    /// phone that cannot take it.
    async fn write_sealed(&self, client_id: &str, sealed: Sealed, droppable: bool) {
        let out = self.outgoing(client_id, sealed, droppable);
        self.cfg.link.send_wait(out).await;
    }

    /// A write of the live view to a phone on the relay path: it is sealed and enters the leg in one step with the check that the
    /// phone may still view (`DeviceRegistry::write_view`), the room in the leg's queue taken first. A refused write seals nothing.
    async fn write_view(&self, client_id: &str, generation: u64, bytes: &[u8], binary: bool) {
        let Some(permit) = self.cfg.link.reserve().await else { return };
        let mut permit = Some(permit);
        self.cfg.registry.write_view(client_id, generation, &mut || {
            let sealed = self.state().table.seal(client_id, generation, bytes, binary);
            if let (Ok(sealed), Some(permit)) = (sealed, permit.take()) {
                permit.send(self.outgoing(client_id, sealed, false));
            }
        });
    }

    /// The leg's form of a sealed frame: binary relay frames when the relay takes them, otherwise JSON text frames, which carry
    /// `droppable: true` only when it is (Node's `...(droppable ? { droppable: true } : {})`, remote-relay-delivery.ts).
    fn outgoing(&self, client_id: &str, sealed: Sealed, droppable: bool) -> Outgoing {
        let binary_frames = self.state().caps.binary_frames();
        let text_frame = |mut frame: Value| {
            if droppable {
                frame["droppable"] = json!(true);
            }
            Outgoing::Text(frame.to_string())
        };
        match sealed {
            Sealed::Text(text) => text_frame(json_frame(client_id, &text)),
            Sealed::Binary(bytes) => match binary_frames.then(|| encode_binary_frame(client_id, &bytes, droppable, false)).flatten() {
                Some(frame) => Outgoing::Binary(frame),
                None => {
                    use base64::Engine;
                    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    text_frame(json!({ "type": "frame", "clientId": client_id, "data": data }))
                }
            },
        }
    }

    /// The write gate of the live view's writes to `peer_id` on its transport session.
    fn view_gate(&self, peer_id: &str, generation: u64) -> WriteGate {
        let (registry, peer_id) = (self.cfg.registry.clone(), peer_id.to_owned());
        WriteGate(Arc::new(move |write: &mut dyn FnMut()| registry.write_view(&peer_id, generation, write)))
    }
}

/// Whether a frame from the core is one of the live view's two writes to a phone, `browser/frame` or `browser/webrtcSignal`: a
/// connection-scoped notification, which the core serializes with `method` first (`JsonRpcNotification`).
fn live_view_write(frame: &[u8]) -> bool {
    [&br#"{"method":"browser/frame","#[..], &br#"{"method":"browser/webrtcSignal","#[..]].iter().any(|head| frame.starts_with(head))
}

/// The terminal lane's feed (mixdog-spawn `service::feeds::TERMINAL_LANE_FEED`): every terminal tab's output as Node's relay lane sent it.
const TERMINAL_LANE_FEED: &str = "process:relay";

/// Whether a frame from the core is terminal output on the terminal lane: a `process/outputDelta` of [`TERMINAL_LANE_FEED`]. Node sent
/// every tab's output to a phone as `termData` marked droppable (remote-relay-push-lanes.ts:85), and nothing else on this path: the relay
/// may skip such a frame for a phone that cannot take it, with a resync hint, where a frame that is not droppable cuts the phone's leg
/// (apps/relay/lib/relay-legs.mjs deliverToPhone, relay-transport.mjs admitFrame). The phone's client takes a skipped frame as a gap in
/// the feed and attaches again.
fn terminal_lane_output(frame: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Head<'a> {
        #[serde(borrow)]
        feed: Option<Stamp<'a>>,
    }
    #[derive(serde::Deserialize)]
    struct Stamp<'a> {
        #[serde(borrow)]
        id: std::borrow::Cow<'a, str>,
    }
    frame.starts_with(br#"{"method":"process/outputDelta","#)
        && serde_json::from_slice::<Head>(frame).is_ok_and(|head| head.feed.is_some_and(|feed| feed.id == TERMINAL_LANE_FEED))
}

struct WeakSink {
    inner: std::sync::Weak<Inner>,
}

#[async_trait]
impl PhoneSink for WeakSink {
    async fn deliver(&self, message: ToPhone) {
        if let Some(inner) = self.inner.upgrade() {
            RuntimeSink { inner }.deliver(message).await;
        }
    }
}

#[async_trait]
impl PhoneSink for RuntimeSink {
    async fn deliver(&self, message: ToPhone) {
        match message {
            ToPhone::Frame { peer_id, generation, frame } => {
                let bytes = match &frame {
                    Frame::Text(text) => text.as_bytes(),
                    Frame::Binary(bytes) => bytes.as_slice(),
                };
                let gated = live_view_write(bytes);
                let droppable = terminal_lane_output(bytes);
                let session = self.inner.state().table.transport(&peer_id, generation);
                if let Some(session) = session {
                    let text = match frame {
                        Frame::Text(text) => Some(text),
                        Frame::Binary(bytes) => String::from_utf8(bytes).ok(),
                    };
                    if let Some(text) = text {
                        let _ = session.send_gated(&text, droppable, gated.then(|| self.inner.view_gate(&peer_id, generation))).await;
                    }
                    return;
                }
                let (bytes, binary) = match frame {
                    Frame::Text(text) => (text.into_bytes(), false),
                    Frame::Binary(bytes) => (bytes, true),
                };
                if gated {
                    self.inner.write_view(&peer_id, generation, &bytes, binary).await;
                    return;
                }
                let sealed = self.inner.state().table.seal(&peer_id, generation, &bytes, binary);
                if let Ok(sealed) = sealed {
                    self.inner.write_sealed(&peer_id, sealed, droppable).await;
                }
            }
            ToPhone::Close { peer_id, generation, code: _, reason } => {
                // One step under the table: a close from a retired bridge open finds the open is no longer the peer's and does
                // nothing, so it cannot reach a client that replaced it.
                RemoteRuntime { inner: self.inner.clone() }.close_client(&peer_id, generation, &reason);
            }
        }
    }
}

/// A native push row's `createdAt`. A debug build (never a release one) reads `MIXDOG_FIXED_NOW_MS` as a pinned instant, as
/// `mixdog_workspace::editorcfg::now_ms` does, so a replay gives the stored row the virtual clock the Node recording ran on.
fn registered_at_ms() -> u64 {
    #[cfg(debug_assertions)]
    if let Some(pinned) = std::env::var("MIXDOG_FIXED_NOW_MS").ok().and_then(|raw| raw.parse::<u64>().ok()) {
        return pinned;
    }
    now_ms()
}
fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn host_name(&self) -> String {
        mixdog_js::slice_utf16(&self.cfg.settings.read().name, HOST_NAME_MAX)
    }

    /// Waits for the one place in a start, rotation or stop.
    async fn enter(&self) -> tokio::sync::SemaphorePermit<'_> {
        self.gate.acquire().await.unwrap_or_else(|_| unreachable!("the gate is never closed"))
    }

    /// Runs `job` on the durability lane (the secret files and the roster live there).
    async fn durable<R: Send + 'static>(&self, job: impl FnOnce(&InLane<DurabilityIo>) -> R + Send + 'static) -> Result<R, RemoteError> {
        let handle = self.cfg.durability.submit(&CancellationToken::new(), job).map_err(|_| RemoteError::Failed("The durability lane is full.".into()))?;
        handle.await.map_err(|_| RemoteError::Failed("The durability lane dropped the job.".into()))
    }

    async fn roster(&self) -> Result<Arc<Mutex<Roster>>, RemoteError> {
        self.roster
            .get_or_try_init(|| async {
                let dir = self.cfg.dir.clone();
                let loaded = self
                    .durable(move |lane| {
                        let mut roster = Roster::load(lane, &dir)?;
                        // The desktop's old pending revokes join the owed access, once (the file is renamed to `.folded`).
                        // `dir` is `<data dir>/remote` (compose_flip.rs: `b.data_dir.join("remote")`); the record is under `<data dir>/desktop`.
                        if let Some(data_dir) = dir.parent() {
                            crate::access::legacy_revokes::fold(data_dir, &mut roster, lane)?;
                        }
                        Ok::<_, SecretError>(roster)
                    })
                    .await??;
                Ok::<_, RemoteError>(Arc::new(Mutex::new(loaded)))
            })
            .await
            .cloned()
    }

    /// Runs a roster mutation on the durability lane.
    async fn with_roster<R: Send + 'static>(&self, job: impl FnOnce(&mut Roster, &InLane<DurabilityIo>) -> R + Send + 'static) -> Result<R, RemoteError> {
        let roster = self.roster().await?;
        self.durable(move |lane| job(&mut lock(&roster), lane)).await
    }

    /// Publishes the whole `remote` section from the current state.
    fn refresh(&self) {
        let (running, connected, claims, live, online) = {
            let state = self.state();
            let now = now_ms();
            let claims: Vec<Value> = state.pending_claims.values().filter(|p| p.request.expires_at > now).map(|p| claim_value(&p.request)).collect();
            (state.live.is_some(), state.connected && state.listed, claims, state.live.clone(), state.online.clone())
        };
        let settings = self.cfg.settings.read();
        let (clients, controller_keys, owed_keys) = match self.roster.get() {
            Some(roster) => {
                let roster = lock(roster);
                let rows = roster.list().into_iter().map(|row| ClientInfo { online: online.contains(&row.id), ..row }).collect();
                (self.with_aliases(rows), roster.controller_keys(), roster.owed_access())
            }
            None => (Vec::new(), Vec::new(), OwedAccess { keys: Vec::new(), unknown: 0 }),
        };
        let info = self.info(&settings, running, connected, live.as_deref(), &clients);
        let settings_value = serde_json::to_value(&settings).unwrap_or(Value::Null);
        let disabled = self.cfg.settings.disabled();
        let push_registered = self.native_push_clients();
        self.cfg.section.update(|value| {
            value.push_registered = push_registered;
            value.info = info;
            value.settings = settings_value;
            value.claims = claims;
            value.clients = clients;
            value.controller_keys = controller_keys;
            value.owed_keys = owed_keys;
            value.disabled = disabled;
        });
    }

    /// The clients with a native push registration, sorted.
    fn native_push_clients(&self) -> Vec<String> {
        let store = self.state().native.clone();
        let mut ids: Vec<String> = store.map(|store| lock(&store).list().iter().map(|row| row.client_id.clone()).collect()).unwrap_or_default();
        ids.sort();
        ids.dedup();
        ids
    }

    fn with_aliases(&self, rows: Vec<ClientInfo>) -> Vec<Value> {
        let aliases = self.cfg.settings.device_aliases();
        rows.into_iter()
            .map(|row| {
                let alias = aliases.get(&row.id).cloned();
                let mut value = serde_json::to_value(&row).unwrap_or(Value::Null);
                if let (Some(alias), Some(map)) = (alias, value.as_object_mut()) {
                    map.insert("alias".into(), Value::String(alias));
                }
                value
            })
            .collect()
    }

    /// Today's descriptor: the relay's client URL and token plus the paired devices, `null` while
    /// no leg runs (and access is not switched off).
    fn info(&self, settings: &SettingsView, running: bool, connected: bool, live: Option<&Live>, clients: &[Value]) -> Value {
        match live {
            Some(live) => {
                let client_url =
                    self.cfg.relay_url.as_deref().and_then(|url| crate::leg::socket::relay_client_url(url, &live.device.device_id).ok()).unwrap_or_default();
                json!({ "relay": { "clientUrl": client_url, "token": live.pairing_token, "clients": clients }, "enabled": true, "connected": connected })
            }
            None if !settings.enabled || !running => {
                json!({ "relay": { "clientUrl": "", "token": "", "clients": clients }, "enabled": false })
            }
            None => Value::Null,
        }
    }

    fn live(&self) -> Result<Arc<Live>, RemoteError> {
        self.state().live.clone().ok_or(RemoteError::NotRunning)
    }

    fn drop_claim(&self, claim_id: &str) -> Option<PendingClaim> {
        self.state().pending_claims.remove(claim_id)
    }

    fn pair_effects_call<R>(&self, f: impl FnOnce(&mut PairCode, &mut dyn PairCodeEffects) -> R) -> R {
        let mut state = self.state();
        let State { pair_code, pair_effects, .. } = &mut *state;
        let before = pair_code.unsupported();
        let result = f(pair_code, pair_effects.as_mut());
        // The view reads "this relay issues no codes" from the section, so every change of it is published.
        let after = pair_code.unsupported();
        if after != before {
            self.cfg.section.set_pair_code_unsupported(after);
        }
        result
    }
}
impl RemoteRuntime {
    pub fn new(cfg: RuntimeConfig, factory: PairEffectsFactory) -> Self {
        let link = cfg.link.clone();
        let wake = Arc::new(tokio::sync::Notify::new());
        let section = cfg.section.clone();
        let wiring = PairWiring {
            leg: link.sender(),
            publish: Box::new(move |code| section.set_pair_code(code)),
            on_tick: {
                let wake = wake.clone();
                Arc::new(move || wake.notify_one())
            },
        };
        let pair_effects = factory(wiring);
        let dialer = cfg.dialer.clone();
        let sources = Arc::new(SourcesSlot(Mutex::new(Arc::new(NoSources))));
        let inner = Arc::new_cyclic(|weak: &std::sync::Weak<Inner>| {
            let sink: Arc<dyn PhoneSink> = Arc::new(WeakSink { inner: weak.clone() });
            Inner {
                cfg,
                state: Mutex::new(State {
                    live: None,
                    connected: false,
                    listed: false,
                    online: BTreeSet::new(),
                    caps: RelayCaps::default(),
                    table: ClientTable::default(),
                    claims: ClaimBindings::default(),
                    pending_claims: BTreeMap::new(),
                    pair_code: PairCode::new(),
                    pair_effects,
                    native: None,
                    web: None,
                    retry: Duration::ZERO,
                    retry_cancel: None,
                    handshake_timeout: HANDSHAKE_TIMEOUT,
                }),
                roster: tokio::sync::OnceCell::new(),
                gate: tokio::sync::Semaphore::new(1),
                device_drain: tokio::sync::Semaphore::new(1),
                bridge: Bridge::new(dialer, sink),
                link_up: tokio::sync::watch::Sender::new(false),
                ice: crate::ice::RemoteIceServers::new(),
                media_lane: {
                    let send_link = link.clone();
                    crate::media::RelayMediaLane::new(sources.clone(), Arc::new(move |envelope| send_link.send(&envelope)), Arc::new(link.clone()))
                },
                sources,
            }
        });
        // The ticker's notification becomes `on_tick` on the runtime's own task.
        let weak = Arc::downgrade(&inner);
        tokio::spawn(async move {
            loop {
                wake.notified().await;
                let Some(inner) = weak.upgrade() else { return };
                let now = now_ms();
                inner.pair_effects_call(|code, fx| code.on_tick(fx, now));
            }
        });
        Self { inner }
    }

    /// Overrides the end-to-end handshake deadline for newly opened clients (default: 10 s).
    pub fn with_handshake_timeout(self, timeout: Duration) -> Self {
        self.inner.state().handshake_timeout = timeout;
        self
    }

    /// The `PhoneSink` of the bridge, for compositions that build their own `Bridge`.
    pub fn sink(&self) -> RuntimeSink {
        RuntimeSink { inner: self.inner.clone() }
    }

    /// Installs where gallery files and download leases come from (both media lanes read it).
    pub fn set_media_sources(&self, sources: Arc<dyn crate::media::MediaSources>) {
        *lock(&self.inner.sources.0) = sources;
    }

    /// The ICE/TURN set for a new phone connection: the relay issues it over this leg
    /// (`ice-servers-request`) when it can; otherwise empty.
    pub async fn resolve_ice(&self) -> Vec<crate::ice::IceServer> {
        let runtime = self.clone();
        self.inner
            .ice
            .resolve(|| async move {
                if !runtime.inner.state().caps.ice() {
                    return Ok::<_, RemoteError>(None);
                }
                runtime.control("ice-servers-request", Map::new()).await.map(Some)
            })
            .await
    }

    /// What [`Self::resolve_ice`] would hand out now without asking the relay; `None` while it would ask, or is asking. The cache
    /// is read through `resolve` itself, polled once with a request that only records it was made.
    pub fn ice_in_hand(&self) -> Option<Vec<crate::ice::IceServer>> {
        use futures::FutureExt;
        let asked = std::cell::Cell::new(false);
        let request = || {
            asked.set(true);
            std::future::ready(Err::<Option<Value>, ()>(()))
        };
        let servers = self.inner.ice.resolve(request).now_or_never()?;
        (!asked.get()).then_some(servers)
    }

    /// Points new bridged phones at another target core (an SSH server core, or back).
    pub fn set_target(&self, dialer: Arc<dyn Dialer>) {
        self.inner.bridge.set_target(dialer);
    }

    pub fn settings(&self) -> SettingsView {
        self.inner.cfg.settings.read()
    }

    /// Asks the relay for the client list when the leg is open and has not answered one yet. A state read can retry a
    /// failed listing; an open leg also seeds the list for windows that already read state before the link came up.
    pub async fn list_if_unanswered(&self) {
        let due = {
            let state = self.inner.state();
            state.live.is_some() && state.connected && !state.listed
        };
        if due {
            let _ = self.list_clients().await;
        }
    }
    /// The whole value of the `remote` section as last published (`remoteAccess/state`).
    pub fn section_value(&self) -> crate::section::RemoteSectionValue {
        self.inner.cfg.section.snapshot()
    }

    /// Loads the roster and publishes the section (the first publish of real state).
    pub async fn prepare(&self) -> Result<(), RemoteError> {
        self.inner.roster().await?;
        self.inner.refresh();
        Ok(())
    }

    /// `explicit` is a user remote-access action: it activates (and persists) remote access.
    /// Boot, resume and retry starts only connect once activated, so a fresh install never
    /// registers on the relay on its own.
    pub async fn start(&self, explicit: bool) -> Result<(), RemoteError> {
        let _gate = self.inner.enter().await;
        self.start_gated(explicit).await
    }

    async fn start_gated(&self, explicit: bool) -> Result<(), RemoteError> {
        let inner = &self.inner;
        if inner.state().live.is_some() {
            if explicit {
                self.activate().await?;
            }
            return Ok(());
        }
        if inner.cfg.settings.disabled() {
            return Ok(());
        }
        let Some(relay_url) = inner.cfg.relay_url.clone() else { return Ok(()) };
        if explicit {
            self.activate().await?;
        } else if !inner.cfg.settings.read().enabled {
            return Ok(());
        }
        match self.bring_up(relay_url).await {
            Ok(()) => {
                let mut state = inner.state();
                state.retry = Duration::ZERO;
                if let Some(cancel) = state.retry_cancel.take() {
                    cancel.cancel();
                }
                drop(state);
                inner.refresh();
                Ok(())
            }
            Err(error) => {
                inner.cfg.events.status(json!({ "leg": "relay", "status": "failed", "error": error.to_string() }));
                self.schedule_retry();
                Err(error)
            }
        }
    }

    async fn activate(&self) -> Result<(), RemoteError> {
        let settings = self.inner.cfg.settings.clone();
        self.inner.durable(move |_| settings.activate()).await?.map_err(|e| RemoteError::Failed(e.to_string()))
    }

    /// A damaged revocation record may have lost a revocation, and no older copy proves it did
    /// not. So every paired phone is revoked and must pair again: the pairing token, device and
    /// E2EE identities are replaced, which works offline and before any relay leg opens.
    async fn reset_pairing_after_lost_revocations(&self) -> Result<(), RemoteError> {
        let dir = self.inner.cfg.dir.clone();
        let roster = self.inner.roster().await?;
        let damaged = {
            let roster_repair = lock(&roster).repair_required();
            if roster_repair {
                true
            } else {
                let files = DeviceFiles::new(dir.clone());
                self.inner.durable(move |lane| files.queue_damaged(lane).unwrap_or(true)).await?
            }
        };
        if damaged {
            self.rotate_identities().await?;
        }
        Ok(())
    }

    /// New pairing token, device and E2EE identities, and the roster cleared (its controller keys
    /// are owed first, in the same write).
    async fn rotate_identities(&self) -> Result<(), RemoteError> {
        let dir = self.inner.cfg.dir.clone();
        let roster = self.inner.roster().await?;
        self.inner
            .durable(move |lane| -> Result<(), SecretError> {
                lock(&roster).clear(lane)?;
                rotate_pairing_token(lane, &dir)?;
                DeviceFiles::new(dir.clone()).rotate(lane)?;
                rotate_e2ee_identity(lane, &dir)?;
                Ok(())
            })
            .await??;
        // Rotating while off will not start a leg, so no later relay event will publish the empty roster.
        self.inner.refresh();
        self.inner.cfg.events.owed_access_changed();
        Ok(())
    }

    async fn bring_up(&self, relay_url: String) -> Result<(), RemoteError> {
        validated_relay_url(&relay_url).map_err(|e| RemoteError::Failed(e.to_string()))?;
        self.reset_pairing_after_lost_revocations().await?;
        let dir = self.inner.cfg.dir.clone();
        let (token, device, identity, native) = self
            .inner
            .durable(move |lane| -> Result<_, SecretError> {
                let token = load_or_create_pairing_token(lane, &dir)?;
                let device = DeviceFiles::new(dir.clone()).load_or_create(lane)?;
                let identity = load_or_create_e2ee_identity(lane, &dir)?;
                let native = NativePushStore::load(lane, &dir)?;
                Ok((token, device, identity, native))
            })
            .await??;
        let (events_tx, events_rx) = mpsc::channel(OUT_QUEUE);
        let (out_tx, out_rx) = mpsc::channel(OUT_QUEUE);
        let cancel = CancellationToken::new();
        let live = Arc::new(Live {
            identity: Arc::new(identity),
            pairing_token: token,
            device: device.clone(),
            controls: Arc::new(ControlRequests::default()),
            cancel: cancel.clone(),
            connection: Mutex::new(cancel.child_token()),
        });
        {
            let mut state = self.inner.state();
            state.live = Some(live.clone());
            state.native = Some(Arc::new(Mutex::new(native)));
            state.web = Some(RelayWebPush::new((*live.identity).clone()));
        }
        self.inner.cfg.link.set(Some(out_tx));
        let config = LegConfig::desktop(relay_url, device, MAX_WS_PAYLOAD_BYTES as usize);
        tokio::spawn(run_leg(config, events_tx, out_rx, cancel.clone()));
        let runtime = self.clone();
        tokio::spawn(async move { runtime.serve(live, events_rx).await });
        Ok(())
    }

    fn schedule_retry(&self) {
        let mut state = self.inner.state();
        if state.retry_cancel.is_some() || state.live.is_some() {
            return;
        }
        state.retry = if state.retry.is_zero() { RETRY_BASE } else { (state.retry * 2).min(RETRY_MAX) };
        let (delay, cancel) = (state.retry, CancellationToken::new());
        state.retry_cancel = Some(cancel.clone());
        drop(state);
        let runtime = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = cancel.cancelled() => {}
                () = mixdog_rt::time::sleep(delay) => {
                    lock(&runtime.inner.state).retry_cancel = None;
                    let _ = runtime.start(false).await;
                }
            }
        });
    }

    /// Switched off: no retry; the leg is closed (`before_close` has read its list one last time).
    pub async fn stop(&self) -> Result<(), RemoteError> {
        let _gate = self.inner.enter().await;
        if let Some(cancel) = self.inner.state().retry_cancel.take() {
            cancel.cancel();
        }
        if self.inner.state().live.is_some() {
            // The paired devices are remembered while the relay can still be asked.
            let _ = self.remember_clients().await;
        }
        self.inner.cfg.events.relay_closed();
        self.close_leg();
        self.inner.refresh();
        Ok(())
    }

    /// The runtime ends (core shutdown).
    pub async fn close(&self) {
        let _gate = self.inner.enter().await;
        if let Some(cancel) = self.inner.state().retry_cancel.take() {
            cancel.cancel();
        }
        self.inner.cfg.events.relay_closed();
        self.close_leg();
    }

    fn close_leg(&self) {
        let (live, peers, prompts) = {
            let mut state = self.inner.state();
            let live = state.live.take();
            state.connected = false;
            state.listed = false;
            state.online.clear();
            state.native = None;
            // A pairing prompt is answered through the registration and the leg it came on: with them gone no answer reaches the
            // relay, and a later leg (a rotated identity) is one the relay does not take the claim's answer from.
            state.claims = ClaimBindings::default();
            (live, state.table.close_all(), std::mem::take(&mut state.pending_claims))
        };
        for prompt in prompts.into_values() {
            prompt.cancel.cancel();
        }
        self.inner.link_up.send_replace(false);
        if let Some(live) = live {
            live.cancel.cancel();
            live.controls.reject_all(&ControlError::Failed("Relay client is closed.".into()));
        }
        self.inner.cfg.link.set(None);
        self.inner.bridge.close_all();
        for (peer, generation) in peers {
            self.inner.cfg.registry.detach_peer_in(generation, &peer);
        }
        self.inner.cfg.registry.detach_all_peers();
    }

    /// New pairing token, device and E2EE identities: every paired phone pairs again.
    pub async fn rotate(&self) -> Result<(), RemoteError> {
        {
            let _gate = self.inner.enter().await;
            self.start_gated(true).await?;
        }
        let _gate = self.inner.enter().await;
        self.inner.cfg.events.relay_closed();
        self.close_leg();
        self.rotate_identities().await?;
        self.start_gated(true).await?;
        Ok(())
    }

    // ---- settings -------------------------------------------------------------------------

    pub async fn set_enabled(&self, enabled: bool) -> Result<SettingsView, RemoteError> {
        let settings = self.inner.cfg.settings.clone();
        self.inner.durable(move |_| settings.set_enabled(enabled)).await?.map_err(|e| RemoteError::Failed(e.to_string()))?;
        if enabled {
            self.start(true).await?;
        } else {
            self.stop().await?;
        }
        self.inner.refresh();
        Ok(self.inner.cfg.settings.read())
    }

    pub async fn set_name(&self, name: &str) -> Result<SettingsView, RemoteError> {
        let settings = self.inner.cfg.settings.clone();
        let name = name.to_owned();
        let view = self.inner.durable(move |_| settings.set_name(&name)).await?.map_err(|e| RemoteError::Failed(e.to_string()))?;
        self.push_name();
        self.inner.refresh();
        Ok(view)
    }

    pub async fn set_client_alias(&self, client_id: &str, alias: &str) -> Result<(), RemoteError> {
        let settings = self.inner.cfg.settings.clone();
        let (id, alias) = (client_id.to_owned(), alias.to_owned());
        self.inner.durable(move |_| settings.set_device_alias(&id, &alias)).await?.map_err(|e| RemoteError::Failed(e.to_string()))?;
        self.inner.refresh();
        Ok(())
    }

    pub fn push_name(&self) {
        let name = self.inner.host_name();
        self.inner.cfg.link.send(&json!({ "type": "desktop-name", "name": name }));
    }

    // ---- the live relay -------------------------------------------------------------------

    async fn control(&self, kind: &str, payload: Map<String, Value>) -> Result<Value, RemoteError> {
        let live = self.inner.live()?;
        let link = self.inner.cfg.link.clone();
        live.controls.request(kind, payload, |envelope| link.send(&envelope)).await.map_err(RemoteError::from)
    }

    /// The relay's paired-device list; remembered with pending removals marked.
    pub async fn list_clients(&self) -> Result<Vec<Value>, RemoteError> {
        let rows = self.control("list-clients", Map::new()).await?;
        let listed = parse_client_list(&rows);
        {
            let mut state = self.inner.state();
            if state.live.is_some() && state.connected {
                state.listed = true;
                state.online = listed.iter().filter(|row| row.online).map(|row| row.id.clone()).collect();
            }
        }
        let remembered = listed.clone();
        self.inner.with_roster(move |roster, lane| roster.remember(lane, &remembered)).await??;
        // The section names the devices the relay just listed (a publish only when something changed).
        self.inner.refresh();
        let roster = self.inner.roster().await?;
        let pending = lock(&roster).pending();
        let marked = listed.into_iter().map(|row| ClientInfo { pending_removal: pending.contains(&row.id), ..row }).collect();
        Ok(self.inner.with_aliases(marked))
    }

    async fn remember_clients(&self) -> Result<(), RemoteError> {
        self.list_clients().await.map(|_| ())
    }

    /// Today's descriptor: `null` while the relay cannot be asked.
    pub async fn descriptor(&self) -> Result<Value, RemoteError> {
        let settings = self.inner.cfg.settings.read();
        if self.inner.state().live.is_none() {
            let roster = self.inner.roster().await?;
            let clients = self.inner.with_aliases(lock(&roster).list());
            return Ok(if settings.enabled { Value::Null } else { json!({ "relay": { "clientUrl": "", "token": "", "clients": clients }, "enabled": false }) });
        }
        let Ok(clients) = self.list_clients().await else { return Ok(Value::Null) };
        let live = self.inner.live()?;
        let answering = {
            let state = self.inner.state();
            state.connected && state.listed
        };
        let info = self.inner.info(&settings, true, answering, Some(&live), &clients);
        Ok(info)
    }

    /// The connection `holder` closed: a pairing view it carried is gone, released or not.
    pub fn connection_closed(&self, owner: u64) {
        self.inner.pair_effects_call(|code, fx| code.connection_closed(fx, owner));
    }

    /// `ensure` (default), `renew` or `release` the Settings › Connection pair code for the view of
    /// `owner`, the connection it came through; a caller with no connection is refused.
    pub async fn pair_code(&self, action: &str, owner: Option<PairOwner>) -> Result<Value, RemoteError> {
        self.pair_code_after(action, owner, self.start(true)).await
    }

    /// [`Self::pair_code`] with the startup it waits for given. The hold is taken (or renewed, or released) first, in one
    /// step under the same serialization as the owner's close cleanup, so the owner's connection must be open at that
    /// moment; nothing after the startup, whether it succeeded or failed, creates or revives a hold. A failed startup leaves
    /// the hold of a view that is still open: the leg that comes up later supplies the code (`on_connected`).
    pub async fn pair_code_after(
        &self,
        action: &str,
        owner: Option<PairOwner>,
        startup: impl std::future::Future<Output = Result<(), RemoteError>>,
    ) -> Result<Value, RemoteError> {
        let owner = owner.ok_or_else(|| RemoteError::Invalid("A pairing view needs a connection.".into()))?;
        let host = self.inner.host_name();
        if action == "release" {
            self.inner.pair_effects_call(|code, fx| code.release(fx, owner.id));
            return Ok(Value::Null);
        }
        let taken = self.inner.pair_effects_call(|code, fx| {
            let now = now_ms();
            if action == "renew" { code.renew(fx, &host, now, &owner) } else { code.want(fx, &host, now, &owner) }
        });
        taken.map_err(|NotHeld| RemoteError::Invalid("This pairing view's connection has closed or holds no code.".into()))?;
        startup.await?;
        if self.inner.state().live.is_none() {
            return Ok(Value::Null);
        }
        // A relay that issues no codes (refused, or silent past the timeout) is `{unsupported: true}`, as Node's `ensure` said.
        if self.inner.state().pair_code.unsupported() {
            return Ok(json!({ "unsupported": true }));
        }
        let held = self.inner.state().pair_code.current().cloned();
        Ok(PairCodeView::to_value(held.as_ref()))
    }

    /// Unpairs a device. Recorded before the relay is asked, and in force at once: until the relay
    /// confirms it the device stays unpaired, and each (re)connection retries it.
    pub async fn revoke_client(&self, client_id: &str) -> Result<Value, RemoteError> {
        if !is_credential_id(client_id) {
            return Err(RemoteError::Invalid("Invalid remote client id.".into()));
        }
        // `desktop-service.ts:683`: `await leg.start(true)` bare, so a leg that cannot start fails the unpair.
        self.start(true).await?;
        let id = client_id.to_owned();
        if self.inner.state().live.is_none() {
            // Off: forget it now, tell the relay on the next enable.
            if !self.inner.cfg.settings.disabled() {
                return Ok(Value::Null);
            }
            let queued = id.clone();
            self.inner.with_roster(move |roster, lane| roster.queue_revoke(lane, &queued)).await??;
            self.inner.cfg.events.owed_access_changed();
            self.inner.refresh();
            return self.descriptor().await;
        }
        let queued = id.clone();
        let recorded = self.inner.with_roster(move |roster, lane| roster.queue_revoke(lane, &queued).map(|()| roster.revocation(&queued))).await;
        self.drop_credential(client_id);
        // A queued removal is already in force, even if the relay never answers.
        self.inner.refresh();
        let sent = self.control("revoke-client", revoke_payload(client_id)).await;
        self.inner.cfg.events.owed_access_changed();
        if let (Ok(Ok(Some(revocation))), Ok(_)) = (&recorded, &sent) {
            let (applied, revocation) = (id.clone(), *revocation);
            self.inner.with_roster(move |roster, lane| roster.applied(lane, &applied, revocation)).await??;
        }
        if sent.is_ok() {
            self.forget_device(client_id).await;
        }
        sent?;
        self.inner.refresh();
        self.descriptor().await
    }

    /// Every live connection of an unpaired credential loses its grants and screen access now, and is closed: the unpair does not
    /// wait on a relay that is unreachable, refuses it or does not act on it (Node left the connection to the relay's 4003).
    fn drop_credential(&self, credential_id: &str) {
        let peers = self.inner.state().table.revoke(credential_id);
        // The table's revoke has set the capability every media delivery of these clients is committed under (relay lane and direct
        // transport alike) and published its end: nothing new is committed from here on, and every wait made under it (a pump parked
        // for room, a delivery queued in a direct session) is released by that event.
        for (peer, generation) in &peers {
            self.inner.cfg.registry.revoke_screen_in(*generation, peer);
            // A live-view message half in the peer's transport stream cannot be finished: that session ends now.
            let session = self.inner.state().table.transport(peer, *generation);
            if let Some(session) = session {
                session.view_revoked();
            }
        }
        self.inner.cfg.events.device_unpaired(credential_id);
        for (peer, generation) in peers {
            self.close_client(&peer, generation, UNPAIRED_CLOSE);
        }
    }

    /// The relay confirmed an unpair: the device's push registrations and notification preferences go with its credential
    /// (`forgetClient`: the Web Push store, the native store, the preferences).
    async fn forget_device(&self, credential_id: &str) {
        let id = credential_id.to_owned();
        let native = self.inner.state().native.clone();
        if let Some(store) = native {
            let id = id.clone();
            let _ = self.inner.durable(move |lane| lock(&store).remove_by_client(lane, &id)).await;
        }
        if let Ok(store) = self.legacy_push() {
            let _ = self.inner.durable(move |lane| store.remove_by_client(lane, &id)).await;
        }
        self.inner.cfg.events.device_forgotten(credential_id).await;
    }

    /// Revocations queued while access was off or the relay down, applied once the relay answers.
    async fn drain_pending_revokes(&self) {
        for _attempt in 0..80 {
            let Ok(roster) = self.inner.roster().await else { return };
            if lock(&roster).pending().is_empty() {
                return;
            }
            if self.inner.state().live.is_none() || self.list_clients().await.is_err() {
                mixdog_rt::time::sleep(Duration::from_millis(250)).await;
                continue;
            }
            let queued = lock(&roster).pending();
            for id in queued {
                // Checked right before the send: an entry withdrawn meanwhile is not sent.
                let Some(revocation) = lock(&roster).revocation(&id) else { continue };
                if self.control("revoke-client", revoke_payload(&id)).await.is_ok() {
                    self.forget_device(&id).await;
                    let applied = id.clone();
                    let _ = self.inner.with_roster(move |roster, lane| roster.applied(lane, &applied, revocation)).await;
                }
            }
            self.inner.refresh();
            return;
        }
    }

    /// System resume: the socket is likely half-dead after sleep. The leg is redialed once, from
    /// the first retry delay.
    pub async fn resume(&self) -> Result<(), RemoteError> {
        let live = self.inner.state().live.clone();
        let Some(live) = live else { return self.start(false).await };
        live.cancel.cancel();
        let _gate = self.inner.enter().await;
        self.close_leg();
        self.start_gated(false).await
    }

    /// The OS is about to sleep: nothing the relay client timed before this point can be trusted
    /// afterwards. The leg closes without error spam; `resume` brings it back.
    pub fn suspend(&self) {
        self.inner.ice.invalidate();
        self.inner.media_lane.destroy_all();
        self.close_leg();
        self.inner.refresh();
    }

    // ---- claims ---------------------------------------------------------------------------

    /// The window answered an approval prompt. False when no such prompt is open.
    pub async fn resolve_claim(&self, claim_id: &str, approved: bool) -> Result<bool, RemoteError> {
        let Some(pending) = self.inner.drop_claim(claim_id) else { return Ok(false) };
        pending.cancel.cancel();
        let live = self.inner.live().ok();
        let approved = approved && live.is_some();
        let (answer, client) = {
            let state = self.inner.state();
            let material = live.as_ref().map(|l| l.identity.pairing());
            let answer = match material {
                Some(material) => state.claims.answer(claim_id, approved, &material),
                None => crate::clients::claims::deny(claim_id),
            };
            (answer, state.claims.client_of(claim_id).map(str::to_owned))
        };
        let approving = answer.get("type").and_then(Value::as_str) == Some("claim-approve");
        if approving && let Some(client) = client {
            // Approving the device again is an explicit re-pair: an unpair still queued for it is
            // withdrawn (the next drain would revoke the new pairing), before the approval leaves, so
            // the device's first connection is not refused as unpaired.
            let _ = self.inner.with_roster(move |roster, lane| roster.repaired(lane, &client)).await;
        }
        let sent = self.inner.cfg.link.send(&answer);
        self.inner.refresh();
        if approving && sent && self.list_clients().await.is_err() {
            // Leave the roster unmarked so the next state read retries the listing.
            self.inner.state().listed = false;
            self.inner.refresh();
        }
        Ok(true)
    }

    fn open_claim(&self, request: ClaimRequest) {
        let now = now_ms();
        let expires_at = request.expires_at.min(now + CLAIM_TIMEOUT_MS);
        let request = ClaimRequest { expires_at, ..request };
        let cancel = CancellationToken::new();
        let replaced: Vec<PendingClaim> = {
            let mut state = self.inner.state();
            // One container can have only one live prompt: a newer request replaces an older key
            // its reloaded page can no longer use.
            let stale: Vec<String> = state.pending_claims.iter().filter(|(_, p)| p.request.client_id == request.client_id).map(|(id, _)| id.clone()).collect();
            let replaced = stale.iter().filter_map(|id| state.pending_claims.remove(id)).collect();
            state.pending_claims.insert(request.claim_id.clone(), PendingClaim { request: request.clone(), cancel: cancel.clone() });
            replaced
        };
        for old in replaced {
            old.cancel.cancel();
            self.inner.cfg.link.send(&crate::clients::claims::deny(&old.request.claim_id));
        }
        let runtime = self.clone();
        let (claim_id, wait) = (request.claim_id, Duration::from_millis(expires_at.saturating_sub(now)));
        tokio::spawn(async move {
            tokio::select! {
                () = cancel.cancelled() => {}
                () = mixdog_rt::time::sleep(wait) => { let _ = runtime.resolve_claim(&claim_id, false).await; }
            }
        });
        self.inner.refresh();
    }

    // ---- controller keys ------------------------------------------------------------------

    /// A paired connection's key delivery; rejects anything else.
    pub async fn deliver_controller_key(&self, credential_id: &str, public_key: &str) -> Result<bool, RemoteError> {
        if credential_id.is_empty() {
            return Err(RemoteError::Invalid("This connection has no paired device identity.".into()));
        }
        let roster = self.inner.roster().await?;
        if lock(&roster).pending().iter().any(|id| id == credential_id) {
            return Err(RemoteError::Invalid("This device is no longer paired.".into()));
        }
        if !crate::identity::roster::is_controller_key(public_key) {
            return Err(RemoteError::Invalid("The controller key is invalid.".into()));
        }
        let (id, key) = (credential_id.to_owned(), public_key.to_owned());
        self.inner.with_roster(move |roster, lane| roster.set_controller_key(lane, &id, &key)).await??;
        self.inner.cfg.events.controller_key_delivered(public_key);
        self.inner.refresh();
        Ok(true)
    }

    pub async fn controller_keys(&self) -> Result<Vec<ControllerKeyRecord>, RemoteError> {
        let roster = self.inner.roster().await?;
        let keys = lock(&roster).controller_keys();
        Ok(keys)
    }

    pub async fn owed_controller_keys(&self) -> Result<OwedAccess, RemoteError> {
        let roster = self.inner.roster().await?;
        let owed = lock(&roster).owed_access();
        Ok(owed)
    }

    /// The desktop app took these over durably.
    pub async fn settle_owed(&self, keys: Vec<String>, unknown: u64) -> Result<(), RemoteError> {
        self.inner.with_roster(move |roster, lane| roster.settle_owed_access(lane, &keys, unknown)).await??;
        self.inner.refresh();
        Ok(())
    }

    // ---- native push ----------------------------------------------------------------------

    pub fn native_platforms(&self) -> Vec<NativePlatform> {
        self.inner.state().caps.native_platforms().to_vec()
    }

    pub async fn register_native_push(&self, client_id: &str, input: &Value) -> Result<bool, RemoteError> {
        let store = lock(&self.inner.state).native.clone().ok_or_else(|| RemoteError::Invalid("Native push is unavailable on this connection.".into()))?;
        let platforms = self.native_platforms();
        let platform_ok = input.get("platform").and_then(Value::as_str).is_some_and(|p| platforms.iter().any(|known| known.name() == p));
        if !platform_ok {
            return Err(RemoteError::Invalid("Native push is unavailable for this platform.".into()));
        }
        let id = client_id.to_owned();
        let value = input.clone();
        let result = self
            .inner
            .durable(move |lane| {
                let input = NativePushInput {
                    client_id: &id,
                    platform: value.get("platform").unwrap_or(&Value::Null),
                    token: value.get("token").unwrap_or(&Value::Null),
                    public_key: value.get("publicKey").unwrap_or(&Value::Null),
                    sandbox: value.get("sandbox"),
                };
                lock(&store).register(lane, &input, registered_at_ms())
            })
            .await;
        let row = result?;
        let envelope = {
            let state = self.inner.state();
            row.as_ref().ok().and_then(|row| bind_envelope(row, &state.caps))
        };
        let row = row.map_err(|e| RemoteError::Invalid(e.to_string()))?;
        self.inner.refresh();
        if let Some(envelope) = envelope {
            self.inner.cfg.link.send(&envelope);
        }
        let _: NativePushSubscription = row;
        Ok(true)
    }

    pub async fn remove_native_push(&self, client_id: &str, token: Option<&str>) -> Result<bool, RemoteError> {
        let store = lock(&self.inner.state).native.clone().ok_or_else(|| RemoteError::Invalid("Native push is unavailable on this connection.".into()))?;
        let (id, token) = (client_id.to_owned(), token.map(str::to_owned));
        let removed = self.inner.durable(move |lane| lock(&store).remove(lane, &id, token.as_deref())).await?;
        let removed = removed?;
        self.inner.refresh();
        for row in &removed {
            self.inner.cfg.link.send(&unbind_envelope(row));
        }
        Ok(!removed.is_empty())
    }

    // ---- delivery (push-notifier.ts sendPush) ------------------------------------------------

    /// Whether this PC has an open relay leg.
    pub fn is_connected(&self) -> bool {
        self.inner.state().connected
    }

    /// [`is_connected`](Self::is_connected) as a value that announces its changes: the leg opening,
    /// being lost or closed.
    pub fn watch_connected(&self) -> tokio::sync::watch::Receiver<bool> {
        self.inner.link_up.subscribe()
    }

    /// This PC's relay device id (the `/d/<deviceId>/` route); empty while the relay is off.
    pub fn host_id(&self) -> String {
        self.inner.state().live.as_ref().map(|live| live.device.device_id.clone()).unwrap_or_default()
    }

    /// The client ids (paired credentials) of every phone that is not awaiting removal; empty
    /// until the roster has loaded (`prepare`).
    pub fn paired_devices(&self) -> Vec<String> {
        self.inner.roster.get().map(|roster| lock(roster).list().into_iter().filter(|row| !row.pending_removal).map(|row| row.id).collect()).unwrap_or_default()
    }

    /// The paired devices with their roster rows (`id`, `browser`, `created_at`, ...), without
    /// those pending removal. Empty until `prepare()` has loaded the roster.
    pub fn paired_clients(&self) -> Vec<ClientInfo> {
        self.inner.roster.get().map(|roster| lock(roster).list().into_iter().filter(|row| !row.pending_removal).collect()).unwrap_or_default()
    }

    /// Whether an attached connection of the paired credential `client_id` is painting
    /// `thread_id`: the question of native and relay Web Push, which are keyed by credential
    /// (`remote-relay-session-wiring.ts:146`). The phone states it with
    /// `ui/screenSessions/changed`, which the core records in the registry.
    pub fn is_credential_foreground(&self, client_id: &str, thread_id: &str) -> bool {
        self.inner.cfg.registry.credential_shows(client_id, thread_id)
    }

    /// Whether an attached connection that reported `browser_id` is painting `thread_id`: the
    /// question of direct Web Push, which is keyed by the browser id (`:159-160`). A phone's
    /// report never answers for a credential.
    pub fn is_browser_foreground(&self, browser_id: &str, thread_id: &str) -> bool {
        self.inner.cfg.registry.browser_shows(browser_id, thread_id)
    }

    /// Delivers one notification the engine decided on to one paired device, over every path
    /// that device registered: relay-owned Web Push, native push, and the PC-signed legacy
    /// subscription (only for a browser that holds no relay association). `Err` is the sentence
    /// shown to the user when nothing was handed over.
    pub async fn deliver_push(&self, push: &PushDelivery) -> Result<(), String> {
        let host_id = mixdog_js::slice_utf16(&push.host_id, 64);
        let payload = push_payload(push, &host_id);
        let mut tally = PushTally::default();
        let (relay_targets, all_targets, native_rows, connected) = {
            let state = self.inner.state();
            let web = state.web.as_ref().filter(|_| state.caps.web_push());
            let all: Vec<WebPushTarget> = web.map(|w| w.targets().to_vec()).unwrap_or_default();
            let mine = all.iter().filter(|t| t.client_id == push.device_id).cloned().collect::<Vec<_>>();
            let native = state.native.as_ref().map(|s| lock(s).list().to_vec()).unwrap_or_default();
            (mine, all, native, state.connected)
        };
        self.push_relay_web(&relay_targets, &payload, &mut tally);
        self.push_native(push, &host_id, &native_rows, connected, &mut tally);
        self.push_legacy(push, &payload, &all_targets, &mut tally).await;
        if tally.sent > 0 {
            return Ok(());
        }
        // Nothing was handed over. A native push whose encryption failed adds no failure of its own (Node's `deliverNative` lets it
        // reject unseen), so it reads as the relay not taking it.
        match tally.failures.into_iter().next() {
            Some(first) => Err(first),
            None if tally.targets == 0 => Err(PUSH_NOT_ALLOWED.into()),
            None => Err(RELAY_UNAVAILABLE.into()),
        }
    }

    fn push_relay_web(&self, targets: &[WebPushTarget], payload: &str, tally: &mut PushTally) {
        tally.targets += targets.len();
        for target in targets {
            match encrypt_for_target(target, payload.as_bytes()) {
                Err(_) => tally.failures.push("The browser’s subscription keys are invalid.".into()),
                Ok(body) => tally.record_send(self.inner.cfg.link.send(&RelayWebPush::send_envelope(target, &body))),
            }
        }
    }

    fn push_native(&self, push: &PushDelivery, host_id: &str, rows: &[NativePushSubscription], connected: bool, tally: &mut PushTally) {
        let reason = push.reason;
        for row in rows.iter().filter(|row| row.client_id == push.device_id) {
            tally.targets += 1;
            let body = if reason == Reason::TurnFailed && push.body.is_empty() { TURN_FAILED_TEXT } else { push.body.as_str() };
            let (title, body) = NativePushContent::clip(&push.title, body);
            let content = NativePushContent {
                title,
                body,
                session_id: push.session_id.clone(),
                reason,
                approval_id: push.approval.as_ref().map(|(id, _)| id.clone()),
                allow_once: push.approval.as_ref().filter(|(_, allow)| *allow).map(|_| true),
                host_id: (!host_id.is_empty()).then(|| host_id.to_owned()),
            };
            let Ok(mx) = encrypt_native_push_fresh(&row.public_key, &content) else { continue };
            let message = json!({
                "platform": row.platform, "token": row.token, "sandbox": row.sandbox, "mx": mx,
                "reason": reason.for_relay(), "collapseKey": collapse_key(&push.session_id, reason),
            });
            let envelope = {
                let state = self.inner.state();
                crate::push::native::send_envelope(&row.platform, &message, &state.caps, connected)
            };
            tally.record_send(envelope.is_some_and(|envelope| self.inner.cfg.link.send(&envelope)));
        }
    }

    /// The legacy subscription is dropped from the direct path once that same browser holds a relay association, or its endpoint is one.
    async fn push_legacy(&self, push: &PushDelivery, payload: &str, all_targets: &[WebPushTarget], tally: &mut PushTally) {
        if self.legacy_push().is_ok() {
            let listed = self.inner.durable({
                let store = crate::push::legacy::LegacyPushStore::new(&self.inner.cfg.dir);
                move |lane| store.list(lane).and_then(|rows| store.keys(lane).map(|keys| (rows, keys)))
            });
            let listed = listed.await;
            // A list that never ran is a failure to deliver, not a PC with no legacy browsers.
            if let Err(error) = &listed {
                tally.failures.push(error.to_string());
            }
            if let Ok(Ok((rows, keys))) = listed {
                let browsers: std::collections::HashSet<&str> = all_targets.iter().map(|t| t.client_id.as_str()).collect();
                let endpoints: std::collections::HashSet<&str> = all_targets.iter().map(|t| t.endpoint.as_str()).collect();
                let paired: std::collections::HashSet<String> = self.paired_devices().into_iter().collect();
                let poster = crate::push::legacy::ReqwestPoster::new();
                for (at, row) in rows.iter().enumerate().filter(|(_, row)| row.client_id == push.device_id) {
                    if endpoints.contains(row.endpoint.as_str()) || (!row.client_id.is_empty() && browsers.contains(row.client_id.as_str())) {
                        continue;
                    }
                    // A browser paired again keeps its endpoint: it hears through its latest registration by a device still paired.
                    if rows[at + 1..]
                        .iter()
                        .any(|later| later.endpoint == row.endpoint && later.client_id != row.client_id && paired.contains(&later.client_id))
                    {
                        continue;
                    }
                    tally.targets += 1;
                    let result = crate::push::legacy::send_web_push(&poster, row, payload, &keys, now_ms()).await;
                    if result.expired {
                        tally.failures.push("The push service no longer accepts this browser’s subscription.".into());
                        let (store, endpoint) = (crate::push::legacy::LegacyPushStore::new(&self.inner.cfg.dir), row.endpoint.clone());
                        let _ = self.inner.durable(move |lane| store.remove(lane, &endpoint)).await;
                    } else if result.status_code >= 400 || result.error.is_some() {
                        let why = result.error.unwrap_or_else(|| result.status_code.to_string());
                        tally.failures.push(format!("The push service refused it ({why})."));
                    } else {
                        tally.sent += 1;
                    }
                }
            }
        }
    }

    // ---- PC-signed Web Push (remote-push-methods.ts) ---------------------------------------

    /// The store of this PC's own VAPID identity and browsers; present while the relay runs
    /// (`requiredPush()` throws otherwise).
    fn legacy_push(&self) -> Result<crate::push::legacy::LegacyPushStore, RemoteError> {
        if self.inner.state().live.is_none() {
            return Err(RemoteError::Invalid("Push notifications are unavailable on this connection.".into()));
        }
        Ok(crate::push::legacy::LegacyPushStore::new(&self.inner.cfg.dir))
    }

    fn legacy_error(error: crate::push::legacy::LegacyPushError) -> RemoteError {
        match error {
            crate::push::legacy::LegacyPushError::Invalid(message) => RemoteError::Invalid(message),
            crate::push::legacy::LegacyPushError::Store(error) => RemoteError::Failed(error.to_string()),
        }
    }

    /// The applicationServerKey a browser subscribes with; minted on first ask.
    pub async fn push_public_key(&self) -> Result<String, RemoteError> {
        let store = self.legacy_push()?;
        self.inner.durable(move |lane| store.public_key(lane)).await?.map_err(|e| RemoteError::Failed(e.to_string()))
    }

    /// Where push is available, a caller with no paired device (`credential` empty) is refused.
    fn paired_push(credential: &str) -> Result<(), RemoteError> {
        if credential.is_empty() {
            return Err(RemoteError::Invalid("Push notifications need a paired client.".into()));
        }
        Ok(())
    }

    /// The browser subscription of the paired device `credential` (the caller's authenticated one): the row is that credential's,
    /// whatever `clientId` the input names, and replaces only that credential's earlier row.
    pub async fn register_push_subscription(&self, credential: &str, input: &Value) -> Result<bool, RemoteError> {
        let store = self.legacy_push()?;
        Self::paired_push(credential)?;
        let mut input = input.clone();
        if let Some(record) = input.as_object_mut() {
            record.insert("clientId".into(), Value::String(credential.to_owned()));
        }
        self.inner.durable(move |lane| store.register(lane, &input, now_ms())).await?.map_err(Self::legacy_error)?;
        Ok(true)
    }

    /// Removes the subscription of `endpoint` the paired device `credential` registered; another device's is untouched.
    pub async fn remove_push_subscription(&self, credential: &str, endpoint: &Value) -> Result<bool, RemoteError> {
        let store = self.legacy_push()?;
        Self::paired_push(credential)?;
        let endpoint = crate::push::legacy::required_string(Some(endpoint), "endpoint").map_err(Self::legacy_error)?;
        let credential = credential.to_owned();
        self.inner.durable(move |lane| store.remove_of(lane, &credential, &endpoint)).await?.map_err(|e| RemoteError::Failed(e.to_string()))
    }

    // ---- the leg's event loop ---------------------------------------------------------------

    async fn serve(&self, live: Arc<Live>, mut events: mpsc::Receiver<LegEvent>) {
        loop {
            let event = tokio::select! {
                () = live.cancel.cancelled() => return,
                event = events.recv() => match event { Some(event) => event, None => return },
            };
            match event {
                LegEvent::Open => self.on_open(&live).await,
                LegEvent::Lost { .. } => self.on_lost(&live),
                LegEvent::Raw(_) => {}
                LegEvent::Inbound(inbound) => self.on_inbound(&live, inbound).await,
            }
        }
    }

    async fn on_open(&self, live: &Arc<Live>) {
        let name = self.inner.host_name();
        {
            let mut state = self.inner.state();
            // Nothing the previous leg declared survives into this one.
            state.caps.reset();
            state.connected = true;
            state.listed = false;
            state.online.clear();
            if let Some(web) = state.web.as_mut() {
                web.reset();
            }
        }
        self.inner.link_up.send_replace(true);
        let version = self.inner.cfg.app_version.as_ref().map(|(v, r)| (v.as_str(), r.as_deref()));
        for frame in open_envelopes(&name, version, &live.pairing_token) {
            self.inner.cfg.link.send(&frame);
        }
        // A fresh leg holds no code of ours: ask for a new one if the screen is open.
        let now = now_ms();
        self.inner.pair_effects_call(|code, fx| code.on_connected(fx, &name, now));
        self.inner.refresh();
        let runtime = self.clone();
        let cancel = live.cancel.clone();
        // The receive loop must remain free to settle these requests. Draining already lists when there
        // are queued revocations; otherwise seed the roster and publish the ready descriptor here.
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                () = async {
                    runtime.drain_pending_revokes().await;
                    runtime.list_if_unanswered().await;
                } => {}
            }
        });
        // An exchange the relay leaves unanswered holds the drain no longer than this connection; what is still queued is the
        // next open's.
        let (runtime, connection, leg) = (self.clone(), live.cancel.child_token(), live.clone());
        *lock(&live.connection) = connection.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = connection.cancelled() => {}
                () = runtime.drain_device_revocations(&leg) => {}
            }
        });
    }

    /// Deletes at the relay the registrations a rotation replaced (`createRevocationDrain`): each queued identity but the live one
    /// asks for its own deletion on a leg of its own, which ends its pairing token, its paired browsers and their push
    /// subscriptions, and one the relay confirmed leaves the queue. A queue that cannot be read waits for the next leg (a damaged
    /// one is answered by the pairing reset before a leg opens).
    async fn drain_device_revocations(&self, live: &Live) {
        let Ok(_draining) = self.inner.device_drain.acquire().await else { return };
        let Some(relay_url) = self.inner.cfg.relay_url.clone() else { return };
        let dir = self.inner.cfg.dir.clone();
        let Ok(Ok(queued)) = self.inner.durable(move |lane| DeviceFiles::new(dir).load_queue(lane)).await else { return };
        for identity in queued.into_iter().filter(|identity| identity.device_id != live.device.device_id) {
            if revoke_registration(&relay_url, &identity, MAX_WS_PAYLOAD_BYTES as usize).await {
                let dir = self.inner.cfg.dir.clone();
                let _ = self.inner.durable(move |lane| DeviceFiles::new(dir).remove_queued(lane, &identity.device_id)).await;
            }
        }
    }

    fn on_lost(&self, live: &Arc<Live>) {
        lock(&live.connection).cancel();
        let peers = {
            let mut state = self.inner.state();
            state.connected = false;
            state.listed = false;
            state.online.clear();
            state.table.close_all()
        };
        self.inner.link_up.send_replace(false);
        live.controls.reject_all(&ControlError::Failed("Relay disconnected.".into()));
        self.inner.media_lane.destroy_all();
        self.inner.bridge.close_all();
        for (peer, generation) in peers {
            self.inner.cfg.registry.detach_peer_in(generation, &peer);
        }
        self.inner.refresh();
    }

    async fn on_inbound(&self, live: &Arc<Live>, inbound: Inbound) {
        match inbound {
            Inbound::Capabilities(envelope) => {
                let (update, bindings) = {
                    let mut state = self.inner.state();
                    let update = state.caps.handle(&envelope);
                    let bindings: Vec<Value> = if update.rebind_native_push {
                        state.native.as_ref().map(|s| lock(s).list().iter().filter_map(|row| bind_envelope(row, &state.caps)).collect()).unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    (update, bindings)
                };
                let _ = update;
                for envelope in bindings {
                    self.inner.cfg.link.send(&envelope);
                }
            }
            Inbound::ControlAnswer(envelope) => live.controls.settle(&envelope),
            Inbound::PairCode(envelope) => {
                let now = now_ms();
                self.inner.pair_effects_call(|code, fx| {
                    if envelope.get("type").and_then(Value::as_str) == Some("pair-code-used") {
                        code.on_used(fx, &envelope);
                    } else {
                        code.on_issued(fx, &envelope, now);
                    }
                });
            }
            Inbound::ClientClaim(envelope) => {
                let step = self.inner.state().claims.deliver(&envelope, now_ms());
                match step {
                    ClaimStep::Ignore => {}
                    ClaimStep::Conflict(deny) => {
                        // The conflicting delivery denies the first claim too.
                        let claim_id = envelope.get("claimId").and_then(Value::as_str).unwrap_or_default().to_owned();
                        if let Some(pending) = self.inner.drop_claim(&claim_id) {
                            pending.cancel.cancel();
                        }
                        self.inner.cfg.link.send(&deny);
                        self.inner.refresh();
                    }
                    ClaimStep::Ask(request) => self.open_claim(request),
                }
            }
            Inbound::ClientOpen { client_id, credential_id } => self.on_client_open(&client_id, &credential_id).await,
            // The relay names the id alone, and in order: what it closes is the open the id holds now. This is the one place the
            // current generation is taken rather than carried: the relay's `client-close` / `client-open` / `close-client` messages
            // name no open, so the wire cannot say which one is meant (an inherited limit of the protocol, unchanged from Node).
            Inbound::ClientClose { client_id, code, reason } => {
                self.inner.cfg.events.phone_left(&client_id, code, &reason);
                let generation = self.inner.state().table.generation_of(&client_id);
                if let Some(generation) = generation {
                    self.close_client_quietly(&client_id, generation);
                }
            }
            Inbound::Frame { client_id, payload } => self.on_frame(live, &client_id, payload).await,
            Inbound::FrameTooLarge(envelope) => self.on_frame_too_large(&envelope).await,
            Inbound::NativePushResult(result) => {
                if let Some(token) = invalid_token_of(&result).map(str::to_owned) {
                    let store = lock(&self.inner.state).native.clone();
                    if let Some(store) = store {
                        // A lane that refuses the job leaves the dead token in place; the next
                        // refusal from the push service names it again.
                        let _ = self.inner.durable(move |lane| lock(&store).remove_token(lane, &token)).await;
                    }
                }
            }
            Inbound::WebPushSubscriptions(envelope) => {
                let replies = {
                    let mut state = self.inner.state();
                    let offers = state.caps.web_push();
                    state.web.as_mut().map(|web| web.update(&envelope, offers).0).unwrap_or_default()
                };
                for reply in replies {
                    self.inner.cfg.link.send(&reply);
                }
            }
            // Media and the phone ICE are served by their own modules over the same leg; the
            // envelopes are theirs. A Web Push result only feeds diagnostics, which are not shown.
            Inbound::Media(envelope) => self.on_media(&envelope),
            Inbound::WebPushResult(_) | Inbound::Ignored => {}
        }
    }

    async fn on_frame_too_large(&self, envelope: &Value) {
        let (bytes, limit) = (positive_size(envelope.get("bytes")), positive_size(envelope.get("limit")));
        if let Some(limit) = limit {
            self.inner.state().caps.learn_refused_limit(limit);
        }
        // Named: only the phone whose reply was refused is told, as an event of its own channel (it fails what waits for that
        // reply). Unattributed: no phone is told (a sibling would see another client's refusal); it is logged and the windows
        // show it (`remote-relay-inbound.ts`).
        if let Some(peer_id) = envelope.get("clientId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
            let frame = Frame::Text(relay_payload_rejected_frame(bytes, limit).to_string());
            let generation = self.inner.state().table.generation_of(peer_id);
            if let Some(generation) = generation {
                RuntimeSink { inner: self.inner.clone() }.deliver(ToPhone::Frame { peer_id: peer_id.to_owned(), generation, frame }).await;
            }
        } else {
            tracing::error!(
                "[mixdog-remote] relay refused an oversize frame bytes={} limit={} (no client attributed)",
                bytes.map_or_else(|| "unknown".to_owned(), |b| b.to_string()),
                limit.map_or_else(|| "unknown".to_owned(), |l| l.to_string()),
            );
            self.inner.cfg.events.relay_payload_refused(bytes, limit);
        }
    }

    /// A `media-*` envelope of the relay's HTTP media lane.
    fn on_media(&self, envelope: &Value) {
        use crate::media::{MediaCommand, MediaSession};
        match crate::media::route_media_envelope(envelope) {
            MediaCommand::Serve(request) => {
                let grant = self.inner.state().table.media_grant(&request.sid);
                let session = match grant {
                    Some(grant) => MediaSession { media_key: grant.key, device: grant.device, revocation: grant.revocation },
                    None => MediaSession { media_key: None, device: None, revocation: Default::default() },
                };
                let inner = self.inner.clone();
                tokio::spawn(async move { inner.media_lane.serve(request, session).await });
            }
            MediaCommand::Abort(id) => self.inner.media_lane.abort(&id),
            MediaCommand::Pause { id, paused } => self.inner.media_lane.set_paused(&id, paused),
            MediaCommand::Ignored => {}
        }
    }

    async fn on_client_open(&self, client_id: &str, credential_id: &str) {
        let roster = self.inner.roster().await.ok();
        // A repeated open of one id retires the first: its bridged socket and registry peer would otherwise keep running beside the new
        // client (the table ends the first's transport session itself).
        let (text, challenge, retired, generation) = {
            let mut state = self.inner.state();
            let retired = state.table.generation_of(client_id);
            if let Some(generation) = retired {
                self.inner.bridge.close_peer(client_id, generation);
            }
            // The core owns the peers, so the transport is always on offer. Not on the relay's word that it carries binary frames
            // (every relay does): the offer is what puts the handshake transcript in `e2ee-ready`, and that word is unauthenticated.
            let text = state.table.open(client_id, credential_id, &challenge_flags(true, true, true));
            (text, state.table.challenge_of(client_id), retired, state.table.generation_of(client_id))
        };
        if let Some(generation) = retired {
            self.inner.cfg.registry.detach_peer_in(generation, client_id);
        }
        let (Some(text), Some(generation)) = (text, generation) else {
            self.inner.cfg.link.send(&json!({ "type": "close-client", "clientId": client_id, "reason": "remote client limit reached" }));
            return;
        };
        // Every pairing shares the E2EE secret, so the device is the credential the relay names: none (no relay admits a phone
        // without one) or one whose unpair is recorded is refused here, whatever the relay did with the unpair. Read once the open
        // is in the table: an unpair recorded after this read finds the client there and closes it.
        let unpaired = credential_id.is_empty() || roster.is_some_and(|roster| lock(&roster).pending().iter().any(|id| id == credential_id));
        if unpaired {
            return self.close_client(client_id, generation, UNPAIRED_CLOSE);
        }
        self.inner.cfg.link.send(&json_frame(client_id, &text));
        if let Some(challenge) = challenge {
            self.arm_handshake_deadline(client_id, challenge);
        }
        // Fetched while the phone answers the challenge: a set in hand when the session opens lets its first offer go ahead of
        // its records.
        let runtime = self.clone();
        tokio::spawn(async move {
            runtime.resolve_ice().await;
        });
    }

    /// Node closes a client whose end-to-end handshake has not finished in 10 s (`remote-relay-clients.ts` `E2EE_HANDSHAKE_TIMEOUT_MS`),
    /// so a phone that opens and never answers does not hold one of the 64 places.
    fn arm_handshake_deadline(&self, client_id: &str, challenge: String) {
        let timeout = self.inner.state().handshake_timeout;
        let (runtime, client_id) = (self.clone(), client_id.to_owned());
        tokio::spawn(async move {
            // `handshakeTimer.unref()` in Node.
            mixdog_rt::time::sleep_unrefed(timeout).await;
            // One step under the table lock: a new open of the id takes the same lock, so it either comes first (the challenge no
            // longer matches, nothing happens) or after the whole close.
            let closed = {
                let mut state = runtime.inner.state();
                let closed = state.table.close_if_pending(&client_id, &challenge);
                if let Some(generation) = closed {
                    runtime.inner.bridge.close_peer(&client_id, generation);
                    runtime.inner.cfg.link.send(&json!({ "type": "close-client", "clientId": client_id, "reason": "relay encryption handshake timed out" }));
                }
                closed
            };
            if let Some(generation) = closed {
                runtime.inner.cfg.registry.detach_peer_in(generation, &client_id);
            }
        });
    }

    async fn on_frame(&self, live: &Arc<Live>, client_id: &str, payload: Payload) {
        let host = self.inner.host_name();
        let routing = Map::new();
        // The open this frame is for is fixed with the frame: everything done for it below belongs to that open.
        let (received, generation) = {
            let mut state = self.inner.state();
            let received = state.table.receive(&live.identity, client_id, &payload, &ReadyContext { host_name: &host, routing: &routing });
            (received, state.table.generation_of(client_id))
        };
        let Some(generation) = generation else { return };
        match received {
            Received::Dropped => {}
            Received::Ready(frames) => {
                for sealed in frames {
                    self.inner.write_sealed(client_id, sealed, false).await;
                }
                self.attach_and_open(client_id, generation).await;
            }
            Received::Transport { session, message } => session.receive_relay(&message),
            Received::TransportReady { channel, ready } => {
                self.open_transport(client_id, generation, channel, ready).await;
                self.attach_and_open(client_id, generation).await;
            }
            Received::Plain { bytes, binary } => {
                let frame = if binary {
                    Frame::Binary(bytes)
                } else {
                    match phone_text(bytes) {
                        Some(text) => Frame::Text(text),
                        None => return self.close_client(client_id, generation, "invalid encrypted relay frame"),
                    }
                };
                if !self.inner.bridge.from_phone(client_id, generation, frame) {
                    self.close_client(client_id, generation, BACKLOG_EXCEEDED);
                }
            }
            Received::Close(reason) => self.close_client(client_id, generation, reason),
        }
    }

    async fn attach_and_open(&self, client_id: &str, generation: u64) {
        if self.attach_peer(client_id, generation).await {
            self.inner.bridge.client_open_as(client_id, generation);
        }
    }

    async fn open_transport(&self, client_id: &str, generation: u64, channel: crate::e2ee::Channel, ready: Vec<u8>) {
        let (session_id, device, revocation) = {
            let state = self.inner.state();
            let device = state.table.media_device_of(client_id).unwrap_or_default();
            (state.table.challenge_of(client_id).unwrap_or_default(), device, state.table.revocation_of(client_id).unwrap_or_default())
        };
        let env: Arc<dyn crate::transport::session::SessionEnv> = Arc::new(SessionEnvironment { inner: Arc::downgrade(&self.inner), generation });
        let session = crate::transport::session::TransportSession::open_under(env, client_id, device, &session_id, channel, revocation);
        self.inner.state().table.attach_transport(client_id, generation, session.clone());
        self.inner.cfg.registry.set_peer_transport_in(generation, client_id);
        // Opened before anything is sent, so `e2ee-ready` is its record 1.
        if let Ok(text) = String::from_utf8(ready) {
            let _ = session.send(&text, false).await;
        }
    }

    /// Attaches the peer under its device name: the local alias, else the name the relay lists for the credential (trimmed, 80 units),
    /// else the default. False when the open `generation` is no longer the id's (closed, or replaced) by the time its device is known: nothing is attached
    /// for it.
    async fn attach_peer(&self, client_id: &str, generation: u64) -> bool {
        let credential = self.inner.state().table.credential_of(client_id).map(str::to_owned).unwrap_or_default();
        let row = match self.inner.roster().await {
            Ok(roster) => lock(&roster).list().into_iter().find(|row| row.id == credential),
            Err(_) => None,
        };
        let browser = row.as_ref().map(|row| row.browser.clone()).unwrap_or_default();
        let alias = self.inner.cfg.settings.device_aliases().get(&credential).cloned().unwrap_or_default();
        let listed = row.map(|row| mixdog_js::slice_utf16(mixdog_js::js_trim(&row.name), 80)).unwrap_or_default();
        let name = if !alias.is_empty() { alias } else { listed };
        let device = if name.is_empty() { crate::registry::DEFAULT_DEVICE_NAME } else { &name };
        // Attached under the table lock that still holds this open: a close of it (which takes that lock) either came first, and
        // nothing is attached, or comes after and detaches what is attached here.
        let revoked = {
            let state = self.inner.state();
            if state.table.generation_of(client_id) != Some(generation) {
                return false;
            }
            if !self.inner.cfg.registry.attach_peer_in(generation, client_id, &credential, device, &browser) {
                return false;
            }
            state.table.screen_revoked(client_id)
        };
        if revoked {
            self.inner.cfg.registry.revoke_screen_in(generation, client_id);
        }
        true
    }

    /// Closes the open `generation` of the client, and only that: a replacement of the id (or a close already made) is not touched.
    /// The table, the bridge and the link are decided in one step under the table lock; the registry entry is removed by its own
    /// generation check.
    fn close_client(&self, client_id: &str, generation: u64, reason: &str) {
        let closed = {
            let mut state = self.inner.state();
            let closed = state.table.close_in(client_id, generation);
            if closed {
                self.inner.bridge.close_peer(client_id, generation);
                self.inner.cfg.link.send(&json!({ "type": "close-client", "clientId": client_id, "reason": reason }));
            }
            closed
        };
        if closed {
            self.inner.cfg.registry.detach_peer_in(generation, client_id);
        }
    }

    /// [`close_client`](Self::close_client) for a close the relay itself made: nothing is sent back to it.
    fn close_client_quietly(&self, client_id: &str, generation: u64) {
        let closed = {
            let mut state = self.inner.state();
            let closed = state.table.close_in(client_id, generation);
            if closed {
                self.inner.bridge.close_peer(client_id, generation);
            }
            closed
        };
        if closed {
            self.inner.cfg.registry.detach_peer_in(generation, client_id);
        }
    }

    /// The `Devices` registry the approvals read (the composition shares it with the server).
    pub fn registry(&self) -> Arc<DeviceRegistry> {
        self.inner.cfg.registry.clone()
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod runtime_tests;
