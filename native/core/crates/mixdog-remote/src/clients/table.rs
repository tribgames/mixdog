//! The phone legs the relay announced: challenge, hello and the encrypted channel of each. A
//! client is a plain value; its session never waits on another client's (DS-REM-5).

use std::collections::HashMap;
use std::sync::Arc;

use mixdog_rt::time::Instant;
use serde_json::{Map, Value, json};

use crate::e2ee::{
    Challenge, Channel, E2eeError, PairingMaterial, ResumeKey, ResumeSide, Sealed, ServerIdentity, Wire, accept_client_hello, approval_digest, device_key_id,
    is_hello, is_resume, offer_withheld, resume_refused_message, resumed_message,
};
use crate::identity::roster::DeviceCheck;
use crate::leg::frame::Payload;
use crate::transport::coordinator::EndReason;
use crate::transport::session::TransportSession;

/// The opens on a relay leg: pending or established. A session kept without a leg ([`ClientTable::park`]) is not one of them, so
/// kept sessions never keep out a new leg, which is how their phones come back to prove and take them up.
pub const MAX_CLIENTS: usize = 64;
/// The sessions kept without a leg: past it, the one kept longest ago is closed.
pub const MAX_PARKED: usize = 64;
/// The bytes all sessions kept without a leg may hold together ([`ClientTable::expire_kept`]): four full replay windows.
pub const PARKED_BYTES: u64 = 4 * crate::transport::consts::MAX_OUTSTANDING_BYTES as u64;
const HOST_NAME_MAX: usize = 80;

/// The capability of an authenticated phone to be sent media, owned by the client table: once an unpair sets it, it never clears,
/// and every holder sees it. A media request and a direct-transport stream take it together with the media key and the device,
/// before they spawn or wait, so a task delayed past the unpair holds the revoked one and cannot obtain a fresh one.
///
/// Guarantee: no new delivery is committed after [`revoke`](Self::revoke) returns; bytes already committed to a transport may
/// still arrive. [`commit`](Self::commit) is the one step that tests the state and runs the delivery, serialized against `revoke`.
#[derive(Clone, Default)]
pub struct Revocation(Arc<RevocationState>);

#[derive(Default)]
struct RevocationState {
    revoked: std::sync::Mutex<bool>,
    /// The end, published as a persistent terminal event: it stays cancelled, so a waiter that subscribes after the end, or between
    /// its subscription and its check, is released like one that was waiting. Every wait made under this authority selects on it.
    ended: tokio_util::sync::CancellationToken,
}

impl Revocation {
    fn state(&self) -> std::sync::MutexGuard<'_, bool> {
        self.0.revoked.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn is_revoked(&self) -> bool {
        *self.state()
    }

    /// Ends the authority: the state is set and the terminal event published, in one step with a commit (see [`commit`](Self::commit)).
    pub fn revoke(&self) {
        let mut revoked = self.state();
        *revoked = true;
        self.0.ended.cancel();
    }

    /// The terminal event: resolves once the authority has ended, at once if it already had.
    pub fn ended(&self) -> tokio_util::sync::CancellationToken {
        self.0.ended.clone()
    }

    /// Runs `write` only while not revoked, in one step with the test: a revoke that races it either waits for the write (the commit
    /// came first and is allowed) or is seen by it (the revoke came first and the write is refused). `write` must not wait.
    pub fn commit(&self, write: &mut dyn FnMut()) -> bool {
        let revoked = self.state();
        if *revoked {
            return false;
        }
        write();
        true
    }
}

/// What a media request names, obtained as one: the session's media key and device, and its revocation capability.
pub struct MediaGrant {
    pub key: Option<[u8; 32]>,
    pub device: Option<String>,
    pub revocation: Revocation,
}

/// How a phone's frames travel once it is authenticated.
#[allow(clippy::large_enum_variant, reason = "Keep the single-owned fixed channel and replay state inline without an additional legacy connection allocation")]
enum Link {
    /// The handshake has not completed.
    Pending,
    /// One sealed frame per relay frame.
    Legacy(Channel),
    /// The MXT stream: relay frames carry transport messages, a direct peer may carry them too.
    Transport(Arc<TransportSession>),
}

/// A wait for room in the relay leg's queue made apart from the leg's events on a client's behalf: at most one of each kind is
/// outstanding per open ([`ClientTable::begin_wait`]).
#[derive(Clone, Copy)]
pub enum Wait {
    /// The answer to an `e2ee-resume`.
    Resume = 0,
    /// The notice of a reply the relay refused as too large.
    Notice = 1,
}

struct Client {
    /// The open this client is: ids are reused when the relay re-announces one, so everything that ends or removes what belongs to a
    /// client names the generation it was made for (see [`ClientTable::close_in`]).
    generation: u64,
    credential_id: String,
    /// Refused the screen and media for its lifetime (live at an unpair); it keeps its credential.
    revocation: Revocation,
    challenge: Challenge,
    link: Link,
    /// Its media key, once authenticated.
    media_key: Option<[u8; 32]>,
    /// The relay leg its frames go to: its own id from the open, none while its session is kept without a leg, the new leg's id
    /// once that leg resumed it.
    relay: Option<String>,
    /// The key a kept session's return is proven with; set when both ends declared `resume` on a transport session.
    resume_key: Option<ResumeKey>,
    /// How many times its session was kept: a timer armed for one stay finds a later one apart.
    parks: u64,
    /// When its session was last kept, in the table's order of keeps: the oldest gives way past [`MAX_PARKED`].
    parked_at: u64,
    /// The end of the stay without a leg it is in: a proof that arrives after it resumes nothing, whether or not the session was
    /// closed yet.
    kept_until: Option<Instant>,
    /// A pending open answered one `e2ee-resume`: a second on the same challenge is not weighed.
    resume_tried: bool,
    /// How its credential is taken, set by the caller once the open is in the table; until then no hello is.
    device: DeviceCheck,
    /// Its handshake was signed with the device key bound to its credential, or with the one it binds (`binding`).
    device_proven: bool,
    /// The device key its handshake was signed with, for a credential with none bound yet: the caller binds it before the session
    /// is used.
    binding: Option<String>,
    /// Cancelled when the open leaves the table: every wait made on its behalf selects on it.
    gone: tokio_util::sync::CancellationToken,
    /// The waits outstanding for it, by [`Wait`].
    waiting: [bool; 2],
}

impl Client {
    fn end(self, reason: EndReason) {
        if let Link::Transport(session) = &self.link {
            session.close(reason);
        }
    }
}

impl Drop for Client {
    /// Whatever way the open leaves the table (closed, replaced, taken up by a resume, the whole table dropped), what waits on its
    /// behalf ends with it.
    fn drop(&mut self) {
        self.gone.cancel();
    }
}

/// What one frame from a phone amounts to.
#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the public handshake result that moves Channel directly into its transport session without boxing its payload"
)]
pub enum Received {
    /// Traffic of the previous leg, or an unrelated hello: dropped, never acted on.
    Dropped,
    /// The handshake completed; send these sealed frames in order, the first being `e2ee-ready`.
    Ready(Vec<Sealed>),
    /// A decrypted application frame: handed to the core byte for byte, text or binary.
    Plain { bytes: Vec<u8>, binary: bool },
    /// A transport message from the relay carrier of an established transport session.
    Transport { session: Arc<TransportSession>, message: Vec<u8> },
    /// The handshake completed and negotiated the transport: the channel moves into a transport
    /// session, whose first message is the e2ee-ready text in `ready`.
    TransportReady { channel: Channel, ready: Vec<u8> },
    /// The leg proved it is the phone of the kept session `key`: the leg now carries that session, the leg's own pending open is
    /// gone, and `reply` (`e2ee-resumed`) is sent on the leg in clear. `replaced`: the leg the session still had (the relay had
    /// not yet seen it end), which carries nothing more.
    Resumed { key: String, generation: u64, session: Arc<TransportSession>, reply: String, replaced: Option<String> },
    /// An `e2ee-resume` that resumes nothing: `reply` (`e2ee-resume-refused`) is sent on the leg in clear, and its challenge still
    /// takes a full hello.
    ResumeRefused(String),
    /// The client must be closed for this reason.
    Close(&'static str),
    /// A hello that proved the pairing secret as a credential that takes one device key alone, signed with another key, or (`None`)
    /// with none: the caller records the refusal and closes the client with [`DEVICE_KEY_TAKEN`], or [`DEVICE_KEY_REQUIRED`] for a
    /// hello without a key.
    DeviceRefused(Option<String>),
}

impl std::fmt::Debug for Received {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Dropped => "Dropped",
            Self::Ready(_) => "Ready",
            Self::Plain { .. } => "Plain",
            Self::Transport { .. } => "Transport",
            Self::TransportReady { .. } => "TransportReady",
            Self::Resumed { .. } => "Resumed",
            Self::ResumeRefused(_) => "ResumeRefused",
            Self::Close(reason) => return write!(f, "Close({reason})"),
            Self::DeviceRefused(_) => "DeviceRefused",
        })
    }
}

/// What the relay told this connection that a phone is handed in `e2ee-ready`.
pub struct ReadyContext<'a> {
    pub host_name: &'a str,
    /// Routing ceilings, merged into the ready message.
    pub routing: &'a Map<String, Value>,
}

#[derive(Default)]
pub struct ClientTable {
    clients: HashMap<String, Client>,
    /// The relay leg id of each resumed session whose leg is not its own open's, and the client it carries.
    routes: HashMap<String, String>,
    next_generation: u64,
    next_park: u64,
}

/// A transport session kept for its phone's return ([`ClientTable::park`]).
pub struct Parked {
    pub session: Arc<TransportSession>,
    /// Which stay this is: [`ClientTable::parked_in`] names it.
    pub stay: u64,
    /// Other kept sessions, with their generations, closed in the same step: those of the same credential (only the newest is kept,
    /// and a resume weighed after it finds them gone), and the ones kept longest ago past [`MAX_PARKED`].
    pub superseded: Vec<(String, u64)>,
}

impl ClientTable {
    pub fn len(&self) -> usize {
        self.clients.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    pub fn contains(&self, client_id: &str) -> bool {
        self.clients.contains_key(client_id)
    }

    pub fn established(&self, client_id: &str) -> bool {
        self.clients.get(client_id).is_some_and(|c| !matches!(c.link, Link::Pending))
    }

    /// Opens a client for a `client-open`; returns the challenge text to send it. A second open
    /// of one id replaces the first (the relay re-announced the leg) and ends the first's transport, as Node's
    /// `registry.open` removes the id first (`remote-relay-clients.ts:285`). None past [`MAX_CLIENTS`] opens on a leg; kept
    /// sessions do not count.
    ///
    /// An id is one leg's: a session a resume moved onto that leg loses it to the new open and is ended as the id's own open would
    /// be, and the leg a replaced session was carried on after a resume reaches nothing more. [`reached_by`](Self::reached_by) names
    /// both beforehand.
    pub fn open(&mut self, client_id: &str, credential_id: &str, flags: &[&str]) -> Option<String> {
        if let Some(carried) = self.routes.remove(client_id)
            && let Some(old) = self.clients.remove(&carried)
        {
            self.routes.retain(|_, key| *key != carried);
            old.end(EndReason::SessionEnded);
        }
        if self.clients.iter().filter(|(id, client)| id.as_str() != client_id && client.relay.is_some()).count() >= MAX_CLIENTS {
            return None;
        }
        let challenge = Challenge::create(flags);
        let text = challenge.to_json_string();
        let generation = self.next_generation;
        self.next_generation += 1;
        let replaced = self.clients.insert(
            client_id.to_owned(),
            Client {
                generation,
                credential_id: credential_id.to_owned(),
                revocation: Revocation::default(),
                challenge,
                link: Link::Pending,
                media_key: None,
                relay: Some(client_id.to_owned()),
                resume_key: None,
                parks: 0,
                parked_at: 0,
                kept_until: None,
                resume_tried: false,
                device: DeviceCheck::Unpaired,
                device_proven: false,
                binding: None,
                gone: tokio_util::sync::CancellationToken::new(),
                waiting: [false; 2],
            },
        );
        if let Some(old) = replaced {
            self.routes.retain(|_, key| key != client_id);
            old.end(EndReason::SessionEnded);
        }
        Some(text)
    }

    /// What a new open of the relay leg id `relay_id` ends ([`open`](Self::open)): the open the id holds, and the session its leg
    /// carries after a resume, each with its generation and the leg it is carried on now.
    pub fn reached_by(&self, relay_id: &str) -> Vec<(String, u64, Option<String>)> {
        [Some(relay_id), self.routes.get(relay_id).map(String::as_str)]
            .into_iter()
            .flatten()
            .filter_map(|key| self.clients.get(key).map(|client| (key.to_owned(), client.generation, client.relay.clone())))
            .collect()
    }

    /// Starts a wait of kind `wait` on behalf of the open `generation` of `client_id`: the token of that open's end, which ends the
    /// wait. None while one of that kind is outstanding for it, or once the open is gone.
    pub fn begin_wait(&mut self, client_id: &str, generation: u64, wait: Wait) -> Option<tokio_util::sync::CancellationToken> {
        let client = self.clients.get_mut(client_id).filter(|client| client.generation == generation)?;
        let outstanding = &mut client.waiting[wait as usize];
        if *outstanding {
            return None;
        }
        *outstanding = true;
        Some(client.gone.clone())
    }

    /// The wait of kind `wait` on behalf of the open `generation` of `client_id` is over.
    pub fn end_wait(&mut self, client_id: &str, generation: u64, wait: Wait) {
        if let Some(client) = self.clients.get_mut(client_id).filter(|client| client.generation == generation) {
            client.waiting[wait as usize] = false;
        }
    }

    /// Whether a wait of kind `wait` is outstanding on behalf of the open `generation` of `client_id`.
    pub fn waiting(&self, client_id: &str, generation: u64, wait: Wait) -> bool {
        self.clients.get(client_id).is_some_and(|client| client.generation == generation && client.waiting[wait as usize])
    }

    /// The token of the end of the open `generation` of `client_id`: cancelled once it leaves the table. None once it has.
    pub fn gone(&self, client_id: &str, generation: u64) -> Option<tokio_util::sync::CancellationToken> {
        self.clients.get(client_id).filter(|client| client.generation == generation).map(|client| client.gone.clone())
    }

    /// Closes `client_id` only while it is still the client opened with `challenge` and its handshake has not finished: the 10 s
    /// deadline of Node's `E2EE_HANDSHAKE_TIMEOUT_MS`. A client that completed, was closed, or was replaced by a newer open is left alone.
    /// The generation closed, if it was.
    pub fn close_if_pending(&mut self, client_id: &str, challenge: &str) -> Option<u64> {
        let generation = self.clients.get(client_id).filter(|c| matches!(c.link, Link::Pending) && c.challenge.challenge() == challenge)?.generation;
        self.close_in(client_id, generation).then_some(generation)
    }

    /// The generation of the client now holding `client_id`.
    pub fn generation_of(&self, client_id: &str) -> Option<u64> {
        self.clients.get(client_id).map(|c| c.generation)
    }

    /// Closes `client_id` only while it is still the open `generation` made: a close that belongs to an earlier open of the id (its
    /// bridged socket failing late, a deadline armed for it) finds the replacement and does nothing. Decided with the removal.
    pub fn close_in(&mut self, client_id: &str, generation: u64) -> bool {
        if self.clients.get(client_id).is_none_or(|c| c.generation != generation) {
            return false;
        }
        match self.clients.remove(client_id) {
            Some(client) => {
                self.routes.retain(|_, key| key != client_id);
                client.end(EndReason::SessionEnded);
                true
            }
            None => false,
        }
    }

    /// The client a relay leg's frames and close belong to: the leg's own open, or the kept session it resumed. None for a
    /// session kept without a leg: its first leg's id no longer reaches it.
    pub fn key_of(&self, relay_id: &str) -> Option<String> {
        if let Some(key) = self.routes.get(relay_id) {
            return Some(key.clone());
        }
        self.clients.get(relay_id).filter(|client| client.relay.as_deref() == Some(relay_id)).map(|_| relay_id.to_owned())
    }

    /// The relay leg the open `generation` of `key` is written to now; none while its session is kept without one.
    pub fn relay_of(&self, key: &str, generation: u64) -> Option<String> {
        self.clients.get(key).filter(|client| client.generation == generation).and_then(|client| client.relay.clone())
    }

    /// The relay leg of `key`'s open `generation` ended: a ready transport session both ends declared resumable, under a credential
    /// not revoked, whose core connection is live (`core_live`, decided by the caller in this step), is kept for the phone's return
    /// until `until` instead of closed. None: close it as before. Past [`MAX_PARKED`] kept sessions, those kept longest ago are
    /// closed in the same step.
    pub fn park(&mut self, key: &str, generation: u64, until: Instant, core_live: bool) -> Option<Parked> {
        let client = self.clients.get_mut(key).filter(|client| client.generation == generation)?;
        let Link::Transport(session) = &client.link else { return None };
        if client.resume_key.is_none() || client.revocation.is_revoked() || session.is_closed() || client.credential_id.is_empty() || !core_live {
            return None;
        }
        let session = session.clone();
        client.relay = None;
        client.parks += 1;
        client.parked_at = self.next_park;
        self.next_park += 1;
        client.kept_until = Some(until);
        let (stay, credential) = (client.parks, client.credential_id.clone());
        self.routes.retain(|_, routed| routed != key);
        let mut superseded = self.close_kept_of(&credential, key);
        superseded.extend(self.close_oldest_kept());
        Some(Parked { session, stay, superseded })
    }

    /// Closes the sessions kept longest ago past [`MAX_PARKED`], and returns them with their generations.
    fn close_oldest_kept(&mut self) -> Vec<(String, u64)> {
        let mut kept: Vec<(u64, String, u64)> =
            self.clients.iter().filter(|(_, client)| client.relay.is_none()).map(|(id, client)| (client.parked_at, id.clone(), client.generation)).collect();
        let excess = kept.len().saturating_sub(MAX_PARKED);
        kept.sort_unstable();
        kept.into_iter().take(excess).filter(|(_, id, generation)| self.close_in(id, *generation)).map(|(_, id, generation)| (id, generation)).collect()
    }

    /// Past `budget` bytes held by the sessions kept without a leg together (`held` of each, asked in this step), closes those kept
    /// longest ago that hold any until the rest fit, and returns them with their generations. A session holding nothing costs the
    /// budget nothing and is left kept. What a kept session holds is what its resume must replay or still deliver, so none of it
    /// can go without the session: closed, its phone's resume is refused and it reconnects in full.
    pub fn expire_kept(&mut self, budget: u64, held: impl Fn(&str, u64, &TransportSession) -> u64) -> Vec<(String, u64)> {
        let mut kept: Vec<(u64, String, u64, u64)> = self
            .clients
            .iter()
            .filter(|(_, client)| client.relay.is_none())
            .filter_map(|(id, client)| match &client.link {
                Link::Transport(session) => Some((client.parked_at, id.clone(), client.generation, held(id, client.generation, session))),
                _ => None,
            })
            .collect();
        let mut total: u64 = kept.iter().map(|(.., bytes)| bytes).sum();
        kept.sort_unstable();
        let mut closed = Vec::new();
        for (_, id, generation, bytes) in kept {
            if total <= budget {
                break;
            }
            if bytes > 0 && self.close_in(&id, generation) {
                total -= bytes;
                closed.push((id, generation));
            }
        }
        closed
    }

    /// Whether the open `generation` of `key` is kept without a leg.
    pub fn kept(&self, key: &str, generation: u64) -> bool {
        self.clients.get(key).is_some_and(|client| client.generation == generation && client.relay.is_none())
    }

    /// Whether the open `generation` of `key` is still in the stay `stay` without a leg.
    pub fn parked_in(&self, key: &str, generation: u64, stay: u64) -> bool {
        self.clients.get(key).is_some_and(|client| client.generation == generation && client.relay.is_none() && client.parks == stay)
    }

    /// Closes the kept sessions of `credential` but `except`, and returns them with their generations: chosen and closed in one
    /// step, so a resume either took one up before (it is on a leg, and stays) or finds it gone.
    pub fn close_kept_of(&mut self, credential: &str, except: &str) -> Vec<(String, u64)> {
        let kept: Vec<(String, u64)> = self
            .clients
            .iter()
            .filter(|(id, client)| id.as_str() != except && client.relay.is_none() && !credential.is_empty() && client.credential_id == credential)
            .map(|(id, client)| (id.clone(), client.generation))
            .collect();
        kept.into_iter().filter(|(id, generation)| self.close_in(id, *generation)).collect()
    }

    /// Every client, with the generation it was: the whole table goes (the relay leg was lost).
    pub fn close_all(&mut self) -> Vec<(String, u64)> {
        self.routes.clear();
        self.clients
            .drain()
            .map(|(id, client)| {
                let generation = client.generation;
                client.end(EndReason::SessionEnded);
                (id, generation)
            })
            .collect()
    }

    pub fn credential_of(&self, client_id: &str) -> Option<&str> {
        self.clients.get(client_id).map(|c| c.credential_id.as_str())
    }

    /// How the open `generation` of `client_id` is taken as its credential (the caller read it once the open was in the table).
    /// False: that open is no longer the id's.
    pub fn set_device(&mut self, client_id: &str, generation: u64, device: DeviceCheck) -> bool {
        let Some(client) = self.clients.get_mut(client_id).filter(|c| c.generation == generation) else { return false };
        client.device = device;
        true
    }

    /// The device key the open `generation` of `client_id` signed its handshake with and that was not bound to its credential: the
    /// caller binds it now.
    pub fn take_binding(&mut self, client_id: &str, generation: u64) -> Option<String> {
        self.clients.get_mut(client_id).filter(|c| c.generation == generation).and_then(|c| c.binding.take())
    }

    /// `key` is bound to `credential` now: an open of it still to answer its challenge is taken only with that key, and every client
    /// of it whose handshake was not signed with it (made before it was bound, on the pairing secret alone) is returned to be
    /// closed. The one that bound it, `except`, stays.
    pub fn device_bound(&mut self, credential: &str, key: &str, except: &str) -> Vec<(String, u64)> {
        let mut stale = Vec::new();
        for (id, client) in &mut self.clients {
            if credential.is_empty() || client.credential_id != credential || id == except {
                continue;
            }
            if matches!(client.link, Link::Pending) {
                client.device = DeviceCheck::Bound(key.to_owned());
            } else if !client.device_proven {
                stale.push((id.clone(), client.generation));
            }
        }
        stale
    }

    /// Marks every client attached with `credential_id` (a revoked pairing) screen-revoked for its lifetime; they stay attached under
    /// the credential until the caller closes them. Returns their ids.
    pub fn revoke(&mut self, credential_id: &str) -> Vec<(String, u64)> {
        let mut ids = Vec::new();
        for (id, client) in &mut self.clients {
            if !credential_id.is_empty() && client.credential_id == credential_id {
                client.revocation.revoke();
                ids.push((id.clone(), client.generation));
            }
        }
        ids
    }

    pub fn screen_revoked(&self, client_id: &str) -> bool {
        self.clients.get(client_id).is_some_and(|c| c.revocation.is_revoked())
    }

    /// The media key, the device and the revocation capability of the attached session whose challenge is `sid`, taken as one; none
    /// for an unknown session and for one whose credential was revoked (no authority to be sent media). The device is named as the
    /// RPC lane names a download requester (the relay credential, else this connection) and only once the session is established.
    pub fn media_grant(&self, sid: &str) -> Option<MediaGrant> {
        let (id, client) = self.clients.iter().find(|(_, c)| c.challenge.challenge() == sid)?;
        if client.revocation.is_revoked() {
            return None;
        }
        let device = (!matches!(client.link, Link::Pending))
            .then(|| if client.credential_id.is_empty() { format!("connection:{id}") } else { client.credential_id.clone() });
        Some(MediaGrant { key: client.media_key, device, revocation: client.revocation.clone() })
    }

    /// The revocation capability of a client (already set when its credential was revoked): what its transport session streams under.
    pub fn revocation_of(&self, client_id: &str) -> Option<Revocation> {
        self.clients.get(client_id).map(|c| c.revocation.clone())
    }

    /// The device a client's downloads are leased to: the relay credential, else this connection.
    pub fn media_device_of(&self, client_id: &str) -> Option<String> {
        let client = self.clients.get(client_id)?;
        Some(if client.credential_id.is_empty() { format!("connection:{client_id}") } else { client.credential_id.clone() })
    }

    /// The challenge (the session id the relay and the media lanes name it by) of a client.
    pub fn challenge_of(&self, client_id: &str) -> Option<String> {
        self.clients.get(client_id).map(|c| c.challenge.challenge().to_owned())
    }

    /// The transport session of an established client, if it negotiated one.
    pub fn transport(&self, client_id: &str, generation: u64) -> Option<Arc<TransportSession>> {
        let client = self.clients.get(client_id).filter(|c| c.generation == generation)?;
        match &client.link {
            Link::Transport(session) => Some(session.clone()),
            _ => None,
        }
    }

    /// The handshake's transport session is running: the client's frames travel through it. A
    /// client closed in the meantime takes its session down with it.
    pub fn attach_transport(&mut self, client_id: &str, generation: u64, session: Arc<TransportSession>) {
        match self.clients.get_mut(client_id).filter(|c| c.generation == generation) {
            Some(client) => client.link = Link::Transport(session),
            None => session.close(EndReason::SessionEnded),
        }
    }

    /// A frame of the leg `client_id`. An `e2ee-resume` is weighed by [`resume`](Self::resume) alone, once its answer has room on
    /// the leg; here it is nothing.
    pub fn receive(&mut self, identity: &ServerIdentity, client_id: &str, payload: &Payload, ready: &ReadyContext<'_>) -> Received {
        let Some(client) = self.clients.get_mut(client_id) else { return Received::Dropped };
        let channel = match &mut client.link {
            Link::Pending => {
                return match payload {
                    Payload::Text(text) => handshake(identity, client, text, ready),
                    Payload::Binary(_) => Received::Dropped,
                };
            }
            Link::Transport(session) => {
                return match payload {
                    Payload::Binary(message) => Received::Transport { session: session.clone(), message: message.clone() },
                    Payload::Text(_) => Received::Dropped,
                };
            }
            Link::Legacy(channel) => channel,
        };
        let wire = match payload {
            Payload::Text(text) => Wire::Text(text),
            Payload::Binary(bytes) => Wire::Binary(bytes),
        };
        match channel.open(wire) {
            Ok(bytes) => Received::Plain { bytes, binary: matches!(payload, Payload::Binary(_)) },
            Err(_) => Received::Close("relay encryption authentication failed"),
        }
    }

    /// Whether `payload` is an `e2ee-resume` on the pending open `client_id`.
    pub fn is_resume_frame(&self, client_id: &str, payload: &Payload) -> bool {
        resume_of(payload).is_some() && self.clients.get(client_id).is_some_and(|client| matches!(client.link, Link::Pending))
    }

    /// An `e2ee-resume` on the pending open `pending_id`: the session it names is taken up on this leg only when it is a kept
    /// transport session of the same credential, not revoked, still within its stay, whose core connection is live (`core_live`,
    /// asked of its key and generation in this step), and the proof is the one its resume key makes over this leg's challenge. One
    /// attempt per challenge; a refusal leaves the open pending for a full hello.
    pub fn resume(&mut self, pending_id: &str, payload: &Payload, core_live: impl Fn(&str, u64) -> bool) -> Received {
        let refused = || Received::ResumeRefused(resume_refused_message().to_string());
        let Some(message) = resume_of(payload) else { return Received::Dropped };
        let Some(pending) = self.clients.get_mut(pending_id).filter(|client| matches!(client.link, Link::Pending)) else { return Received::Dropped };
        if message["challenge"] != pending.challenge.challenge() {
            return Received::Dropped;
        }
        if pending.resume_tried || !pending.challenge.flag("resume") {
            return refused();
        }
        pending.resume_tried = true;
        let (credential, challenge) = (pending.credential_id.clone(), pending.challenge.challenge().to_owned());
        let session_id = message["session"].as_str().unwrap_or_default();
        let proof = message["proof"].as_str().unwrap_or_default();
        let Some(key) =
            self.clients.iter().find(|(id, client)| id.as_str() != pending_id && client.challenge.challenge() == session_id).map(|(id, _)| id.clone())
        else {
            return refused();
        };
        let client = &self.clients[&key];
        let Link::Transport(session) = &client.link else { return refused() };
        let Some(resume_key) = client.resume_key.as_ref() else { return refused() };
        let authentic = !credential.is_empty()
            && core_live(&key, client.generation)
            && client.credential_id == credential
            && !client.revocation.is_revoked()
            && !session.is_closed()
            && client.kept_until.is_none_or(|until| Instant::now() < until)
            && resume_key.verify(ResumeSide::Client, session_id, &challenge, proof);
        if !authentic {
            return refused();
        }
        let (session, generation) = (session.clone(), client.generation);
        let reply = resumed_message(resume_key, session_id, &challenge).to_string();
        self.clients.remove(pending_id);
        let replaced = self.clients.get_mut(&key).and_then(|client| {
            client.kept_until = None;
            client.relay.replace(pending_id.to_owned())
        });
        self.routes.retain(|_, routed| *routed != key);
        if pending_id != key {
            self.routes.insert(pending_id.to_owned(), key.clone());
        }
        Received::Resumed { key, generation, session, reply, replaced }
    }

    /// Seals one application frame for a phone; `binary` selects the carrier form.
    ///
    /// Only the open `generation`: the generation check and the choice of the channel that seals are one step, so a frame of an old open
    /// is never sealed for a replacement that authenticated meanwhile.
    pub fn seal(&mut self, client_id: &str, generation: u64, plaintext: &[u8], binary: bool) -> Result<Sealed, E2eeError> {
        match self.clients.get_mut(client_id).filter(|c| c.generation == generation).map(|c| &mut c.link) {
            Some(Link::Legacy(channel)) => channel.seal(plaintext, binary),
            _ => Err(E2eeError::Unconfirmed),
        }
    }
}

/// The close reason of a hello that does not authenticate as the client's credential; the phones read it as a lost pairing.
pub(crate) const AUTH_FAILED: &str = "relay encryption authentication failed";
/// The close reason of a hello without a device key from a phone whose credential has one bound (an older page, or a challenge
/// altered in transit), and of one that proved the challenge with its device-key offer removed: it is not taken, and the phone
/// keeps its pairing (one that never saw the offer says it was withheld).
pub(crate) const DEVICE_KEY_REQUIRED: &str = "this device answers with its device key";
/// The close reason of a hello signed with a device key its credential does not take (another key is bound to it, or it was
/// approved for another key): the device that holds that credential's pairing cannot be this one. A real device that reads it has
/// had its place taken, and its pairing is given up for a new one.
pub const DEVICE_KEY_TAKEN: &str = "another device took this device's place";

fn handshake(identity: &ServerIdentity, client: &mut Client, text: &str, ready: &ReadyContext<'_>) -> Received {
    let Ok(hello) = serde_json::from_str::<Value>(text) else { return Received::Dropped };
    if !is_hello(&hello) || hello["challenge"] != client.challenge.challenge() {
        // A hello for a challenge this leg never sent answers the previous leg's: a race, not a
        // failed authentication.
        return Received::Dropped;
    }
    let Ok(mut channel) = accept_client_hello(identity, &client.challenge, &hello) else {
        // The phone proved the pairing secret over the challenge as the relay handed it on, without the device-key offer: it is told
        // the PC asks for a key, which a phone that never saw the offer reads as the offer withheld, and keeps its pairing.
        let paired = !matches!(client.device, DeviceCheck::Unpaired | DeviceCheck::NotListedYet);
        return Received::Close(if paired && offer_withheld(identity, &client.challenge, &hello) { DEVICE_KEY_REQUIRED } else { AUTH_FAILED });
    };
    // The pairing secret every paired phone shares says only that the phone is paired; the credential the relay named is taken as
    // its identity only on its device key: the one bound to it, the one whose id it is (approved on this version, or by an earlier
    // version under that id), or, for a device paired before device keys, the first one it signs with.
    let own_key = |key: &str| device_key_id(key).as_deref() == Some(client.credential_id.as_str());
    match (&client.device, channel.device_key()) {
        (DeviceCheck::Bound(bound), Some(key)) if bound == key => client.device_proven = true,
        (DeviceCheck::Committed, Some(key)) if own_key(key) => {
            client.device_proven = true;
            client.binding = Some(key.to_owned());
        }
        // An approval given here is final only for the phone that opened it: the hello signed with the key also presents the approval
        // secret sealed to the claimant (`deviceApproval`, covered by the signature). Without it the relay could have put this id in
        // another phone's claim: nothing is bound, recorded or taken back from an unpair.
        (DeviceCheck::Approved(digests), Some(key)) if own_key(key) => {
            let presented = hello["deviceApproval"].as_str().and_then(approval_digest);
            if !presented.is_some_and(|digest| digests.contains(&digest)) {
                return Received::Close(AUTH_FAILED);
            }
            client.device_proven = true;
            client.binding = Some(key.to_owned());
        }
        // A hello without the key is refused as one with another key is: from the device's own older page, or from the device a relay
        // kept off its key by removing the offer from its challenges while another device bound its own.
        (DeviceCheck::Bound(_) | DeviceCheck::Committed | DeviceCheck::Approved(_), key) => return Received::DeviceRefused(key.map(str::to_owned)),
        (DeviceCheck::Unbound, None) => {}
        (DeviceCheck::Unbound, Some(key)) => {
            client.device_proven = true;
            client.binding = Some(key.to_owned());
        }
        (DeviceCheck::Unpaired | DeviceCheck::NotListedYet, _) => return Received::Close(AUTH_FAILED),
    }
    let mut message = Map::new();
    message.insert("type".into(), json!("e2ee-ready"));
    message.insert("version".into(), json!(1));
    if let Some(transcript) = channel.handshake_confirmation() {
        message.insert("transcript".into(), json!(transcript));
    }
    // Pairing approval is the trust: this host serves every paired client.
    message.insert("remoteOpenAccess".into(), json!(1));
    message.insert("hostName".into(), json!(mixdog_js::slice_utf16(ready.host_name, HOST_NAME_MAX)));
    message.extend(ready.routing.clone());
    let bytes = Value::Object(message).to_string();
    client.media_key = channel.media_key().copied();
    client.resume_key = channel.resume_key().cloned();
    if channel.transport_enabled() {
        // Its first message is `e2ee-ready`, sent as record 1 once the session runs.
        return Received::TransportReady { channel, ready: bytes.into_bytes() };
    }
    match channel.seal(bytes.as_bytes(), false) {
        Ok(sealed) => {
            client.link = Link::Legacy(channel);
            Received::Ready(vec![sealed])
        }
        Err(_) => Received::Close(AUTH_FAILED),
    }
}

/// The `e2ee-resume` a frame is, if it is one.
fn resume_of(payload: &Payload) -> Option<Value> {
    let Payload::Text(text) = payload else { return None };
    serde_json::from_str::<Value>(text).ok().filter(is_resume)
}

/// The approval material of this PC, sealed to a claimant's key, with the credential id it approves and the approval secret when
/// `approval` names them.
pub fn seal_approval(material: &PairingMaterial, public_key: &str, approval: Option<(&str, &str)>) -> Option<Value> {
    let sealed = crate::e2ee::seal_pairing_for(material, public_key, approval.map(|(id, _)| id), approval.map(|(_, secret)| secret)).ok()?;
    serde_json::to_value(sealed).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The capability is taken with the key and the device, and an unpair sets the very one that was handed out: a request that took
    /// its grant before holds it revoked, one after gets none, and another credential's capability is untouched.
    #[test]
    fn an_unpair_revokes_the_capability_already_taken_and_refuses_a_new_grant() {
        let mut table = ClientTable::default();
        let challenges: Vec<String> = [("c1", "cred-a"), ("c2", "cred-b"), ("c3", "cred-a")]
            .iter()
            .map(|(client, credential)| {
                table.open(client, credential, &[]).unwrap();
                table.challenge_of(client).unwrap()
            })
            .collect();
        for client in table.clients.values_mut() {
            client.media_key = Some([9; 32]);
        }
        let before = table.media_grant(&challenges[0]).expect("a live credential is granted");
        assert_eq!((before.key, before.device.as_deref()), (Some([9; 32]), None), "pending: no device yet");
        let other = table.media_grant(&challenges[1]).unwrap();
        assert!(!before.revocation.is_revoked() && !other.revocation.is_revoked());
        let ended = before.revocation.ended();
        assert!(!ended.is_cancelled());
        table.revoke("cred-a");
        assert!(before.revocation.is_revoked(), "the capability taken before the unpair is the one revoked");
        assert!(ended.is_cancelled(), "the unpair published the terminal event to the one already waiting");
        assert!(table.revocation_of("c3").unwrap().ended().is_cancelled(), "and a subscriber that arrives after it sees it too");
        assert!(!other.revocation.ended().is_cancelled());
        assert!(table.media_grant(&challenges[0]).is_none() && table.media_grant(&challenges[2]).is_none(), "no fresh grant after it");
        assert!(table.revocation_of("c1").unwrap().is_revoked());
        assert!(!other.revocation.is_revoked() && table.media_grant(&challenges[1]).is_some(), "another credential is untouched");
        assert!(table.media_grant("no-such-session").is_none());
    }

    /// The handshake deadline closes a client that is still the pending one it was armed for, and nothing else: not one a newer open
    /// replaced (the old timer still fires), not one already closed.
    #[test]
    fn the_handshake_deadline_closes_only_the_pending_client_it_was_armed_for() {
        let mut table = ClientTable::default();
        table.open("c1", "cred-a", &[]).unwrap();
        let first = table.challenge_of("c1").unwrap();
        table.open("c1", "cred-a", &[]).unwrap();
        let second = table.challenge_of("c1").unwrap();
        assert_ne!(first, second, "a second open is a new client");
        assert!(table.close_if_pending("c1", &first).is_none(), "the replaced client's timer finds another client");
        assert!(table.contains("c1"));
        assert!(table.close_if_pending("c1", &second).is_some(), "the pending client is closed");
        assert!(!table.contains("c1"));
        assert!(table.close_if_pending("c1", &second).is_none(), "a closed client is not closed twice");
    }

    /// Node keeps `credentialId` on a client whose pairing was revoked and marks it screen-revoked apart
    /// (`remote-relay-clients.ts:274`, `screen-access-publisher.ts:138,151`): what acts as the device, a native push
    /// registration or a download lease, keeps naming it.
    #[test]
    fn a_revoked_client_keeps_the_device_it_acts_as_and_is_marked_apart() {
        let mut table = ClientTable::default();
        table.open("c1", "cred-a", &[]).unwrap();
        table.open("c2", "cred-b", &[]).unwrap();
        assert_eq!(table.revoke("cred-a").into_iter().map(|(id, _)| id).collect::<Vec<_>>(), vec!["c1".to_owned()]);
        assert!(table.screen_revoked("c1") && !table.screen_revoked("c2"));
        assert_eq!(table.credential_of("c1"), Some("cred-a"));
        assert_eq!(table.media_device_of("c1").as_deref(), Some("cred-a"));
        assert_eq!(table.media_device_of("c2").as_deref(), Some("cred-b"));
    }

    /// A close, a transport and a revoke that belong to an earlier open of an id find the replacement and leave it alone.
    #[test]
    fn what_belongs_to_an_earlier_open_of_an_id_never_touches_its_replacement() {
        let mut table = ClientTable::default();
        table.open("c1", "cred-a", &[]).unwrap();
        let first = table.generation_of("c1").unwrap();
        table.open("c1", "cred-a", &[]).unwrap();
        let second = table.generation_of("c1").unwrap();
        assert_ne!(first, second);
        assert!(!table.close_in("c1", first), "the replaced open's close is a no-op");
        assert!(table.contains("c1") && table.generation_of("c1") == Some(second));
        assert!(table.close_in("c1", second));
        assert!(!table.contains("c1"));
    }

    /// The table as a resume of `kept` on the leg `leg` leaves it: the leg's own open is gone and its id reaches the kept session.
    fn resumed_on(table: &mut ClientTable, kept: &str, leg: &str) {
        table.clients.remove(leg);
        table.clients.get_mut(kept).unwrap().relay = Some(leg.to_owned());
        table.routes.insert(leg.to_owned(), kept.to_owned());
    }

    /// An alias a resume made never outlives the session it points to and never shadows a new open: a new open of the resumed
    /// session's own id leaves its leg reaching nothing, and a new open of the leg's id ends the session it carried and reaches only
    /// the new open. Each names beforehand what it ends, with the leg it was carried on.
    #[test]
    fn a_leg_id_opened_again_reaches_only_its_new_open() {
        let mut table = ClientTable::default();
        table.open("a", "cred-a", &[]).unwrap();
        table.open("b", "cred-a", &[]).unwrap();
        resumed_on(&mut table, "a", "b");
        let kept = table.generation_of("a").unwrap();
        assert_eq!(table.key_of("b").as_deref(), Some("a"));
        assert_eq!(table.reached_by("a"), [("a".to_owned(), kept, Some("b".to_owned()))]);
        table.open("a", "cred-a", &[]).unwrap();
        assert_eq!(table.key_of("b"), None, "the replaced session's leg reaches nothing");
        assert_eq!(table.key_of("a").as_deref(), Some("a"));
        assert!(table.routes.is_empty());

        let mut table = ClientTable::default();
        table.open("a", "cred-a", &[]).unwrap();
        table.open("b", "cred-a", &[]).unwrap();
        resumed_on(&mut table, "a", "b");
        let kept = table.generation_of("a").unwrap();
        assert_eq!(table.reached_by("b"), [("a".to_owned(), kept, Some("b".to_owned()))]);
        table.open("b", "cred-a", &[]).unwrap();
        let opened = table.generation_of("b").unwrap();
        assert_eq!(table.key_of("b").as_deref(), Some("b"), "the new open is not shadowed");
        assert!(!table.contains("a"), "the session the leg carried ended with it");
        assert!(table.routes.is_empty());
        assert!(table.close_in("b", opened) && table.is_empty(), "a close of the leg reaches the new open");
    }

    /// A wait made on an open's behalf is one of its kind at a time and ends with the open, whichever way it leaves the table: a
    /// close, a replacement, the handshake deadline, the whole table.
    #[test]
    fn a_wait_is_one_per_open_and_ends_with_it() {
        let mut table = ClientTable::default();
        table.open("c1", "cred-a", &[]).unwrap();
        let first = table.generation_of("c1").unwrap();
        let resume = table.begin_wait("c1", first, Wait::Resume).expect("the first wait");
        assert!(table.begin_wait("c1", first, Wait::Resume).is_none(), "one resume wait at a time");
        assert!(table.waiting("c1", first, Wait::Resume));
        let notice = table.begin_wait("c1", first, Wait::Notice).expect("another kind waits apart");
        table.end_wait("c1", first, Wait::Notice);
        assert!(table.begin_wait("c1", first, Wait::Notice).is_some(), "a wait that ended leaves room for the next");
        assert!(!resume.is_cancelled() && !notice.is_cancelled());
        table.open("c1", "cred-a", &[]).unwrap();
        assert!(resume.is_cancelled() && notice.is_cancelled(), "a replacement ends the replaced open's waits");
        let second = table.generation_of("c1").unwrap();
        assert!(table.begin_wait("c1", first, Wait::Resume).is_none(), "no wait for an open that is gone");

        let pending = table.begin_wait("c1", second, Wait::Resume).unwrap();
        let challenge = table.challenge_of("c1").unwrap();
        assert!(table.close_if_pending("c1", &challenge).is_some());
        assert!(pending.is_cancelled(), "the handshake deadline ends it");

        table.open("c2", "cred-a", &[]).unwrap();
        let held = table.begin_wait("c2", table.generation_of("c2").unwrap(), Wait::Notice).unwrap();
        table.close_all();
        assert!(held.is_cancelled(), "the lost relay leg ends it");
    }

    /// The commit and a revoke race in both orders: a commit that began first is allowed and the revoke waits for it; a revoke that
    /// came first refuses it and nothing is written.
    #[test]
    fn a_revoke_racing_a_commit_is_ordered_by_the_capability() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc;
        let revocation = Revocation::default();
        let (entered, inside) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let committing = std::thread::spawn({
            let revocation = revocation.clone();
            move || {
                let mut wrote = false;
                let allowed = revocation.commit(&mut || {
                    wrote = true;
                    entered.send(()).unwrap();
                    held.recv().unwrap();
                });
                (allowed, wrote)
            }
        });
        inside.recv().unwrap();
        let revoked = Arc::new(AtomicBool::new(false));
        let revoking = std::thread::spawn({
            let (revocation, revoked) = (revocation.clone(), revoked.clone());
            move || {
                revocation.revoke();
                revoked.store(true, Ordering::SeqCst);
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!revoked.load(Ordering::SeqCst), "the revoke waits for the commit in progress");
        release.send(()).unwrap();
        assert_eq!(committing.join().unwrap(), (true, true), "commit first is allowed");
        revoking.join().unwrap();
        let mut wrote = false;
        assert!(!revocation.commit(&mut || wrote = true) && !wrote, "revoke first is refused and writes nothing");
        assert!(revocation.is_revoked());
        let other = Revocation::default();
        assert!(other.commit(&mut || {}), "another credential's capability is unaffected");
    }

    struct Quiet;

    #[async_trait::async_trait]
    impl crate::media::MediaSources for Quiet {
        async fn gallery(&self, _: &str, _: &str) -> Result<Option<Box<dyn crate::media::ByteSource>>, crate::media::SourceFailure> {
            Ok(None)
        }

        async fn download(&self, _: &str, _: &str) -> Option<Box<dyn crate::media::ByteSource>> {
            None
        }
    }

    impl crate::transport::session::SessionEnv for Quiet {
        fn relay_write(&self, _: &str, _: Vec<u8>) -> futures::future::BoxFuture<'static, bool> {
            Box::pin(async { true })
        }

        fn deliver(&self, _: &str, _: String) -> futures::future::BoxFuture<'static, ()> {
            Box::pin(async {})
        }

        fn ended(&self, _: &str, _: &str) {}

        fn resolve_ice(&self) -> futures::future::BoxFuture<'static, Vec<crate::webrtc::config::IceServer>> {
            Box::pin(async { Vec::new() })
        }

        fn ice_in_hand(&self) -> Option<Vec<crate::webrtc::config::IceServer>> {
            Some(Vec::new())
        }

        fn live(&self, _: &str) {}

        fn background(&self, _: &str) {}

        fn media_sources(&self) -> Arc<dyn crate::media::MediaSources> {
            Arc::new(Quiet)
        }

        fn pack_lane(&self) -> mixdog_rt::CpuBulk {
            mixdog_rt::testing::tokens().cpu_bulk
        }
    }

    /// Opens the leg `leg` for `credential` and takes it as a paired device; its challenge text.
    fn open_paired(table: &mut ClientTable, leg: &str, credential: &str) -> Option<String> {
        let text = table.open(leg, credential, &crate::clients::challenge_flags(true, true, true))?;
        let generation = table.generation_of(leg).unwrap();
        assert!(table.set_device(leg, generation, DeviceCheck::Unbound));
        Some(text)
    }

    /// A phone of its own credential completes a resumable transport handshake on the leg `leg`: its resume key and session id.
    fn connect(table: &mut ClientTable, identity: &ServerIdentity, leg: &str) -> (ResumeKey, String) {
        connect_as(table, identity, leg, &format!("cred-{leg}"))
    }

    /// [`connect`] for a phone of `credential`.
    fn connect_as(table: &mut ClientTable, identity: &ServerIdentity, leg: &str, credential: &str) -> (ResumeKey, String) {
        let credential = credential.to_owned();
        open_paired(table, leg, &credential).expect("admitted");
        let options = crate::e2ee::ClientHandshakeOptions { transport: true, binary_records: true, resume: true, ..Default::default() };
        let (hello, phone) = crate::e2ee::create_client_handshake(&identity.pairing(), &table.clients[leg].challenge, options).unwrap();
        let routing = Map::new();
        let ready = ReadyContext { host_name: "pc", routing: &routing };
        let Received::TransportReady { channel, .. } = table.receive(identity, leg, &Payload::Text(hello.to_string()), &ready) else {
            panic!("{leg}: a transport session")
        };
        let session_id = table.challenge_of(leg).unwrap();
        let session = TransportSession::open(Arc::new(Quiet), leg, credential, &session_id, channel);
        table.attach_transport(leg, table.generation_of(leg).unwrap(), session);
        (phone.resume_key().expect("resumable").clone(), session_id)
    }

    /// The leg `leg` ended and its session is kept: what that closed besides.
    fn leave(table: &mut ClientTable, leg: &str) -> Vec<(String, u64)> {
        let generation = table.generation_of(leg).unwrap();
        table.park(leg, generation, Instant::now() + std::time::Duration::from_secs(600), true).expect("kept").superseded
    }

    fn resume_on(table: &mut ClientTable, leg: &str, key: &ResumeKey, session: &str) -> Received {
        let challenge = table.challenge_of(leg).unwrap();
        let payload = Payload::Text(crate::e2ee::resume_message(key, session, &challenge).to_string());
        table.resume(leg, &payload, |_, _| true)
    }

    /// As many phones as there are live slots went to the background one after another, each kept: a returning one comes back on a
    /// fresh leg, is challenged and takes its session up, a leg that cannot prove one gets nothing, and the slots stay the live
    /// legs' alone.
    #[tokio::test]
    async fn kept_sessions_never_keep_out_the_leg_that_returns_for_one() {
        let identity = ServerIdentity::generate();
        let mut table = ClientTable::default();
        let phones: Vec<(ResumeKey, String)> = (0..MAX_CLIENTS)
            .map(|n| {
                let leg = format!("p{n}");
                let phone = connect(&mut table, &identity, &leg);
                assert!(leave(&mut table, &leg).is_empty());
                phone
            })
            .collect();

        open_paired(&mut table, "back", "cred-p0").expect("a kept session keeps no leg out");
        let (key, session) = &phones[0];
        assert!(matches!(resume_on(&mut table, "back", key, session), Received::Resumed { key, .. } if key == "p0"));
        assert_eq!(table.key_of("back").as_deref(), Some("p0"));

        open_paired(&mut table, "stranger", "cred-p1").expect("challenged");
        assert!(matches!(resume_on(&mut table, "stranger", &phones[2].0, &phones[1].1), Received::ResumeRefused(_)), "no proof, nothing taken");
        assert!(table.kept("p1", table.generation_of("p1").unwrap()));

        for n in 2..MAX_CLIENTS {
            open_paired(&mut table, &format!("live{n}"), "cred-new").expect("a live slot");
        }
        assert!(open_paired(&mut table, "one-more", "cred-new").is_none(), "the live legs fill the slots");
        assert!((1..MAX_CLIENTS).all(|n| table.contains(&format!("p{n}"))), "the kept sessions are all still kept");
    }

    /// Past the bound of kept sessions, the one kept longest ago is closed in the step that keeps the newest.
    #[tokio::test]
    async fn past_the_bound_the_session_kept_longest_ago_gives_way() {
        let identity = ServerIdentity::generate();
        let mut table = ClientTable::default();
        let phones: Vec<(ResumeKey, String)> = (0..MAX_PARKED)
            .map(|n| {
                let leg = format!("p{n}");
                let phone = connect(&mut table, &identity, &leg);
                assert!(leave(&mut table, &leg).is_empty());
                phone
            })
            .collect();
        let oldest = table.generation_of("p0").unwrap();
        connect(&mut table, &identity, "newest");
        assert_eq!(leave(&mut table, "newest"), [("p0".to_owned(), oldest)]);
        assert_eq!(table.clients.values().filter(|client| client.relay.is_none()).count(), MAX_PARKED);
        assert!(!table.contains("p0") && table.contains("p1") && table.contains("newest"));

        open_paired(&mut table, "back", "cred-p0").unwrap();
        assert!(matches!(resume_on(&mut table, "back", &phones[0].0, &phones[0].1), Received::ResumeRefused(_)), "a session closed resumes nothing");
    }

    /// Past the shared budget the kept sessions kept longest ago that hold anything are closed until the rest fit: one that holds
    /// nothing stays however old, a session on a leg is not counted, and the newest stays once the older ones made room. A closed
    /// session resumes nothing; the others resume.
    #[tokio::test]
    async fn past_the_shared_budget_the_oldest_sessions_holding_bytes_give_way() {
        let identity = ServerIdentity::generate();
        let mut table = ClientTable::default();
        let phones: Vec<(ResumeKey, String)> = ["light", "old", "mid", "new"]
            .iter()
            .map(|leg| {
                let phone = connect(&mut table, &identity, leg);
                assert!(leave(&mut table, leg).is_empty());
                phone
            })
            .collect();
        connect(&mut table, &identity, "carried");
        let held = |id: &str, _: u64, _: &TransportSession| match id {
            "light" => 0,
            "carried" => 1_000,
            _ => 10,
        };
        assert!(table.expire_kept(30, held).is_empty(), "the kept sessions fit: nothing goes");
        let closed: Vec<String> = table.expire_kept(15, held).into_iter().map(|(id, _)| id).collect();
        assert_eq!(closed, ["old", "mid"], "oldest first, past the one holding nothing, until the rest fit");
        assert!(table.contains("light") && table.contains("new") && table.contains("carried"));

        for (leg, phone, resumed) in [("b-old", &phones[1], false), ("b-light", &phones[0], true), ("b-new", &phones[3], true)] {
            let credential = format!("cred-{}", &leg[2..]);
            open_paired(&mut table, leg, &credential).unwrap();
            let answer = resume_on(&mut table, leg, &phone.0, &phone.1);
            assert_eq!(matches!(answer, Received::Resumed { .. }), resumed, "{leg}: {answer:?}");
        }
    }

    /// Only the newest open of a kept session resumes. Once the same credential kept a newer session, or the kept session's own leg
    /// id was opened again, the older open is gone: its proof, genuine as it is, takes nothing up, and the newer one still does.
    #[tokio::test]
    async fn a_resume_of_an_older_generation_is_refused() {
        let identity = ServerIdentity::generate();
        let mut table = ClientTable::default();
        let older = connect_as(&mut table, &identity, "a1", "cred-x");
        assert!(leave(&mut table, "a1").is_empty());
        let superseded = table.generation_of("a1").unwrap();
        let newer = connect_as(&mut table, &identity, "a2", "cred-x");
        let kept = table.generation_of("a2").unwrap();
        assert!(kept > superseded);
        assert_eq!(leave(&mut table, "a2"), [("a1".to_owned(), superseded)], "the newer keep closed the older");

        open_paired(&mut table, "b1", "cred-x").unwrap();
        assert!(matches!(resume_on(&mut table, "b1", &older.0, &older.1), Received::ResumeRefused(_)), "the older generation resumes nothing");
        open_paired(&mut table, "b2", "cred-x").unwrap();
        let answer = resume_on(&mut table, "b2", &newer.0, &newer.1);
        assert!(matches!(answer, Received::Resumed { ref key, generation, .. } if key == "a2" && generation == kept), "{answer:?}");

        let reopened = connect_as(&mut table, &identity, "c1", "cred-y");
        assert!(leave(&mut table, "c1").is_empty());
        let before = table.generation_of("c1").unwrap();
        open_paired(&mut table, "c1", "cred-y").unwrap();
        assert!(table.generation_of("c1").unwrap() > before, "the id holds a newer open");
        open_paired(&mut table, "b3", "cred-y").unwrap();
        assert!(matches!(resume_on(&mut table, "b3", &reopened.0, &reopened.1), Received::ResumeRefused(_)), "the replaced open resumes nothing");
    }
}
