//! Requests into the core and their replies.
//!
//! Non-control methods cross the seam as `(method, params)` with params already validated
//! against the protocol method table by the server; the owner decodes them into its own types.
//! This keeps every seam stable while method rows are added. Control-plane operations (C0) do
//! not use this path: they are the synchronous methods of [`crate::thread::RunControl`].

use std::sync::Arc;

use mixdog_protocol::Origin;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::feed::FeedSource;
use crate::feed::ResumeFrom;
use crate::feed::Window;
use crate::ids::ConnectionId;
use crate::ids::Method;
use crate::ids::OpId;

/// Who submitted a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    /// A client connection: a full core queue answers `queueFull` at once (RL §0.2).
    Connection(ConnectionId),
    /// An internal producer (scheduler, bots, webhooks, goal recovery): waits for queue
    /// capacity and is never answered with overload (P §7.3).
    Internal(&'static str),
}

/// What a desktop window's socket is for (the transport's `Mixdog-Window-Role`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowRole {
    /// The window's own main connection.
    Main,
    /// A socket the window keeps for the server connection `connection_id`.
    Server { connection_id: String },
}

/// The desktop window a connection belongs to: set by the server from the transport's record of the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowScope {
    pub id: Arc<str>,
    pub role: WindowRole,
}

/// Per-request context.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CallContext {
    pub caller: Caller,
    /// The origin the method table scopes this call by. For a connection, the transport's
    /// `ConnectionOrigin::origin()`, filled by the server when it decodes the request; for an
    /// internal producer, [`Origin::Local`]. Services read it here, never through a lookup.
    pub origin: Origin,
    /// Cancelled when the caller's connection closes (RL §4.4): queued lane jobs of the request
    /// are dropped at dequeue; admitted mutations still complete (they carry an op id).
    pub cancel: CancellationToken,
    /// What the service keeps alive until its answer is in the caller's outgoing queue (see [`AfterAnswer`]).
    pub after_answer: AfterAnswer,
    /// Where in the params an unpaired surrogate escape on the wire was read as U+FFFD (the request's
    /// `lone_surrogates`). Only free-text fields can be named here: the server refused every other place
    /// (mixdog-app-protocol `free_text`). A service refuses such text where Node refuses a lone code unit,
    /// or matches nothing with it where Node matched nothing. Empty for an internal producer.
    pub lone_surrogates: Vec<mixdog_js::LoneAt>,
    /// The window the calling connection is the socket of; `None` for any other connection and for an internal producer.
    pub window: Option<WindowScope>,
    /// Whether the calling connection is the current host claimant (`host/claim`), read by the server from its claim table.
    pub host_claimant: bool,
    /// Authenticated reconnect identity, supplied by the transport only for a paired relay peer.
    pub replay_principal: Option<Arc<str>>,
    /// Server-assigned identity for this accepted socket, distinct even across servers in one process.
    pub replay_socket: Option<u64>,
    /// Asks, when the request is applied (not when it was received: a blob it names may have been expanding while the claim
    /// changed hands), whether the calling connection is the current claimant of the visualize host role.
    pub visualize_claim: ClaimProbe,
}

/// The live answer to "is the caller the current claimant of the visualize host role".
/// Empty (always `None`) for an internal producer and a context built without a server.
#[derive(Clone, Default)]
pub struct ClaimProbe(Option<Arc<dyn Fn() -> bool + Send + Sync>>);

impl ClaimProbe {
    pub fn new(probe: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(probe)))
    }

    /// Whether the caller is the current claimant now.
    pub fn is_current(&self) -> bool {
        self.0.as_ref().is_some_and(|probe| probe())
    }
}

impl std::fmt::Debug for ClaimProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "ClaimProbe(live)" } else { "ClaimProbe(none)" })
    }
}

/// Guards a service hands the server to keep until the request's answer has been handed to the connection's outgoing queue (written,
/// or the connection gone, or the request dropped): what the call holds back must not overtake its answer. The server releases them right
/// after it queues the answer; every clone shares them, so they also end when the last clone of the request goes.
#[derive(Clone, Default)]
pub struct AfterAnswer(Arc<std::sync::Mutex<Vec<Box<dyn Send>>>>, AnswerQueued);

/// Whether a request's answer, a result or an error, entered its caller's outgoing queue: said by the server alone
/// ([`AfterAnswer::answered`]), before what the call kept is dropped. A request that ended any other way (its connection
/// gone before the answer was queued, the request dropped) never says it.
#[derive(Clone, Default)]
pub struct AnswerQueued(Arc<std::sync::atomic::AtomicBool>);

impl AnswerQueued {
    pub fn get(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl AfterAnswer {
    /// Keeps `guard` until the answer is queued.
    pub fn keep(&self, guard: impl Send + 'static) {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(Box::new(guard));
    }

    /// Drops what was kept: the request ended. The server calls it when no answer entered the outgoing queue, and
    /// [`answered`](Self::answered) when one did.
    pub fn release(&self) {
        let kept = std::mem::take(&mut *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        drop(kept);
    }

    /// The answer is in the outgoing queue: said, then what was kept is dropped, so a guard reads it as it goes.
    pub fn answered(&self) {
        self.1.0.store(true, std::sync::atomic::Ordering::SeqCst);
        self.release();
    }

    /// What a guard kept here reads at its drop: whether the answer was queued.
    pub fn queued(&self) -> AnswerQueued {
        self.1.clone()
    }

    /// A token cancelled when what is kept goes (the answer queued, or the last clone of the request gone): what the call starts that
    /// must not reach a client before its answer waits on it; its holder may cancel it earlier. Taken while the call runs.
    pub fn hold(&self) -> CancellationToken {
        let held = CancellationToken::new();
        self.keep(held.clone().drop_guard());
        held
    }
}

impl std::fmt::Debug for AfterAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kept = self.0.lock().map_or(0, |kept| kept.len());
        f.debug_tuple("AfterAnswer").field(&kept).finish()
    }
}

impl CallContext {
    pub fn connection(id: ConnectionId, origin: Origin, cancel: CancellationToken) -> Self {
        Self {
            caller: Caller::Connection(id),
            origin,
            cancel,
            after_answer: AfterAnswer::default(),
            lone_surrogates: Vec::new(),
            window: None,
            host_claimant: false,
            replay_principal: None,
            replay_socket: None,
            visualize_claim: ClaimProbe::default(),
        }
    }

    /// The same context for a connection that is a window's socket.
    #[must_use]
    pub fn with_window(mut self, window: Option<WindowScope>) -> Self {
        self.window = window;
        self
    }

    /// An in-process producer. It runs on this machine, so it has the `Local` origin, which
    /// every method-table row admits.
    pub fn internal(name: &'static str) -> Self {
        Self {
            caller: Caller::Internal(name),
            origin: Origin::Local,
            cancel: CancellationToken::new(),
            after_answer: AfterAnswer::default(),
            lone_surrogates: Vec::new(),
            window: None,
            host_claimant: false,
            replay_principal: None,
            replay_socket: None,
            visualize_claim: ClaimProbe::default(),
        }
    }
}

/// One request to a thread, the thread directory, or a domain service.
#[derive(Clone)]
pub struct CoreRequest {
    pub method: Method,
    pub params: Value,
    /// Required by methods marked `mutation` in the method table (the server checks presence).
    pub op: Option<OpId>,
    pub ctx: CallContext,
}

/// Methods whose params carry a secret value: a {:?} of the request hides them.
const SECRET_PARAMS: [&str; 3] = ["approval/provideSecret", "shell/prompt/answer", "shell/prompt/provideSecret"];

impl std::fmt::Debug for CoreRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let params: &dyn std::fmt::Debug = if SECRET_PARAMS.contains(&self.method.as_str()) { &"<redacted>" } else { &self.params };
        f.debug_struct("CoreRequest").field("method", &self.method).field("params", params).field("op", &self.op).field("ctx", &self.ctx).finish()
    }
}

/// The reply of a request.
pub enum Reply {
    /// The response `result`.
    Value(Value),
    /// A subscribing method (`thread/resume`, `thread/start`, `terminal/attach`, search, login
    /// flows, …): the server allocates the subscription id, calls [`crate::feed::subscribe`], adds
    /// `subscription{id, mode, epoch, startSeq}` to `result`, and writes the response with the
    /// attach's lane release.
    Subscribe(Subscribe),
}

pub struct Subscribe {
    pub result: Value,
    pub feed: Arc<dyn FeedSource>,
    /// Parsed from the request params by the owner.
    pub window: Window,
    pub resume_from: Option<ResumeFrom>,
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Reply::Value(value) => f.debug_tuple("Value").field(value).finish(),
            Reply::Subscribe(sub) => f
                .debug_struct("Subscribe")
                .field("result", &sub.result)
                .field("feed", &sub.feed.feed_id())
                .field("window", &sub.window)
                .field("resume_from", &sub.resume_from)
                .finish(),
        }
    }
}
