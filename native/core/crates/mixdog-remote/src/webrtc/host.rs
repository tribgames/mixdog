//! The live-view host (`apps/desktop/src/main/remote-webrtc/host.ts` at b6f10295a): one
//! [`Viewer`] per paired client × source (a browser page or the whole-PC screen), the sources' newest pictures, and the peer
//! connections' events routed back to their viewer. Phone signals arrive validated by the relay.
//!
//! The host hands pictures over exactly as Node's did: one in flight per source, the newest
//! replacing the waiting one, the delivered one sent again to a connection that comes up (see
//! [`HostEnv::push_picture`]). Where Node's sender window turned them into one track, the core
//! gives every connection an encoder of its own over the source's shared latest picture, so a
//! connection that comes up starts from the last picture handed over.
//!
//! The host is runtime-free: everything it runs later (the input lanes, signal delivery, resize
//! calls) goes through [`HostEnv::spawn`], so a test drives it by polling.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::Weak;

use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use futures::channel::mpsc;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use serde_json::Value;
use serde_json::json;

use super::config::Candidate;
use super::config::IceServer;
use super::signal::ClientSignal;
use super::signal::CloseReason;
use super::signal::DesktopSignal;
use super::signal::Geometry;
use super::signal::HelperCredential;
use super::signal::Resize;
use super::signal::Source;
use super::signal::TransportState;
use super::signal::VideoLimit;
use super::signal::close_detail_word;
use super::viewer::Page;
use super::viewer::Viewer;
use super::viewer::ViewerEffects;

/// A source the host streams (a browser page or the whole-PC screen): what it shows now and how it takes the phone's input. The
/// screen's hooks are no-ops for a page.
#[async_trait]
pub trait VideoSource: Send + Sync {
    /// Screen instances can change while old events are still queued.
    fn screen_session(&self) -> Option<u64> {
        None
    }

    /// A viewer needs pictures (idempotent).
    fn start(&self);
    /// No viewer of the source remains (idempotent).
    fn stop(&self);
    /// The document and the locked geometry the source shows now.
    fn page(&self) -> (Option<String>, Option<Geometry>);
    /// A validated channel input, through the source's own authorization and dispatch path.
    async fn dispatch(&self, control: &Value) -> Result<(), String>;
    async fn resize(&self, request: &Resize) -> Result<(), String>;
    /// The phone's video limit: the source may capture larger, locking a new geometry.
    fn video_limit(&self, limit: VideoLimit);
    /// Input left the channel (demotion or the viewer leaving): releases what the source holds for the viewer. `releases` are the
    /// mouse releases the viewer tracked; a page takes them as input, a screen tracks its own holds and lets them all go.
    async fn release(&self, releases: Vec<Value>) {
        for control in releases {
            let _ = self.dispatch(&control).await;
        }
    }
    /// What a channel is told when it is promoted (a screen's status, run and cursor), before any later `channel_push`.
    fn channel_state(&self) -> Vec<Value> {
        Vec::new()
    }
    /// The phone rendered a frame of the screen's video run `epoch` (`screen-frame-seen`).
    fn frame_seen(&self, _epoch: u64) {}
    /// The phone signed a screen's helper challenge (`screen-helper-grant`).
    fn helper_grant(&self, _epoch: u64, _challenge: String, _signature: String) {}
    /// The phone asks for the secure-desktop helper, with its controller key (`screen-helper-install`).
    fn helper_install(&self, _controller_key: String) {}
    /// The same with the Windows password the phone typed: no UAC prompt on the PC.
    fn helper_credential(&self, _controller_key: String, _credential: HelperCredential) {}
}

/// One picture of a source, as it arrived: the document and geometry generation it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub document_id: Option<String>,
    pub generation: u64,
    /// The size it is shown at: the geometry's of its generation, whatever size it was captured at.
    pub width: u32,
    pub height: u32,
    pub data: Bytes,
}

/// What the host needs of its surroundings: the peers it drives, the relay it signals through,
/// the sources it resolves, time and a place to run work.
pub trait HostEnv: Send + Sync + 'static {
    fn spawn(&self, work: BoxFuture<'static, ()>);
    /// To one phone, through the E2EE relay. The call itself orders the signal: the host awaits the
    /// returned futures of a client in the order it made the calls.
    fn send_signal(&self, client: &str, signal: &DesktopSignal) -> BoxFuture<'static, Result<(), String>>;
    /// The source a viewer names, or `None` when it is not streamed (to this client).
    fn source(&self, source: &Source, client: &str, signal: &str) -> Option<Arc<dyn VideoSource>>;
    /// A new peer connection for the source. Its encoder starts from the last picture handed over.
    fn open(&self, connection_id: &str, source_key: &str, ice_servers: &[IceServer], receive_codecs: &[String]);
    fn answer(&self, connection_id: &str, sdp: &str);
    fn candidate(&self, connection_id: &str, candidate: &Option<Candidate>);
    fn channel_send(&self, connection_id: &str, text: &str);
    fn close(&self, connection_id: &str);
    /// The next picture of the source, handed over as frame `frame_id` (one in flight: the next
    /// comes after `SenderEvent::FrameDone`). Every connection's encoder reads the source's latest
    /// picture, and a connection that comes up later starts from the last one handed over, as the
    /// track Node's sender kept.
    fn push_picture(&self, source_key: &str, frame_id: u64, picture: &Picture);
    /// The source ended: its shared picture goes.
    fn source_closed(&self, source_key: &str);
    fn screen_source_closed(&self, source_key: &str, _session: u64) {
        self.source_closed(source_key);
    }
    fn report(&self, event: &str, data: Value);
    fn new_connection_id(&self) -> String;
    /// Wall clock, milliseconds.
    fn now(&self) -> f64;
    /// Runs `run(handle)` after `ms` unless cleared; returns the handle.
    fn set_timer(&self, ms: u64, run: Arc<dyn Fn(u64) + Send + Sync>) -> u64;
    fn clear_timer(&self, handle: u64);
    /// Whether the phone of `client` is away, its relay connection kept for its return.
    fn away(&self, _client: &str) -> bool {
        false
    }
}

/// What a peer connection tells the host.
#[derive(Debug, Clone)]
pub enum SenderEvent {
    Offer {
        connection_id: String,
        sdp: String,
    },
    Candidate {
        connection_id: String,
        candidate: Option<Candidate>,
    },
    /// DTLS is up; the certificate is `{fingerprintAlgorithm, fingerprint}`.
    Connected {
        connection_id: String,
        certificate: Option<Value>,
    },
    /// The connection failed; `detail` is this PC's account of why its side could not start, never the peer connection's own
    /// fault text (that can quote the phone's SDP).
    Failed {
        connection_id: String,
        reason: CloseReason,
        detail: Option<String>,
    },
    /// The phone closed the connection's channel: it left the view, or its page did.
    PhoneClosed {
        connection_id: String,
    },
    Channel {
        connection_id: String,
        text: String,
        received_at: f64,
    },
    /// The source's capture track is live and delivers frames of the current geometry by itself.
    CaptureOk {
        source_key: String,
    },
    /// No track to send for the source: every connection of it falls back.
    CaptureFailed {
        source_key: String,
        detail: String,
    },
    /// The sender took the picture with this frame id, or could not.
    FrameDone {
        source_key: String,
        frame_id: u64,
        ok: bool,
    },
    /// The peers are gone (the sender crashed or closed).
    Gone,
}

const CLIENT_ID_INVALID: &str = "remote webrtc client id is invalid.";
const SOURCE_NOT_STREAMED: &str = "remote webrtc source is not streamed.";

fn client_id_valid(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn page_key(document_id: &Option<String>, geometry: &Option<Geometry>) -> String {
    picture_key(document_id.as_deref(), geometry.as_ref().map_or(0, |g| g.generation))
}

/// `documentId|generation`: what a page shows, and what a picture of it was taken of.
fn picture_key(document_id: Option<&str>, generation: u64) -> String {
    format!("{}|{generation}", document_id.unwrap_or(""))
}

fn viewer_key(client: &str, source_key: &str) -> String {
    format!("{client}\u{0}{source_key}")
}

struct Feed {
    source: Arc<dyn VideoSource>,
    /// The newest picture not yet handed over; a newer one replaces it.
    latest: Option<Picture>,
    /// The newest picture the sender took (acknowledged ok): sent again to a connection that comes
    /// up on a page that shows no new picture.
    delivered: Option<Picture>,
    /// The one picture handed over and not yet acknowledged, with its frame id.
    in_flight: Option<(u64, Picture)>,
    serial: u64,
    /// `documentId|generation` the count below belongs to.
    current_key: String,
    frames_since_current: u64,
}

struct Entry {
    client: String,
    source_key: String,
    viewer_attempt: Mutex<Option<u64>>,
    screen_session: Option<u64>,
    /// The viewer's state, kept by its `state` reports: effects run while the viewer is locked, so
    /// they read this instead of asking the viewer.
    state: Mutex<TransportState>,
    viewer: Viewer<Effects>,
}

type Queued = (BoxFuture<'static, Result<(), String>>, String, &'static str, oneshot::Sender<()>);

/// A map that iterates in insertion order, as Node's `Map` does: the order viewers and connections
/// are failed or stopped in is observable in the signals they send.
struct Ordered<V>(Vec<(String, V)>);

impl<V> Default for Ordered<V> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<V> Ordered<V> {
    fn get(&self, key: &str) -> Option<&V> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Replaces in place, or appends.
    fn insert(&mut self, key: String, value: V) {
        match self.0.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key, value)),
        }
    }

    fn remove(&mut self, key: &str) -> Option<V> {
        let at = self.0.iter().position(|(k, _)| k == key)?;
        Some(self.0.remove(at).1)
    }

    fn values(&self) -> impl Iterator<Item = &V> {
        self.0.iter().map(|(_, v)| v)
    }

    fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.iter().map(|(k, _)| k)
    }

    fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.0.iter().map(|(k, v)| (k, v))
    }
}

#[derive(Default)]
struct State {
    viewers: Ordered<Arc<Entry>>,
    feeds: HashMap<String, Feed>,
    /// Peer connection id → its viewer.
    connections: Ordered<Arc<Entry>>,
    /// Per client, the signals to its phone in the order they were made.
    outgoing: HashMap<String, mpsc::UnboundedSender<Queued>>,
}

impl State {
    /// Whether any viewer of the source holds a peer connection now.
    fn wanted(&self, source_key: &str) -> bool {
        self.viewers.values().any(|e| e.source_key == source_key && lock(&e.state).holds_peer())
    }
}

struct Shared {
    env: Arc<dyn HostEnv>,
    state: Mutex<State>,
    /// Signals queued while one phone signal is handled: its call settles after them, so a `demote`
    /// that the phone's `close` caused reaches it before the answer.
    outbox: Mutex<Vec<oneshot::Receiver<()>>>,
    /// Held while a phone signal is handled and its outbox collected.
    turn: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn wanted(&self, source_key: &str) -> bool {
        lock(&self.state).wanted(source_key)
    }

    /// Queues `signal` to the client's phone behind the ones made before it.
    fn send(self: &Arc<Self>, client: &str, signal: &DesktopSignal) {
        let call = self.env.send_signal(client, signal);
        let (done, received) = oneshot::channel();
        lock(&self.outbox).push(received);
        let item: Queued = (call, signal.source().key(), signal.type_name(), done);
        let mut state = lock(&self.state);
        let queue = state.outgoing.entry(client.to_owned()).or_insert_with(|| {
            let (queue, items) = mpsc::unbounded();
            self.env.spawn(Box::pin(deliver(self.env.clone(), items)));
            queue
        });
        let _ = queue.unbounded_send(item);
    }

    /// Runs the viewer's input lane if it has work and none is running.
    fn kick(self: &Arc<Self>, entry: &Arc<Entry>) {
        if entry.viewer.wants_pump() {
            let entry = entry.clone();
            self.env.spawn(Box::pin(async move { entry.viewer.pump().await }));
        }
    }
}

/// Awaits one client's signals in the order they were made; a failure is reported and the loop goes on.
async fn deliver(env: Arc<dyn HostEnv>, mut items: mpsc::UnboundedReceiver<Queued>) {
    while let Some((call, source_key, kind, done)) = items.next().await {
        if let Err(error) = call.await {
            env.report("signal-failed", json!({ "source": source_key, "type": kind, "error": error }));
        }
        let _ = done.send(());
    }
}

/// The effects of one viewer: its place in the host.
struct Effects {
    shared: Arc<Shared>,
    entry: Weak<Entry>,
    client: String,
    source_key: String,
    source: Arc<dyn VideoSource>,
}

impl Effects {
    fn entry(&self) -> Option<Arc<Entry>> {
        self.entry.upgrade()
    }
}

#[async_trait]
impl ViewerEffects for Effects {
    fn signal(&self, signal: &DesktopSignal) {
        self.shared.send(&self.client, signal);
    }

    fn open(&self, connection_id: &str, ice_servers: &[IceServer], receive_codecs: &[String]) {
        if let Some(entry) = self.entry() {
            lock(&self.shared.state).connections.insert(connection_id.to_owned(), entry);
        }
        self.source.start();
        self.shared.env.open(connection_id, &self.source_key, ice_servers, receive_codecs);
    }

    fn answer(&self, connection_id: &str, sdp: &str) {
        self.shared.env.answer(connection_id, sdp);
    }

    fn candidate(&self, connection_id: &str, candidate: &Option<Candidate>) {
        self.shared.env.candidate(connection_id, candidate);
    }

    fn channel_send(&self, connection_id: &str, text: &str) {
        self.shared.env.channel_send(connection_id, text);
    }

    fn close(&self, connection_id: &str) {
        let ours = {
            let mut state = lock(&self.shared.state);
            match (state.connections.get(connection_id), self.entry()) {
                (Some(held), Some(entry)) if Arc::ptr_eq(held, &entry) => state.connections.remove(connection_id).is_some(),
                _ => false,
            }
        };
        if !ours {
            return;
        }
        self.shared.env.close(connection_id);
        let others = lock(&self.shared.state).connections.values().any(|other| other.source_key == self.source_key);
        // A screen's lifetime is the registered viewer's, not an individual peer's.
        if !self.source_key.starts_with("screen:") && !self.shared.wanted(&self.source_key) && !others {
            self.source.stop();
        }
    }

    async fn dispatch(&self, control: &Value) -> Result<(), String> {
        self.source.dispatch(control).await
    }

    async fn release(&self, releases: Vec<Value>) {
        self.source.release(releases).await;
    }

    fn page(&self) -> Page {
        let (document_id, geometry) = self.source.page();
        let key = page_key(&document_id, &geometry);
        let frames = lock(&self.shared.state).feeds.get(&self.source_key).filter(|feed| feed.current_key == key).map_or(0, |feed| feed.frames_since_current);
        Page { document_id, geometry, frames_since_current: frames }
    }

    fn new_connection_id(&self) -> String {
        self.shared.env.new_connection_id()
    }

    fn now(&self) -> f64 {
        self.shared.env.now()
    }

    fn set_timer(&self, ms: u64) -> u64 {
        let entry = self.entry.clone();
        let shared = self.shared.clone();
        self.shared.env.set_timer(
            ms,
            Arc::new(move |handle| {
                let Some(entry) = entry.upgrade() else { return };
                if let Err(error) = entry.viewer.timer_fired(handle) {
                    shared.env.report("timer-failed", json!({ "source": entry.source_key, "error": error }));
                }
                shared.kick(&entry);
            }),
        )
    }

    fn clear_timer(&self, handle: u64) {
        self.shared.env.clear_timer(handle);
    }

    fn report(&self, event: &str, data: Value) {
        if event == "state"
            && let Some(to) = data["to"].as_str().and_then(|name| TransportState::ALL.into_iter().find(|s| s.name() == name))
            && let Some(entry) = self.entry()
        {
            *lock(&entry.state) = to;
        }
        let mut merged = json!({ "source": self.source_key });
        if let (Some(into), Value::Object(from)) = (merged.as_object_mut(), data) {
            into.extend(from);
        }
        self.shared.env.report(event, merged);
    }

    fn receiver_stats(&self, _stats: &Value) {}

    fn promoted(&self) {}

    fn channel_state(&self) -> Vec<String> {
        self.source.channel_state().iter().map(Value::to_string).collect()
    }

    fn frame_seen(&self, epoch: u64) {
        self.source.frame_seen(epoch);
    }

    fn helper_grant(&self, epoch: u64, challenge: String, signature: String) {
        self.source.helper_grant(epoch, challenge, signature);
    }

    fn helper_install(&self, controller_key: String) {
        self.source.helper_install(controller_key);
    }

    fn helper_credential(&self, controller_key: String, credential: HelperCredential) {
        self.source.helper_credential(controller_key, credential);
    }

    fn phone_away(&self) -> bool {
        self.shared.env.away(&self.client)
    }
}

/// The host: cheap to clone, shared by the signal handler and the peers' event pumps.
#[derive(Clone)]
pub struct LiveHost {
    shared: Arc<Shared>,
}

impl LiveHost {
    pub fn new(env: Arc<dyn HostEnv>) -> Self {
        Self { shared: Arc::new(Shared { env, state: Mutex::default(), outbox: Mutex::default(), turn: Mutex::new(()) }) }
    }

    /// A phone's signal, forwarded by the relay with the client it came from; settles once every
    /// signal it caused has been handed to the relay.
    pub async fn signal(&self, client: &str, signal: &ClientSignal, ice_servers: &[IceServer]) -> Result<(), String> {
        let sent = {
            let _turn = lock(&self.shared.turn);
            lock(&self.shared.outbox).clear();
            self.handle(client, signal, ice_servers)?;
            std::mem::take(&mut *lock(&self.shared.outbox))
        };
        for done in sent {
            let _ = done.await;
        }
        Ok(())
    }

    fn handle(&self, client: &str, signal: &ClientSignal, ice_servers: &[IceServer]) -> Result<(), String> {
        if !client_id_valid(client) {
            return Err(CLIENT_ID_INVALID.to_owned());
        }
        let source_ref = signal.source();
        let source_key = source_ref.key();
        let key = viewer_key(client, &source_key);
        let mut existing = lock(&self.shared.state).viewers.get(&key).cloned();
        if let ClientSignal::CancelScreen { viewer_attempt, .. } = signal {
            if existing.as_ref().is_some_and(|entry| *lock(&entry.viewer_attempt) == Some(*viewer_attempt)) {
                self.stop_viewer(&key);
            }
            return Ok(());
        }
        if source_ref.session_id().is_none() && existing.is_none() && !matches!(signal, ClientSignal::Ready { .. }) {
            return Ok(());
        }
        if let (Some(entry), ClientSignal::Ready { viewer_attempt, .. }) = (&existing, signal)
            && *lock(&entry.viewer_attempt) > *viewer_attempt
        {
            return Ok(());
        }
        let source = self.shared.env.source(source_ref, client, signal.type_name());
        let Some(source) = source else { return Err(SOURCE_NOT_STREAMED.to_owned()) };
        let session = source.screen_session();
        if let ClientSignal::Ready { viewer_attempt, .. } = signal {
            if let Some(session) = session {
                self.retire_replaced_screen(&source_key, session);
                existing = lock(&self.shared.state).viewers.get(&key).cloned();
            }
            if let Some(entry) = &existing
                && *viewer_attempt > *lock(&entry.viewer_attempt)
            {
                self.finish_viewer(entry);
                existing = None;
            }
        } else if existing.as_ref().is_some_and(|entry| entry.screen_session != session) {
            return Ok(());
        }
        let entry = match existing {
            Some(entry) => entry,
            None => {
                let entry = self.register_viewer(client, &key, &source_key, source_ref, &source);
                let first = entry.viewer.geometry_changed();
                self.shared.kick(&entry);
                first?;
                entry
            }
        };
        let outcome = self.dispatch_signal(&entry, signal, source, &key, &source_key, ice_servers);
        self.shared.kick(&entry);
        outcome
    }

    fn register_viewer(&self, client: &str, key: &str, source_key: &str, source_ref: &Source, source: &Arc<dyn VideoSource>) -> Arc<Entry> {
        let entry = self.create_viewer(client, source_key, source_ref, source.clone());
        let mut state = lock(&self.shared.state);
        state.viewers.insert(key.to_owned(), entry.clone());
        state.feeds.entry(source_key.to_owned()).or_insert_with(|| Feed {
            source: source.clone(),
            latest: None,
            delivered: None,
            in_flight: None,
            serial: 0,
            current_key: String::new(),
            frames_since_current: 0,
        });
        entry
    }

    fn dispatch_signal(
        &self,
        entry: &Arc<Entry>,
        signal: &ClientSignal,
        source: Arc<dyn VideoSource>,
        key: &str,
        source_key: &str,
        ice_servers: &[IceServer],
    ) -> Result<(), String> {
        match signal {
            ClientSignal::Ready { receive_codecs, video_limit, viewer_attempt, .. } => {
                *lock(&entry.viewer_attempt) = *viewer_attempt;
                if let Some(limit) = video_limit {
                    source.video_limit(*limit);
                }
                entry.viewer.ready(receive_codecs.clone(), ice_servers.to_vec())
            }
            ClientSignal::GeometryAck { geometry_generation, .. } => {
                entry.viewer.geometry_ack(*geometry_generation);
                Ok(())
            }
            ClientSignal::ResizeRequest { resize, .. } => {
                let (env, resize, report_key) = (self.shared.env.clone(), resize.clone(), source_key.to_owned());
                self.shared.env.spawn(Box::pin(async move {
                    if let Err(error) = source.resize(&resize).await {
                        env.report("resize-failed", json!({ "source": report_key, "error": error }));
                    }
                }));
                Ok(())
            }
            ClientSignal::Close { connection, reason: CloseReason::ViewerLeft, detail } => {
                let view = entry.viewer.view();
                if lock(&entry.viewer_attempt).is_none() && view.connection_id.as_deref() == Some(connection.connection_id.as_str()) {
                    self.shared.env.report(
                        "viewer-closed",
                        json!({
                            "source": source_key,
                            "reason": CloseReason::ViewerLeft.wire_name(),
                            "detail": detail.as_deref().map(close_detail_word),
                            "state": view.state.name(),
                            "generation": view.generation,
                        }),
                    );
                    self.stop_viewer(key);
                }
                Ok(())
            }
            other => entry.viewer.signal(other),
        }
    }

    fn create_viewer(&self, client: &str, source_key: &str, source_ref: &Source, source: Arc<dyn VideoSource>) -> Arc<Entry> {
        let shared = self.shared.clone();
        Arc::new_cyclic(|weak| Entry {
            client: client.to_owned(),
            source_key: source_key.to_owned(),
            viewer_attempt: Mutex::new(None),
            screen_session: source.screen_session(),
            state: Mutex::new(TransportState::Relay),
            viewer: Viewer::new(
                source_ref.clone(),
                Effects { shared, entry: weak.clone(), client: client.to_owned(), source_key: source_key.to_owned(), source },
            )
            .expect("every source has a viewer"),
        })
    }

    fn stop_viewer(&self, key: &str) {
        let (entry, ended_screen) = {
            let mut state = lock(&self.shared.state);
            let Some(entry) = state.viewers.remove(key) else { return };
            let last = !state.viewers.values().any(|other| other.client == entry.client);
            if last {
                // The delivery loop ends once what is queued has been sent.
                state.outgoing.remove(&entry.client);
            }
            let owns_feed = state.feeds.get(&entry.source_key).is_some_and(|feed| feed.source.screen_session() == entry.screen_session);
            let ended_screen = if entry.source_key.starts_with("screen:")
                && owns_feed
                && !state.viewers.values().any(|other| other.source_key == entry.source_key && other.screen_session == entry.screen_session)
            {
                state.feeds.remove(&entry.source_key)
            } else {
                None
            };
            (entry, ended_screen)
        };
        self.finish_viewer(&entry);
        if let Some(feed) = ended_screen {
            self.finish_screen_feed(&entry.source_key, feed);
        }
    }

    fn finish_viewer(&self, entry: &Arc<Entry>) {
        if let Err(error) = entry.viewer.stop() {
            self.shared.env.report("stop-failed", json!({ "source": entry.source_key, "error": error }));
        }
        self.shared.kick(entry);
    }

    fn finish_screen_feed(&self, key: &str, feed: Feed) {
        feed.source.stop();
        if let Some(session) = feed.source.screen_session() {
            self.shared.env.screen_source_closed(key, session);
        } else {
            self.shared.env.source_closed(key);
        }
    }

    /// The display can acquire a new session before its old stop reaches the host.
    /// The old entries may be under another client's key.
    fn retire_replaced_screen(&self, key: &str, session: u64) {
        let (feed, stale) = {
            let mut state = lock(&self.shared.state);
            let feed = if state.feeds.get(key).is_some_and(|feed| feed.source.screen_session() != Some(session)) { state.feeds.remove(key) } else { None };
            let stale = state
                .viewers
                .iter()
                .filter(|(_, entry)| entry.source_key == key && entry.screen_session != Some(session))
                .map(|(viewer_key, _)| viewer_key.clone())
                .collect::<Vec<_>>();
            (feed, stale)
        };
        for viewer_key in stale {
            self.stop_viewer(&viewer_key);
        }
        if let Some(feed) = feed {
            self.finish_screen_feed(key, feed);
        }
    }

    /// The client stopped streaming the source (or left the relay).
    pub fn viewer_left(&self, client: &str, source_key: &str) {
        self.stop_viewer(&viewer_key(client, source_key));
    }

    /// Ends each screen whose phone vanished: its peer connection is given up and the phone is away. Either alone ends nothing: a phone
    /// that is there may try again, and a view that still works outlives a short loss of the relay. Asked after a change of either, so
    /// whichever comes second finds both.
    ///
    /// A peer is given up once its `close` is on its way: a phone that returns finds there that it may try again, where the end of a
    /// view still handing back would tell it that its viewer left. The phone's own signals wait meanwhile, so none is handled for a
    /// screen on its way out.
    pub fn end_vanished_screens(&self) {
        let _turn = lock(&self.shared.turn);
        let given_up: Vec<(String, String)> = lock(&self.shared.state)
            .viewers
            .iter()
            .filter(|(_, entry)| entry.source_key.starts_with("screen:") && *lock(&entry.state) == TransportState::Cooldown)
            .map(|(key, entry)| (key.clone(), entry.client.clone()))
            .collect();
        for (key, client) in given_up {
            if self.shared.env.away(&client) {
                self.stop_viewer(&key);
            }
        }
    }

    /// A source locked a new geometry generation, or ended (`None`).
    pub fn geometry_changed(&self, source_key: &str, geometry: Option<&Geometry>) {
        let entries: Vec<(String, Arc<Entry>)> =
            lock(&self.shared.state).viewers.iter().filter(|(_, e)| e.source_key == source_key).map(|(k, e)| (k.clone(), e.clone())).collect();
        let had_viewers = !entries.is_empty();
        for (key, entry) in entries {
            if geometry.is_some() {
                if let Err(error) = entry.viewer.geometry_changed() {
                    self.shared.env.report("geometry-failed", json!({ "source": source_key, "error": error }));
                }
                self.shared.kick(&entry);
            } else {
                self.stop_viewer(&key);
            }
        }
        if geometry.is_none() {
            // A screen with viewers already released its feed in stop_viewer.
            if !source_key.starts_with("screen:") || !had_viewers {
                lock(&self.shared.state).feeds.remove(source_key);
                self.shared.env.source_closed(source_key);
            }
        }
    }

    /// Apply queued screen events atomically against a phone's ready/cancel.
    pub fn screen_event(&self, apply: impl FnOnce()) {
        let _turn = lock(&self.shared.turn);
        apply();
    }

    /// A source's newest picture; an older one not yet taken is superseded.
    pub fn frame(&self, source_key: &str, picture: Picture) {
        {
            let mut state = lock(&self.shared.state);
            let Some(feed) = state.feeds.get_mut(source_key) else { return };
            feed.latest = Some(picture);
        }
        self.pump(source_key);
    }

    /// Hands the newest picture over, one in flight per source and only while a viewer holds a peer
    /// connection (as Node's host does; the next `FrameDone` or `Connected` pumps again).
    fn pump(&self, source_key: &str) {
        let (frame_id, picture) = {
            let mut state = lock(&self.shared.state);
            let wanted = state.wanted(source_key);
            let Some(feed) = state.feeds.get_mut(source_key) else { return };
            if feed.in_flight.is_some() || !wanted {
                return;
            }
            let Some(picture) = feed.latest.take() else { return };
            feed.serial += 1;
            feed.in_flight = Some((feed.serial, picture.clone()));
            (feed.serial, picture)
        };
        self.shared.env.push_picture(source_key, frame_id, &picture);
    }

    /// The sender took (or failed to take) the picture in flight. An acknowledgement of any other
    /// picture is ignored.
    fn frame_done(&self, source_key: &str, frame_id: u64, ok: bool) {
        {
            let mut state = lock(&self.shared.state);
            let Some(feed) = state.feeds.get_mut(source_key) else { return };
            match feed.in_flight.take() {
                Some((id, picture)) if id == frame_id => {
                    if ok {
                        let (document_id, geometry) = feed.source.page();
                        let key = page_key(&document_id, &geometry);
                        if key != feed.current_key {
                            feed.current_key = key.clone();
                            feed.frames_since_current = 0;
                        }
                        if picture_key(picture.document_id.as_deref(), picture.generation) == key {
                            feed.frames_since_current += 1;
                        }
                        feed.delivered = Some(picture);
                    }
                }
                other => {
                    feed.in_flight = other;
                    return;
                }
            }
        }
        self.pump(source_key);
    }

    /// A connection came up: a page that shows no new picture sends the delivered one again, so the
    /// fresh connection has a frame to decode.
    fn resend(&self, source_key: &str) {
        {
            let mut state = lock(&self.shared.state);
            if let Some(feed) = state.feeds.get_mut(source_key)
                && feed.latest.is_none()
                && let Some(delivered) = feed.delivered.clone()
            {
                feed.latest = Some(delivered);
            }
        }
        self.pump(source_key);
    }

    /// A source's desktop → phone channel message (already serialized), to each of its viewers
    /// whose channel is up.
    pub fn channel_push(&self, source_key: &str, text: &str) {
        let entries: Vec<Arc<Entry>> = lock(&self.shared.state).viewers.values().filter(|e| e.source_key == source_key).cloned().collect();
        for entry in entries {
            entry.viewer.push(text);
        }
    }

    pub fn dispose(&self) {
        let keys: Vec<String> = lock(&self.shared.state).viewers.keys().cloned().collect();
        for key in keys {
            self.stop_viewer(&key);
        }
    }

    /// The connections' viewers, each once.
    fn connected_entries(&self, only: Option<&str>) -> Vec<Arc<Entry>> {
        let mut seen: Vec<Arc<Entry>> = Vec::new();
        for entry in lock(&self.shared.state).connections.values() {
            if only.is_some_and(|key| entry.source_key != key) || seen.iter().any(|known| Arc::ptr_eq(known, entry)) {
                continue;
            }
            seen.push(entry.clone());
        }
        seen
    }

    fn fail_all(&self, only: Option<&str>) {
        for entry in self.connected_entries(only) {
            if let Err(error) = entry.viewer.fail(CloseReason::SenderFailed) {
                self.shared.env.report("fail-failed", json!({ "source": entry.source_key, "error": error }));
            }
            self.shared.kick(&entry);
        }
    }

    /// A peer connection's event, routed to its viewer.
    pub fn sender_event(&self, event: SenderEvent) {
        let routed = |id: &str| lock(&self.shared.state).connections.get(id).cloned();
        let outcome = match event {
            SenderEvent::Gone => {
                for feed in lock(&self.shared.state).feeds.values_mut() {
                    feed.in_flight = None;
                }
                self.fail_all(None);
                return;
            }
            SenderEvent::CaptureOk { source_key } => {
                let mut state = lock(&self.shared.state);
                if let Some(feed) = state.feeds.get_mut(&source_key) {
                    let (document_id, geometry) = feed.source.page();
                    feed.current_key = page_key(&document_id, &geometry);
                    feed.frames_since_current = 1;
                }
                return;
            }
            SenderEvent::CaptureFailed { source_key, detail } => {
                self.shared.env.report("capture-failed", json!({ "source": source_key, "detail": detail }));
                self.fail_all(Some(&source_key));
                return;
            }
            SenderEvent::Offer { connection_id, sdp } => routed(&connection_id).map(|e| (e.clone(), e.viewer.sender_offer(&connection_id, &sdp))),
            SenderEvent::Candidate { connection_id, candidate } => routed(&connection_id).map(|e| {
                e.viewer.sender_candidate(&connection_id, candidate);
                (e, Ok(()))
            }),
            SenderEvent::Connected { connection_id, certificate } => routed(&connection_id).map(|e| {
                let result = e.viewer.sender_connected(&connection_id, certificate.as_ref());
                self.resend(&e.source_key);
                (e, result)
            }),
            SenderEvent::FrameDone { source_key, frame_id, ok } => {
                self.frame_done(&source_key, frame_id, ok);
                return;
            }
            SenderEvent::Failed { connection_id, reason, detail } => routed(&connection_id).map(|e| {
                self.shared.env.report("peer-failed", json!({ "source": e.source_key, "reason": reason.wire_name(), "detail": detail }));
                let result = e.viewer.sender_failed(&connection_id, reason);
                (e, result)
            }),
            SenderEvent::PhoneClosed { connection_id } => routed(&connection_id).map(|e| {
                let result = e.viewer.phone_closed(&connection_id);
                (e, result)
            }),
            SenderEvent::Channel { connection_id, text, received_at } => {
                routed(&connection_id).map(|e| (e.clone(), e.viewer.channel(&connection_id, &text, received_at)))
            }
        };
        if let Some((entry, result)) = outcome {
            if let Err(error) = result {
                self.shared.env.report("sender-event-failed", json!({ "source": entry.source_key, "error": error }));
            }
            self.shared.kick(&entry);
        }
    }
}
