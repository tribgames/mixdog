//! The outgoing router: the connection table, server-request fan-out and re-delivery
//! (P §8.3), and the host channel (DS §12).
//!
//! It is built before the core (the core is handed its [`ServerRequestSink`] and
//! [`HostChannel`]) and given to the [`crate::AppServer`] afterwards, which registers the
//! connections here.
//!
//! A pending server request records the connections it was delivered to. That one set makes
//! delivery idempotent, so a request reaches a connection exactly once whether it is
//! published after, or the connection becomes eligible after.
//!
//! A connection that becomes eligible is handed what waits for it one request behind the other, as its control reserve has
//! room ([`redeliver`]); what is published meanwhile takes its place behind them. Nothing is queued for it ahead of its turn,
//! so a request resolved by then is not sent.
//!
//! [`redeliver`]: Outgoing::redeliver

use std::any::Any;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::task::Context;
use std::task::Poll;
use std::task::Waker;
use std::task::ready;
use std::time::Instant;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_app_protocol::RequestId;
use mixdog_app_protocol::error::METHOD_NOT_FOUND;
use mixdog_app_protocol::v1::HostCapabilities;
use mixdog_core_api::ConnectionNotifier;
use mixdog_core_api::CoreError;
use mixdog_core_api::HostCapability;
use mixdog_core_api::HostChannel;
use mixdog_core_api::HostError;
use mixdog_core_api::ServerRequestSink;
use mixdog_core_api::host::LEASE_LAPSED;
use mixdog_core_api::host::NO_CLAIMANT;
use mixdog_core_api::host::NOT_CLAIMED;
use mixdog_core_api::host::TIMED_OUT;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::HostId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ServerRequestId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::server_request::PendingServerRequest;
use mixdog_core_api::sink::SinkClosed;
use mixdog_rt::CancellationToken;
use mixdog_rt::Scope;
use mixdog_rt::Scoped;
use mixdog_rt::TaskClass;
use serde_json::Value;

use crate::connection::Connection;
use crate::connection::Streamed;
use crate::error::error_data;
use crate::frame::abandoned_request_frame;
use crate::frame::error_notification_frame;
use crate::frame::notification_frame;
use crate::frame::request_frame;
use crate::sharded::Sharded;
use crate::sharded::lock;

struct Pending {
    req: PendingServerRequest,
    /// Position in publication order, for re-delivery in request order.
    order: u64,
    thread_feed: FeedId,
    surface_feed: FeedId,
    delivered: HashSet<ConnectionId>,
}

impl Pending {
    /// `conn` is eligible for the request and has not received it yet.
    fn awaits(&self, conn: &Connection) -> bool {
        !self.delivered.contains(&conn.id) && conn.is_eligible(&self.thread_feed, &self.surface_feed)
    }
}

/// What became of a waiting request at its turn ([`Outgoing::hand_over`]).
enum Handed {
    /// Delivered, or resolved.
    Settled,
    /// Still open and not delivered: the connection is not eligible for it now.
    NotEligible,
}

pub struct Outgoing {
    connections: Sharded<ConnectionId, Arc<Connection>>,
    pending: Sharded<ServerRequestId, Pending>,
    pending_count: AtomicUsize,
    next_order: AtomicU64,
    /// Host claims, oldest first: the latest claim that declared a capability serves it.
    hosts: Mutex<Vec<Claim>>,
    /// Connections that declared `capabilities.modelProxy`, oldest first. They serve from
    /// `initialize` on, without `host/claim`; the latest serves.
    model_proxies: Mutex<Vec<Arc<Connection>>>,
    next_host_request: AtomicU64,
    /// The number of the next host/claim.
    next_claim: AtomicU64,
    /// What a recorded claim attaches to the process (see [`ClaimHook`]); set once at start.
    claim_hook: OnceLock<Arc<dyn ClaimHook>>,
    /// Who is told of the clients that register and of the desktop becoming ready (see [`ClientHook`]); set once at start.
    client_hook: OnceLock<Arc<dyn ClientHook>>,
    /// Who is told of a desktop window joining the app feed's audience (see [`WindowHook`]); set once at start.
    window_hook: OnceLock<Arc<dyn WindowHook>>,
    /// Changes whenever the set of model-proxy claimants does ([mixdog_core_api::ClientEpoch]).
    epoch: tokio::sync::watch::Sender<u64>,
}

/// What the composition root runs when a desktop window's socket (as [`Outgoing::app_feed_audience`] counts one) goes live on
/// the app feed: from then on it is told what the app feed's windows are told. Returns at once.
pub trait WindowHook: Send + Sync {
    fn window_live(&self, connection: ConnectionId);
}

/// What the composition root runs when clients arrive: the daemon's boot coordinator
/// (`daemon-boot-coordinator.mjs`). Both calls return at once; the work they start runs on its own task.
pub trait ClientHook: Send + Sync {
    /// A client of `kind` completed its `initialize` handshake.
    fn registered(&self, kind: mixdog_protocol::ConnectionKind);
    /// A desktop's app feed went live: the desktop is ready for background work.
    fn desktop_ready(&self);
}

/// Attaches process state to a host claim for as long as the claim lasts. The composition root
/// builds it (it knows the pieces `Outgoing` does not, such as the system-proxy state) and sets it
/// before the server accepts a connection, so no claim is recorded without it.
pub trait ClaimHook: Send + Sync {
    /// Called when a claim serving `serves` is recorded. The returned guard is held in the claim:
    /// a replaced claim, a closed connection and the end of the process drop it, which detaches
    /// what the hook attached.
    fn claimed(&self, serves: &[HostCapability], resources: Option<&mixdog_app_protocol::v2::connections::HostClaimResources>) -> Option<Box<dyn Any + Send>>;
}

impl mixdog_core_api::ClientEpoch for Outgoing {
    fn client_epoch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.epoch.subscribe()
    }
}

impl mixdog_core_api::DesktopPresence for Outgoing {
    fn desktop_attached(&self) -> bool {
        self.desktop_attached_on(&FeedId::from(mixdog_app_protocol::v2::feed::APP_FEED_ID))
    }
}

impl mixdog_core_api::ApprovalPresence for Outgoing {
    fn answerable(&self, thread: &ThreadId, surface: &ThreadId) -> bool {
        let (thread, surface) = (FeedId::from(thread.as_str()), FeedId::from(surface.as_str()));
        self.all_connections().iter().any(|conn| conn.is_eligible(&thread, &surface))
    }
}

struct Claim {
    host: HostId,
    generation: u64,
    conn: Arc<Connection>,
    serves: Vec<HostCapability>,
    /// The `host/*` methods the claimant listed in `host/claim` (`serves`); `None` serves every method of its capabilities.
    methods: Option<HashSet<String>>,
    /// What the [`ClaimHook`] attached; dropped with the claim.
    _attached: Option<Box<dyn Any + Send>>,
}

/// A desktop window's own socket: a desktop view not reached through the relay, never the desktop host connection.
fn is_desktop_window(session: &crate::connection::Session) -> bool {
    session.view && session.client.kind == mixdog_protocol::ConnectionKind::Desktop && session.origin != mixdog_protocol::Origin::Relay
}

/// The routed capabilities a desktop declared in `capabilities.host`.
fn serves(declared: &HostCapabilities) -> Vec<HostCapability> {
    [
        (declared.browser, HostCapability::Browser),
        (declared.visualize, HostCapability::Visualize),
        (declared.notifications, HostCapability::Notifications),
        (declared.system_proxy, HostCapability::SystemProxy),
        (declared.power, HostCapability::Power),
        (declared.updater, HostCapability::Updater),
        (declared.files, HostCapability::Files),
        (declared.computer, HostCapability::Computer),
        (declared.windows, HostCapability::Windows),
        (declared.browser_engine.is_some(), HostCapability::BrowserEngine),
    ]
    .into_iter()
    .filter_map(|(on, capability)| on.then_some(capability))
    .collect()
}

impl Claim {
    /// Whether this claim serves `method` of `capability`: the capability was declared, and the method is listed or no list was given.
    fn takes(&self, capability: HostCapability, method: Option<Method>) -> bool {
        self.serves.contains(&capability)
            && match (&self.methods, method) {
                (Some(listed), Some(method)) => listed.contains(method.as_str()),
                _ => true,
            }
    }
}

impl Outgoing {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            connections: Sharded::new(),
            pending: Sharded::new(),
            pending_count: AtomicUsize::new(0),
            next_order: AtomicU64::new(0),
            hosts: Mutex::new(Vec::new()),
            model_proxies: Mutex::new(Vec::new()),
            next_host_request: AtomicU64::new(1),
            next_claim: AtomicU64::new(1),
            claim_hook: OnceLock::new(),
            client_hook: OnceLock::new(),
            window_hook: OnceLock::new(),
            epoch: tokio::sync::watch::channel(0).0,
        })
    }

    /// Sets the client hook; a second set is refused.
    pub fn set_client_hook(&self, hook: Arc<dyn ClientHook>) -> Result<(), Arc<dyn ClientHook>> {
        self.client_hook.set(hook)
    }

    /// A client finished its handshake (Node's transport `onClientRegistered`).
    pub(crate) fn client_registered(&self, kind: mixdog_protocol::ConnectionKind) {
        if let Some(hook) = self.client_hook.get() {
            hook.registered(kind);
        }
    }

    /// A desktop's `app/subscribe` was answered and its app feed is live (Node's `desktop.ready`; spec-v2 `protocol.md` §12.2).
    pub(crate) fn desktop_ready(&self) {
        if let Some(hook) = self.client_hook.get() {
            hook.desktop_ready();
        }
    }

    /// Sets the window hook; a second set is refused.
    pub fn set_window_hook(&self, hook: Arc<dyn WindowHook>) -> Result<(), Arc<dyn WindowHook>> {
        self.window_hook.set(hook)
    }

    /// `conn`'s `app/subscribe` was answered: a desktop window's socket is now in the app feed's audience.
    pub(crate) fn app_feed_live(&self, conn: &Connection) {
        if conn.session().is_some_and(is_desktop_window)
            && let Some(hook) = self.window_hook.get()
        {
            hook.window_live(conn.id);
        }
    }

    /// Sets the claim hook; a second set is refused.
    pub fn set_claim_hook(&self, hook: Arc<dyn ClaimHook>) -> Result<(), Arc<dyn ClaimHook>> {
        self.claim_hook.set(hook)
    }

    pub(crate) fn register(&self, conn: Arc<Connection>) {
        self.connections.shard(&conn.id).insert(conn.id, conn);
    }

    /// Forgets a closed connection and the host claims it held. Its delivered marks stay in
    /// the pending requests; they are only looked up by id.
    pub(crate) fn unregister(&self, conn: &Connection) {
        self.connections.shard(&conn.id).remove(&conn.id);
        lock(&self.hosts).retain(|claim| claim.conn.id != conn.id);
        let mut proxies = lock(&self.model_proxies);
        let before = proxies.len();
        proxies.retain(|proxy| proxy.id != conn.id);
        if proxies.len() != before {
            self.epoch.send_modify(|epoch| *epoch += 1);
        }
    }

    /// Records `conn`, which declared `capabilities.modelProxy` at `initialize`, as the newest
    /// connection to run proxied model calls.
    pub(crate) fn serve_model_proxy(&self, conn: &Arc<Connection>) {
        let mut proxies = lock(&self.model_proxies);
        proxies.retain(|proxy| proxy.id != conn.id);
        proxies.push(Arc::clone(conn));
        self.epoch.send_modify(|epoch| *epoch += 1);
    }

    pub(crate) fn connection(&self, id: ConnectionId) -> Option<Arc<Connection>> {
        self.connections.shard(&id).get(&id).cloned()
    }

    /// The version the connection announced in its `initialize` (`clientInfo.version`); `None` before the handshake or for a connection that is gone.
    pub fn client_version(&self, id: ConnectionId) -> Option<String> {
        self.connection(id)?.session().map(|session| session.client.version.clone())
    }

    /// The connections live on the app feed, each with whether it is a paired phone (origin relay) and whether it is
    /// a desktop window (a non-relay desktop view, not the desktop host connection).
    pub fn app_feed_audience(&self) -> Vec<(ConnectionId, bool, bool)> {
        let app = FeedId::from(mixdog_app_protocol::v2::feed::APP_FEED_ID);
        self.all_connections()
            .iter()
            .filter(|conn| conn.is_live_on(&app))
            .filter_map(|conn| {
                let session = conn.session()?;
                let relay = session.origin == mixdog_protocol::Origin::Relay;
                Some((conn.id, relay, is_desktop_window(session)))
            })
            .collect()
    }

    /// The desktop windows (as [`Self::app_feed_audience`] counts one) that hold `thread`: each socket has a subscription to
    /// the thread's feed, live or still attaching, so it is or will be told the thread's sections.
    pub fn desktop_windows_on(&self, thread: &ThreadId) -> Vec<ConnectionId> {
        let feed = FeedId::from(thread.as_str());
        self.all_connections().iter().filter(|conn| conn.session().is_some_and(is_desktop_window) && conn.is_subscribed_to(&feed)).map(|conn| conn.id).collect()
    }

    /// Whether the client declared at `initialize` that it opens pages (`capabilities.openPages`).
    pub fn opens_pages(&self, id: ConnectionId) -> bool {
        self.connection(id).is_some_and(|conn| conn.session().is_some_and(|session| session.open_pages))
    }

    /// The terminal app live on `thread`'s feed, the newest when there are several.
    pub fn terminal_on(&self, thread: &ThreadId) -> Option<ConnectionId> {
        let feed = FeedId::from(thread.as_str());
        let terminal = |conn: &Arc<Connection>| conn.session().is_some_and(|session| session.client.kind == mixdog_protocol::ConnectionKind::Tui);
        self.all_connections().iter().filter(|conn| terminal(conn) && conn.is_live_on(&feed)).map(|conn| conn.id).max_by_key(|id| id.0)
    }

    /// Sends a connection-scoped notification to every desktop window live on the app feed (the audience's windows: never a
    /// paired phone, the desktop host connection or a window socket that does not follow the app feed); the windows that
    /// took it.
    pub fn notify_desktop_windows(&self, method: Method, params: &Value) -> Vec<ConnectionId> {
        self.app_feed_audience()
            .into_iter()
            .filter(|(id, _, window)| *window && ConnectionNotifier::notify(self, *id, method, params.clone()).is_ok())
            .map(|(id, _, _)| id)
            .collect()
    }

    pub(crate) fn desktop_attached_on(&self, app_feed: &FeedId) -> bool {
        self.all_connections().iter().any(|conn| conn.is_desktop_on(app_feed))
    }

    fn all_connections(&self) -> Vec<Arc<Connection>> {
        self.connections.shards().flat_map(|shard| shard.values().cloned().collect::<Vec<_>>()).collect()
    }

    /// Sends the request `id`, just published, to `conn` if it is eligible and has not received it yet. A connection still
    /// being handed the waiting ones finds it behind them.
    fn deliver(&self, id: &ServerRequestId, conn: &Connection) {
        let catching_up = lock(&conn.catching_up);
        if *catching_up {
            return;
        }
        let mut shard = self.pending.shard(id);
        let Some(pending) = shard.get_mut(id) else {
            return;
        };
        if !pending.awaits(conn) {
            return;
        }
        if conn.sink.send_control(pending.req.frame.clone()).is_ok() {
            pending.delivered.insert(conn.id);
        }
    }

    /// Sends every pending request `conn` is eligible for and has not seen, in request order
    /// (right after its attach response, or after `initialize` for an `approvalsInbox`
    /// connection): what there is room for now, the rest as the writer gets through them.
    pub(crate) fn redeliver(self: &Arc<Self>, conn: &Arc<Connection>) {
        if self.pending_count.load(Ordering::Acquire) == 0 || std::mem::replace(&mut *lock(&conn.catching_up), true) {
            return;
        }
        let mut run = Box::pin(Arc::clone(self).catch_up(Arc::clone(conn)));
        if run.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending() {
            mixdog_rt::spawn("redeliver", TaskClass::Control, run);
        }
    }

    async fn catch_up(self: Arc<Self>, conn: Arc<Connection>) {
        while let Some(waiting) = self.waiting_for(&conn) {
            for id in waiting {
                match self.hand_over(&id, &conn).await {
                    Ok(Handed::Settled) => {}
                    // A subscription being replaced: what follows may not pass this one, so the order is taken anew. That scan
                    // finds only what `conn` is eligible for; with nothing found the attach's own `redeliver` starts again.
                    Ok(Handed::NotEligible) => break,
                    Err(SinkClosed) => return,
                }
            }
        }
    }

    /// What waits for `conn`, in request order; `None` ends its catching up. Decided under the lock [`Self::deliver`] takes, so
    /// a request published meanwhile is found here or sent there.
    fn waiting_for(&self, conn: &Connection) -> Option<Vec<ServerRequestId>> {
        let mut catching_up = lock(&conn.catching_up);
        let mut open: Vec<(u64, ServerRequestId)> = Vec::new();
        for shard in self.pending.shards() {
            open.extend(shard.iter().filter(|(_, pending)| pending.awaits(conn)).map(|(id, pending)| (pending.order, id.clone())));
        }
        open.sort_unstable();
        *catching_up = !open.is_empty();
        catching_up.then(|| open.into_iter().map(|(_, id)| id).collect())
    }

    /// Queues the pending request `id` for `conn` once the writer has room for it, unless it is resolved by then.
    async fn hand_over(&self, id: &ServerRequestId, conn: &Connection) -> Result<Handed, SinkClosed> {
        let mut sending = None;
        std::future::poll_fn(|cx| {
            // A poll queues the frame or does nothing, so under this lock a resolution comes either before it, and the request is
            // not sent, or after it, and follows the request.
            let mut shard = self.pending.shard(id);
            let Some(pending) = shard.get_mut(id).filter(|pending| !pending.delivered.contains(&conn.id)) else {
                return Poll::Ready(Ok(Handed::Settled));
            };
            if !pending.awaits(conn) {
                return Poll::Ready(Ok(Handed::NotEligible));
            }
            let sent = ready!(sending.get_or_insert_with(|| conn.sink.send_answer(pending.req.frame.clone())).as_mut().poll(cx));
            if sent.is_ok() {
                pending.delivered.insert(conn.id);
            }
            Poll::Ready(sent.map(|()| Handed::Settled))
        })
        .await
    }

    /// The owning thread and the method of `id`, if `from` is a connection the request was delivered to
    /// (P §8.4 step 1: only eligible connections decide).
    pub(crate) fn owner_for_response(&self, id: &ServerRequestId, from: ConnectionId) -> Option<(ThreadId, Method)> {
        self.pending.shard(id).get(id).filter(|pending| pending.delivered.contains(&from)).map(|pending| (pending.req.thread.clone(), pending.req.method))
    }

    /// Records `conn` as the newest host claimant for what it declared at `initialize`. A
    /// connection holds one claim, and a `hostId` is held by one connection (a reconnecting
    /// desktop replaces its stale claim). `methods` is the `serves` list of `host/claim`: when given, the claimant is
    /// chosen only for the methods in it.
    pub(crate) fn claim(
        &self,
        host: HostId,
        conn: &Arc<Connection>,
        methods: Option<HashSet<String>>,
        resources: Option<mixdog_app_protocol::v2::connections::HostClaimResources>,
    ) {
        // The claim is queued work: its connection may have closed (and been unregistered) before
        // it runs, and a claim recorded after that would never be forgotten.
        let mut hosts = lock(&self.hosts);
        if self.connection(conn.id).is_none() {
            return;
        }
        let serves = conn.session().and_then(|session| session.host.as_ref()).map(serves).unwrap_or_default();
        // The new claim attaches before the one it replaces is dropped, so the process is never left
        // between two claims of the same host with nothing attached.
        let attached = self.claim_hook.get().and_then(|hook| hook.claimed(&serves, resources.as_ref()));
        hosts.retain(|claim| claim.host != host && claim.conn.id != conn.id);
        hosts.push(Claim { host, generation: self.next_claim.fetch_add(1, Ordering::Relaxed), conn: Arc::clone(conn), serves, methods, _attached: attached });
    }

    /// Whether `id` is a connection that holds a host claim now (a claim ends with its connection).
    pub(crate) fn is_host_claimant(&self, id: ConnectionId) -> bool {
        lock(&self.hosts).iter().any(|claim| claim.conn.id == id)
    }

    /// Whether `id` is the connection the visualize role is served by now (the latest claim that declared it, as `claimant`
    /// picks it).
    pub(crate) fn is_visualize_claimant(&self, id: ConnectionId) -> bool {
        lock(&self.hosts).iter().rev().find(|claim| claim.takes(HostCapability::Visualize, None)).is_some_and(|claim| claim.conn.id == id)
    }

    fn next_host_id(&self) -> RequestId {
        RequestId::String(format!("host-{}", self.next_host_request.fetch_add(1, Ordering::Relaxed)))
    }

    /// The connection serving `capability`: the latest claim that declared it and, for a `method`, listed it or gave no list.
    /// `unsupportedMethod` when a claim serves the capability but none takes the method.
    fn claimant(&self, capability: HostCapability, method: Option<Method>) -> Result<Arc<Connection>, CoreError> {
        if capability == HostCapability::ModelProxy {
            return lock(&self.model_proxies).last().cloned().ok_or_else(|| desktop_host_unavailable(NO_CLAIMANT));
        }
        let hosts = lock(&self.hosts);
        match select(&hosts, capability, method) {
            Some(claim) => Ok(Arc::clone(&claim.conn)),
            None => Err(no_claim(&hosts, capability)),
        }
    }

    /// Whether `id` is the connection `capability` is served by now (the latest claim that declared it), as `claimant` picks it.
    pub fn serves_capability(&self, id: ConnectionId, capability: HostCapability) -> bool {
        self.claimant(capability, None).is_ok_and(|conn| conn.id == id)
    }

    /// Whether `id` is the connection a `method` request of `capability` is dispatched to now, as `claimant` picks it.
    pub fn serves_method_of(&self, id: ConnectionId, capability: HostCapability, method: Method) -> bool {
        self.claimant(capability, Some(method)).is_ok_and(|conn| conn.id == id)
    }

    /// One request to `claimant`, answered or failed as its connection ends. The wait ends at
    /// the capability's deadline, if it has one (`timedOut`), or when `cancel` fires
    /// (`cancelled`); the request is forgotten then, so a late answer is dropped. A wait that ends
    /// without the claimant's answer (cancelled, past the deadline, or dropped with its run) tells
    /// the claimant to stop the work ([`AbandonOnDrop`]: `serverRequest/resolved`, or
    /// `model/proxy/cancel` for a model proxy call); an answer, result or error, and a closed
    /// claimant are told nothing.
    async fn ask(
        &self,
        claimant: Arc<Connection>,
        capability: HostCapability,
        method: Method,
        params: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, HostError> {
        let id = self.next_host_id();
        // A claimant already closed at the register or the send was never handed the request: that is `noClaimant`. Only a loss after
        // the frame went out is `claimantClosed` / `timedOut`, which say the command may have run (`lost_after_dispatch`).
        let reply = claimant.register_host_request(id.clone(), method).ok_or_else(|| HostError::from(desktop_host_unavailable(NO_CLAIMANT)))?;
        let _forget = ForgetOnDrop { conn: Arc::clone(&claimant), id: id.clone() };
        let request_id = id.clone();
        claimant.sink.send_control(request_frame(id, method.as_str(), params)).map_err(|_| HostError::from(desktop_host_unavailable(NO_CLAIMANT)))?;
        let scope = match cancel {
            Some(cancel) => Scope::new().cancel(cancel),
            None => Scope::new(),
        };
        // The claimant runs the request until it answers or is told its asker is gone, as Node's browser bridge aborted a
        // command whose HTTP request its client dropped (`requestBridgeWithin`; the bridge server's `aborted`).
        let mut abandon = AbandonOnDrop { conn: Arc::clone(&claimant), id: request_id, capability, answered: false };
        match scope.deadline(capability.deadline().map(|limit| Instant::now() + limit)).run(reply).await {
            Scoped::Done(Ok(reply)) => {
                abandon.answered = true;
                method_not_found(reply)
            }
            // A closed claimant needs no word.
            Scoped::Done(Err(_)) => {
                abandon.answered = true;
                Err(desktop_host_unavailable("claimantClosed").into())
            }
            Scoped::Cancelled => Err(desktop_host_unavailable("cancelled").into()),
            Scoped::DeadlineExceeded => Err(desktop_host_unavailable(TIMED_OUT).into()),
        }
    }

    /// The claim now serving `capability`, with its connection.
    fn current_claim(&self, capability: HostCapability, method: Method) -> Result<(mixdog_core_api::HostClaim, Arc<Connection>), CoreError> {
        let hosts = lock(&self.hosts);
        match select(&hosts, capability, Some(method)) {
            Some(claim) => {
                let identity = mixdog_core_api::HostClaim { host: claim.host.clone(), connection: claim.conn.id, generation: claim.generation };
                Ok((identity, Arc::clone(&claim.conn)))
            }
            None => Err(no_claim(&hosts, capability)),
        }
    }
}

/// The claim a request of `capability` (and, for a `method`, one that takes it) is dispatched to: the latest. Dispatch and the
/// claim generation a request is stamped with select through this alone, so they cannot diverge.
fn select(hosts: &[Claim], capability: HostCapability, method: Option<Method>) -> Option<&Claim> {
    hosts.iter().rev().find(|claim| claim.takes(capability, method))
}

/// Why no claim takes a request: none serves the capability (`noClaimant`), or some do and none lists the method.
fn no_claim(hosts: &[Claim], capability: HostCapability) -> CoreError {
    desktop_host_unavailable(if hosts.iter().any(|claim| claim.serves.contains(&capability)) { UNSUPPORTED_METHOD } else { NO_CLAIMANT })
}

/// The detail of a method the serving claimant did not list, or answered as JSON-RPC method-not-found.
const UNSUPPORTED_METHOD: &str = "unsupportedMethod";

/// A claimant's method-not-found answer (-32601) is the same failure as a method it did not list.
fn method_not_found(reply: Result<Value, HostError>) -> Result<Value, HostError> {
    match reply {
        Err(HostError::Rpc { code: METHOD_NOT_FOUND, .. }) => Err(desktop_host_unavailable(UNSUPPORTED_METHOD).into()),
        other => other,
    }
}
fn desktop_host_unavailable(detail: &str) -> CoreError {
    CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: detail.into() }
}

impl ServerRequestSink for Outgoing {
    fn publish(&self, req: PendingServerRequest) {
        let id = req.id.clone();
        let pending = Pending {
            order: self.next_order.fetch_add(1, Ordering::Relaxed),
            thread_feed: FeedId::from(req.thread.as_str()),
            surface_feed: FeedId::from(req.surface.as_str()),
            delivered: HashSet::new(),
            req,
        };
        if self.pending.shard(&id).insert(id.clone(), pending).is_none() {
            self.pending_count.fetch_add(1, Ordering::AcqRel);
        }
        for conn in self.all_connections() {
            self.deliver(&id, &conn);
        }
    }

    fn resolved(&self, id: &ServerRequestId, frame: Bytes) {
        let Some(pending) = self.pending.shard(id).remove(id) else {
            return;
        };
        self.pending_count.fetch_sub(1, Ordering::AcqRel);
        for conn_id in pending.delivered {
            if let Some(conn) = self.connection(conn_id) {
                // A closing connection no longer needs the resolution.
                let _ = conn.sink.send_control(frame.clone());
            }
        }
    }

    fn response_rejected(&self, to: ConnectionId, error: CoreError) {
        if let Some(conn) = self.connection(to) {
            // A relay connection is not told what a rejected answer's error carries beyond its kind.
            let error = crate::relay_answer::RelayAnswer::stored_error(conn.session().map(|session| session.origin), error);
            let _ = conn.sink.send_control(error_notification_frame(&error_data(&error)));
        }
    }
}

/// Forgets a `host/*` request when its requester stops waiting.
struct ForgetOnDrop {
    conn: Arc<Connection>,
    id: RequestId,
}

impl Drop for ForgetOnDrop {
    fn drop(&mut self) {
        self.conn.forget_host_request(&self.id);
    }
}

/// Tells the claimant a request ended without its answer (cancelled, past its deadline or lease, dropped), so it stops the work,
/// in its capability's one word whichever wait sent it ([`Outgoing::ask`], `request_streamed`): `model/proxy/cancel` for a
/// `model/proxy/execute` call, so the run stops spending (the relay's own cancel; Node's expiry unpublished the call), and
/// `serverRequest/resolved` (cancelled) for a `host/*` request, whose handler the desktop aborts. An answer, result or error, and a
/// closed claimant need no word (`answered`).
struct AbandonOnDrop {
    conn: Arc<Connection>,
    id: RequestId,
    capability: HostCapability,
    answered: bool,
}

impl Drop for AbandonOnDrop {
    fn drop(&mut self) {
        if self.answered {
            return;
        }
        let word = match self.capability {
            HostCapability::ModelProxy => notification_frame("model/proxy/cancel", serde_json::json!({ "requestId": self.id })),
            _ => abandoned_request_frame(&self.id),
        };
        let _ = self.conn.sink.send_control(word);
    }
}

#[async_trait]
impl mixdog_core_api::ClaimedHostChannel for Outgoing {
    async fn request_claimed(&self, capability: HostCapability, method: Method, params: Value) -> Result<(mixdog_core_api::HostClaim, Value), HostError> {
        let (claim, claimant) = self.current_claim(capability, method)?;
        let answer = self.ask(claimant, capability, method, params, None).await?;
        Ok((claim, answer))
    }

    async fn request_to(&self, claim: &mixdog_core_api::HostClaim, capability: HostCapability, method: Method, params: Value) -> Result<Value, HostError> {
        // Checked as the request is sent: the claim must still be the one serving the capability.
        let (current, claimant) = self.current_claim(capability, method)?;
        if &current != claim {
            return Err(desktop_host_unavailable("claimantChanged").into());
        }
        self.ask(claimant, capability, method, params, None).await
    }
}

#[async_trait]
impl HostChannel for Outgoing {
    fn serves(&self, capability: HostCapability) -> bool {
        self.claimant(capability, None).is_ok()
    }

    fn serves_method(&self, capability: HostCapability, method: Method) -> bool {
        self.claimant(capability, Some(method)).is_ok()
    }

    fn claim_generation(&self, capability: HostCapability, method: Method) -> Option<u64> {
        if capability == HostCapability::ModelProxy {
            return None;
        }
        select(&lock(&self.hosts), capability, Some(method)).map(|claim| claim.generation)
    }

    async fn request(&self, capability: HostCapability, method: Method, params: Value) -> Result<Value, HostError> {
        let claimant = self.claimant(capability, Some(method))?;
        self.ask(claimant, capability, method, params, None).await
    }

    async fn request_scoped(&self, capability: HostCapability, method: Method, params: Value, cancel: &CancellationToken) -> Result<Value, HostError> {
        let claimant = self.claimant(capability, Some(method))?;
        self.ask(claimant, capability, method, params, Some(cancel)).await
    }

    fn notify(&self, capability: HostCapability, method: Method, params: Value) -> Result<(), CoreError> {
        self.claimant(capability, Some(method))?
            .sink
            .send_control(notification_frame(method.as_str(), params))
            .map_err(|_| desktop_host_unavailable("claimantClosed"))
    }

    async fn request_streamed(
        &self,
        capability: HostCapability,
        method: Method,
        params: Value,
        on_event: &mut (dyn FnMut(Value) + Send),
    ) -> Result<Value, HostError> {
        self.streamed(capability, method, params, on_event, None).await
    }

    async fn request_streamed_duplex(
        &self,
        capability: HostCapability,
        method: Method,
        params: Value,
        on_event: &mut (dyn FnMut(Value) + Send),
        back_method: Method,
        back: tokio::sync::mpsc::UnboundedReceiver<Value>,
    ) -> Result<Value, HostError> {
        self.streamed(capability, method, params, on_event, Some((back_method, back))).await
    }

    fn stream_event(&self, from: ConnectionId, request: &Value, event: Value) -> bool {
        let Some(id) = request_id(request) else {
            return false;
        };
        self.connection(from).is_some_and(|conn| conn.host_stream_event(&id, event))
    }

    fn stream_alive(&self, from: ConnectionId, request: &Value) -> bool {
        let Some(id) = request_id(request) else {
            return false;
        };
        self.connection(from).is_some_and(|conn| conn.host_stream_alive(&id))
    }
}

/// The id a host echoes of its request, read in place (the wire form of [`RequestId`]).
fn request_id(request: &Value) -> Option<RequestId> {
    match request {
        Value::String(id) => Some(RequestId::String(id.clone())),
        Value::Number(id) => id.as_i64().map(RequestId::Integer),
        _ => None,
    }
}

impl Outgoing {
    /// A streamed request ([`HostChannel::request_streamed`]); with `back`, each value it yields goes to the same claimant as
    /// the notification it names, stamped with this request's id ([`HostChannel::request_streamed_duplex`]).
    async fn streamed(
        &self,
        capability: HostCapability,
        method: Method,
        params: Value,
        on_event: &mut (dyn FnMut(Value) + Send),
        mut back: Option<(Method, tokio::sync::mpsc::UnboundedReceiver<Value>)>,
    ) -> Result<Value, HostError> {
        let claimant = self.claimant(capability, Some(method))?;
        let id = self.next_host_id();
        let mut stream = claimant.register_host_stream(id.clone(), method).ok_or_else(|| HostError::from(desktop_host_unavailable("claimantClosed")))?;
        let _forget = ForgetOnDrop { conn: Arc::clone(&claimant), id: id.clone() };
        let request_id = id.clone();
        let back_id = serde_json::to_value(&id).unwrap_or(Value::Null);
        claimant.sink.send_control(request_frame(id, method.as_str(), params)).map_err(|_| HostError::from(desktop_host_unavailable("claimantClosed")))?;
        let mut cancel = AbandonOnDrop { conn: Arc::clone(&claimant), id: request_id, capability, answered: false };
        // The claimant vouches for the request or it is given up: the claim window until its first
        // sign of life, the lease after each one (a heartbeat or an event). Dropping the request
        // then sends the claimant `model/proxy/cancel`, as Node's expiry unpublishes the call.
        let lease = capability.lease();
        let mut claimed = false;
        loop {
            let window = lease.map(|lease| if claimed { lease.renew } else { lease.claim });
            let received = Scope::new().deadline(window.map(|window| Instant::now() + window)).run(stream.recv());
            let mut received = std::pin::pin!(received);
            let received = forward_back_until(received.as_mut(), &mut back, &claimant, &back_id).await;
            match received {
                Scoped::Done(Some(Streamed::Event(event))) => {
                    claimed = true;
                    on_event(event);
                }
                Scoped::Done(Some(Streamed::Alive)) => claimed = true,
                Scoped::Done(Some(Streamed::Done(reply))) => {
                    cancel.answered = true;
                    return method_not_found(reply);
                }
                Scoped::Done(None) => {
                    cancel.answered = true;
                    return Err(desktop_host_unavailable("claimantClosed").into());
                }
                Scoped::DeadlineExceeded => {
                    return Err(desktop_host_unavailable(if claimed { LEASE_LAPSED } else { NOT_CLAIMED }).into());
                }
                Scoped::Cancelled => return Err(desktop_host_unavailable("cancelled").into()),
            }
        }
    }
}

/// Waits on `received`; what the caller says to the claimant meanwhile goes out at once, to this claimant alone, stamped with
/// `back_id`; it renews nothing. Once the caller has nothing more to say, `back` becomes `None`.
async fn forward_back_until<T>(
    mut received: std::pin::Pin<&mut impl std::future::Future<Output = T>>,
    back: &mut Option<(Method, tokio::sync::mpsc::UnboundedReceiver<Value>)>,
    claimant: &Connection,
    back_id: &Value,
) -> T {
    loop {
        let next = std::future::poll_fn(|cx| {
            if let std::task::Poll::Ready(got) = std::future::Future::poll(received.as_mut(), cx) {
                return std::task::Poll::Ready(Ok(got));
            }
            match back.as_mut().map(|(_, rx)| rx.poll_recv(cx)) {
                Some(std::task::Poll::Ready(said)) => std::task::Poll::Ready(Err(said)),
                _ => std::task::Poll::Pending,
            }
        })
        .await;
        match next {
            Ok(got) => return got,
            Err(Some(mut said)) => {
                let Some((back_method, _)) = &*back else { continue };
                if let Value::Object(fields) = &mut said {
                    fields.insert("requestId".to_owned(), back_id.clone());
                }
                let _ = claimant.sink.send_control(notification_frame(back_method.as_str(), said));
            }
            Err(None) => *back = None,
        }
    }
}

impl ConnectionNotifier for Outgoing {
    fn notify(&self, to: ConnectionId, method: Method, params: Value) -> Result<(), CoreError> {
        self.connection(to)
            .ok_or(CoreError::ConnectionClosed)?
            .sink
            .send_control(notification_frame(method.as_str(), params))
            .map_err(|_| CoreError::ConnectionClosed)
    }
}
