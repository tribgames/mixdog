//! The message processor (P §2.2, §4): one per server, shared by every connection. A
//! transport hands each inbound message of a connection to its [`ConnectionHandle`]; nothing
//! here waits, so a connection's socket reader never blocks on request work (P §7.3):
//!
//! 1. the initialize latch (`notInitialized`), method lookup, origin rule, lifecycle gate;
//! 2. admission through Node's call lanes ([`crate::lanes`]): a control call starts at once, any other waits its turn
//!    among the owners of its lane and is refused only past the lane's queue, with Node's message;
//! 3. typed decode against the generated method table;
//! 4. dispatch: C0 controls run inline on the caller, everything else becomes a task, queued
//!    under the key the method table declares (see [`crate::serialization`]) or free-running
//!    when the table declares none.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use mixdog_app_protocol::CLIENT_METHODS;
use mixdog_app_protocol::CLIENT_NOTIFICATIONS;
use mixdog_app_protocol::ClientRequest;
use mixdog_app_protocol::ErrorData;
use mixdog_app_protocol::InboundText;
use mixdog_app_protocol::JsonRpcError;
use mixdog_app_protocol::JsonRpcMessage;
use mixdog_app_protocol::JsonRpcNotification;
use mixdog_app_protocol::JsonRpcRequest;
use mixdog_app_protocol::JsonRpcResponse;
use mixdog_app_protocol::MethodSpec;
use mixdog_app_protocol::Mutation;
use mixdog_app_protocol::RequestClass;
use mixdog_app_protocol::RequestId;
use mixdog_app_protocol::boundary::validate;
use mixdog_app_protocol::boundary::window_scope;
use mixdog_app_protocol::decode_inbound_text;
use mixdog_app_protocol::free_text;
use mixdog_app_protocol::limits::CloseCode;
use mixdog_app_protocol::limits::LimitsViolation;
use mixdog_app_protocol::v1;
use mixdog_app_protocol::v2::feed::Subscription;
use mixdog_app_protocol::v2::feed::SubscriptionMode;
use mixdog_app_protocol::v2::op::OpState;
use mixdog_app_protocol::v2::op::OpStatusEntry;
use mixdog_app_protocol::v2::op::OpStatusResponse;
use mixdog_app_protocol::v2::thread::TurnInterruptParams;
use mixdog_app_protocol::v2::thread::TurnSteerParams;
use mixdog_app_protocol::v2::thread::TurnSteerResponse;
use mixdog_core_api::AfterAnswer;
use mixdog_core_api::CallContext;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreHandle;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::CoreState;
use mixdog_core_api::HostError;
use mixdog_core_api::Reply;
use mixdog_core_api::Subscribe;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::WindowRole;
use mixdog_core_api::call::WindowScope;
use mixdog_core_api::feed::AttachDecision;
use mixdog_core_api::feed::AttachMode;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::ResumeFrom;
use mixdog_core_api::feed::Window;
use mixdog_core_api::feed::subscribe;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::ServerRequestId;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use mixdog_core_api::ops::OpScope;
use mixdog_core_api::ops::OpStatus;
use mixdog_core_api::service::Admit;
use mixdog_core_api::thread::Decision;
use mixdog_core_api::thread::Stop;
use mixdog_core_api::thread::stop_reply;
use mixdog_protocol::Origin;
use mixdog_rt::TaskClass;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;

use crate::arrival_order::Ticket;
use crate::config::ServerConfig;
use crate::config::VersionOrder;
use crate::connection::Connection;
use crate::connection::Registered;
use crate::connection::Session;
use crate::connection::Slot;
use crate::connection::Sub;
use crate::error::error_body;
use crate::error::error_data;
use crate::error::internal;
use crate::frame::error_frame;
use crate::frame::error_notification_frame;
use crate::frame::response_frame;
use crate::lanes::CallLanes;
use crate::lanes::Lane;
use crate::lanes::Placed;
use crate::lanes::Refusal;
use crate::outgoing::Outgoing;
use crate::serialization::KeyedQueues;
use crate::serialization::QueueKey;
use crate::sharded::lock;

struct Admitted {
    request: JsonRpcRequest,
    spec: &'static MethodSpec,
    origin: Origin,
    slot: crate::connection::Slot,
    ticket: Option<Ticket>,
    accepted: Option<(mixdog_rt::CancellationToken, mixdog_core_api::handle::RequestGuard)>,
}

struct DispatchMeta<'a> {
    spec: &'static MethodSpec,
    after: &'a AfterAnswer,
    request_cancel: Option<mixdog_rt::CancellationToken>,
}

/// A request waiting in a call lane, or starting from it.
struct Job {
    conn: Arc<Connection>,
    request: JsonRpcRequest,
    spec: &'static MethodSpec,
    origin: Origin,
    /// The place of a visualize publication in its connection's arrival order, taken before the lanes saw it.
    ticket: Option<Ticket>,
    accepted: Option<(mixdog_rt::CancellationToken, mixdog_core_api::handle::RequestGuard)>,
}

/// `callLane` (`call-lanes.mjs:35`) for the method a Node call became: an abort, an approval answer and an unsubscribe never
/// queue; a create, read, submit and the project and terminal calls the desktop makes while the user waits queue behind a smaller
/// bound than the rest. The other control calls are control calls. Node's `session.subscribe` is interactive (`call-lanes.mjs:24`):
/// it is `thread/resume`, which waits behind its owner's earlier interactive calls like any other (recorded: `session-call-lanes`,
/// "an attach queues in the interactive lane"). `feed/subscribe` and `app/subscribe` are not `/call`s in Node: a phone opens its
/// feeds with the relay's `setRemoteLanes` (`remote-relay-client-calls.ts`, recorded in `phone-lifecycle`'s lane matrix, which
/// `tests/lane_pushes.rs` replays), a control-plane message that never enters a lane; they run where they arrive.
pub(crate) fn lane_of(spec: &MethodSpec) -> Lane {
    match spec.method {
        "thread/resume"
        | "thread/start"
        | "thread/read"
        | "turn/start"
        | "room/send"
        | "turn/steer"
        | "turn/takeover"
        | "turn/retryFailed"
        | "project/list"
        | "project/read"
        | "project/create"
        | "project/touch"
        | "project/update"
        | "project/delete"
        | "project/ensureDirectory"
        | "terminal/ensure"
        | "terminal/focus"
        | "terminal/dispose"
        | "terminal/profiles" => Lane::Interactive,
        "thread/approval/answer" | "thread/approval/answerNotification" => Lane::Critical,
        method if crate::node_calls::is_session_action(method) => Lane::Interactive,
        _ if spec.class == RequestClass::C0 => Lane::Critical,
        _ => Lane::Normal,
    }
}

/// `ownerKeyFor` (`call-route.mjs:21`): the session the call addresses, else the client.
fn owner_of(conn: &Connection, request: &JsonRpcRequest) -> String {
    match request.params.as_ref().and_then(|params| params.get("threadId")).and_then(Value::as_str).map(str::trim) {
        Some(thread) if !thread.is_empty() => format!("session:{thread}"),
        _ => format!("client:{}", conn.id),
    }
}

const INITIALIZE: &str = "initialize";
/// The host state keys whose updates must apply in connection arrival order. They never wait on each other.
fn host_publication_key(request: &JsonRpcRequest) -> Option<&str> {
    if request.method != "host/state/set" {
        return None;
    }
    request.params.as_ref()?.get("key")?.as_str()
}

/// The namespaces served by the thread directory and loaded threads; every other namespace
/// of the method table is a domain service.
const THREAD_NAMESPACES: [&str; 2] = ["thread", "turn"];

/// Thread reads the directory answers from the stored session, loaded or not: they never open
/// (load) the thread they name.
const STORED_READS: [&str; 6] =
    ["thread/items/list", "thread/items/read", "thread/turns/list", "thread/attachment/list", "thread/modelMessages/list", "thread/finalAnswer/read"];

/// Thread methods the directory serves whether or not the thread opens: `thread/delete` answers
/// for a session that is not there as Node does (`deleted: false` / `not-archived`), not
/// `threadNotFound`. `thread/fork` is served there for `inheritFrom`, which creates the heir's session before it looks the source up.
/// `thread/inheritancePreflight` reads its own thread and the source the directory looks up; no session actor serves it.
/// `thread/approval/answerNotification` and `thread/approval/answer` answer only an approval a loaded thread shows: they never
/// load one.
const DIRECTORY_SERVED: [&str; 5] =
    ["thread/delete", "thread/fork", "thread/inheritancePreflight", "thread/approval/answerNotification", "thread/approval/answer"];

/// What a transport does after handing a message over.
pub enum Inbound {
    Continue,
    /// A domain's bounded input buffer is full: stop reading this socket until the future
    /// resolves (TCP backpressure, P §7.3).
    Pause(Pin<Box<dyn Future<Output = ()> + Send>>),
    /// Close the connection with `code` once the frames already queued are written.
    Close(CloseCode),
}

/// Replay-only (`replay-controls`): a request a replay sends before it looks at the core's files, answered once every store a
/// call writes in the background has written what it was given (the core's service for it says which).
#[cfg(feature = "replay-controls")]
pub const REPLAY_STORES_SETTLED: &str = "replay/storesSettled";

/// Where a file was picked means something only when a window of this PC says it: a prompt from any other connection names
/// its files by what was stored of them alone.
fn drop_picked_paths(method: &str, params: &mut Value) {
    let input = match method {
        "turn/start" | "room/send" => "input",
        "thread/start" => "initialInput",
        _ => return,
    };
    for files in ["prompt", "options/pastedImages", "options/pastedTexts"] {
        let each: Vec<&mut Value> = match params.pointer_mut(&format!("/{input}/{files}")) {
            Some(Value::Array(files)) => files.iter_mut().collect(),
            Some(Value::Object(files)) => files.values_mut().collect(),
            _ => continue,
        };
        for file in each.into_iter().filter_map(Value::as_object_mut) {
            file.shift_remove("sourcePath");
        }
    }
}

/// The method-table origin of a registered connection, `None` for one that is gone or was
/// never registered (the transport's `ConnectionHub::origin_of`). Asked on every request.
pub type OriginOf = Arc<dyn Fn(ConnectionId) -> Option<Origin> + Send + Sync>;

/// The sink of the connection open/close lines.
pub type ConnectionLog = Arc<dyn Fn(&str) + Send + Sync>;

/// The desktop window a registered connection is the socket of, `None` for any other connection (the transport's
/// `ConnectionHub::connection_origin(id)` read as a [`WindowScope`]). Asked on every request.
pub type WindowOf = Arc<dyn Fn(ConnectionId) -> Option<WindowScope> + Send + Sync>;

/// The server: shared by every connection.
#[derive(Clone)]
pub struct AppServer {
    shared: Arc<Shared>,
}

impl AppServer {
    /// `outgoing` is the router the core was given as its `ServerRequestSink` and
    /// `HostChannel`.
    pub fn new(core: Arc<dyn CoreHandle>, outgoing: Arc<Outgoing>, origin_of: OriginOf, config: ServerConfig) -> Result<Self, LimitsViolation> {
        config.limits.check()?;
        Ok(Self {
            shared: Arc::new(Shared {
                lifecycle: core.lifecycle(),
                core,
                outgoing,
                origin_of,
                window_of: OnceLock::new(),
                connection_log: OnceLock::new(),
                config,
                queues: KeyedQueues::new(),
                lanes: Mutex::new(CallLanes::new()),
                checking: AtomicBool::new(false),
                #[cfg(test)]
                refs: OnceLock::new(),
            }),
        })
    }

    /// A test's own blob expander, in place of the process-wide one (which a test binary can install only once).
    #[cfg(test)]
    pub(crate) fn inject_param_refs(&self, refs: Arc<dyn crate::param_refs::ParamRefs>) {
        assert!(self.shared.refs.set(refs).is_ok(), "one expander per server");
    }

    /// Tells the server which connections are desktop windows' sockets; set once, before the first connection is accepted.
    /// The second call is refused and hands its argument back.
    pub fn set_window_of(&self, window_of: WindowOf) -> Result<(), WindowOf> {
        self.shared.window_of.set(window_of)
    }

    /// Where the connection open/close lines go (the daemon log); set once. A server without it logs nothing.
    pub fn set_connection_log(&self, log: ConnectionLog) -> Result<(), ConnectionLog> {
        self.shared.connection_log.set(log)
    }

    /// One line to the connection log, if one is set.
    pub fn log_connection(&self, line: &str) {
        if let Some(log) = self.shared.connection_log.get() {
            log(line);
        }
    }

    /// Registers an accepted, authenticated connection.
    pub fn open(&self, id: ConnectionId, sink: Arc<dyn mixdog_core_api::ConnectionSink>) -> ConnectionHandle {
        self.open_with_replay_principal(id, sink, None)
    }

    /// Registers an authenticated connection and its stable transport replay principal, when supplied.
    pub fn open_with_replay_principal(
        &self,
        id: ConnectionId,
        sink: Arc<dyn mixdog_core_api::ConnectionSink>,
        replay_principal: Option<Arc<str>>,
    ) -> ConnectionHandle {
        let conn = Arc::new(Connection::new(id, sink, replay_principal));
        self.shared.outgoing.register(Arc::clone(&conn));
        ConnectionHandle { shared: Arc::clone(&self.shared), conn }
    }
}

/// A host connection's binary frames, on their way to the core's media ([`CoreHandle::host_media`]).
struct CoreMedia(Arc<dyn CoreHandle>);

impl mixdog_core_api::HostMediaSink for CoreMedia {
    fn frame(&self, from: ConnectionId, frame: Bytes) {
        self.0.host_media().frame(from, frame);
    }
}

/// One connection, as the transport drives it. Dropping it is the close of the connection
/// (P §4.5): its gate closes, queued requests are discarded, subscriptions are detached and
/// it leaves server-request eligibility. Running requests finish and their responses are
/// dropped; pending approvals stay pending.
pub struct ConnectionHandle {
    shared: Arc<Shared>,
    conn: Arc<Connection>,
}

impl ConnectionHandle {
    pub fn id(&self) -> ConnectionId {
        self.conn.id
    }

    /// How many feed subscriptions the connection holds now (those the close will detach).
    pub fn subscription_count(&self) -> usize {
        self.conn.subscription_count()
    }

    /// One inbound text frame. Oversized and unparseable frames end the connection (P §3).
    pub fn on_text(&self, frame: &str) -> Inbound {
        match decode_inbound_text(frame, self.shared.config.limits.max_inbound_frame_bytes as usize) {
            InboundText::Message(message) => self.on_message(message),
            InboundText::TooLarge => Inbound::Close(CloseCode::FrameTooBig),
            InboundText::Invalid => Inbound::Close(CloseCode::InvalidFrame),
        }
    }

    pub fn on_message(&self, message: JsonRpcMessage) -> Inbound {
        let (shared, conn) = (&self.shared, &self.conn);
        match message {
            JsonRpcMessage::Request(request) => shared.on_request(conn, request),
            JsonRpcMessage::Notification(notification) => shared.on_notification(conn, notification),
            JsonRpcMessage::Response(response) => {
                shared.on_response(conn, response);
                Inbound::Continue
            }
            JsonRpcMessage::Error(error) => {
                shared.on_error_response(conn, error);
                Inbound::Continue
            }
        }
    }

    /// Whether this connection opted out of server notifications named `method`
    /// (`initialize` capabilities); false before `initialize`.
    pub fn opted_out(&self, method: &str) -> bool {
        self.conn.session().is_some_and(|session| session.opt_out_notification_methods.contains(method))
    }
}

impl Drop for ConnectionHandle {
    fn drop(&mut self) {
        let closed = self.conn.close();
        for sub in closed.subs {
            sub.feed.detach(sub.id);
        }
        self.shared.outgoing.unregister(&self.conn);
        // Last: the feed subscriptions and the server-request eligibility are gone, so the owners release what the connection held. Every end path
        // (clean close, transport error, heartbeat or slow-consumer close, server stop) ends the drive loop that owns this handle: once per connection.
        self.shared.core.connection_closed(self.conn.id);
    }
}

pub(crate) struct Shared {
    core: Arc<dyn CoreHandle>,
    outgoing: Arc<Outgoing>,
    origin_of: OriginOf,
    /// Set once by the composition; a server without it has no window connections.
    window_of: OnceLock<WindowOf>,
    connection_log: OnceLock<ConnectionLog>,
    config: ServerConfig,
    lifecycle: watch::Receiver<CoreState>,
    queues: KeyedQueues,
    lanes: Mutex<CallLanes<Job>>,
    /// A task is running the lanes' check phases; set and cleared under the `lanes` lock.
    checking: AtomicBool,
    #[cfg(test)]
    refs: OnceLock<Arc<dyn crate::param_refs::ParamRefs>>,
}

impl Shared {
    /// The blob expansion of one request's params: the process-wide expander, or the one a test injected.
    async fn expand(&self, method: &str, params: &mut Value, cancel: &mixdog_rt::CancellationToken) -> Result<(), CoreError> {
        #[cfg(test)]
        if let Some(refs) = self.refs.get() {
            return refs.expand(method, params, cancel).await;
        }
        crate::param_refs::expand(method, params, cancel).await
    }
}

type ReplyFuture = Pin<Box<dyn Future<Output = Result<Reply, CoreError>> + Send>>;

enum Dispatch {
    Ready(Result<Reply, CoreError>),
    Later(TaskClass, ReplyFuture),
}

pub(crate) fn method_index() -> &'static HashMap<&'static str, &'static MethodSpec> {
    static INDEX: OnceLock<HashMap<&'static str, &'static MethodSpec>> = OnceLock::new();
    INDEX.get_or_init(|| CLIENT_METHODS.iter().map(|spec| (spec.method, spec)).collect())
}

/// Whether `message` is for the control path: a C0 request, or a client's answer to a server or
/// host request. A reader that pauses on [`Inbound::Pause`] keeps reading and hands these on
/// first, so a `turn/interrupt` or an approval decision never waits behind a paused data frame.
pub fn is_control(message: &JsonRpcMessage) -> bool {
    match message {
        JsonRpcMessage::Request(request) => method_index().get(request.method.as_str()).is_some_and(|spec| spec.class == RequestClass::C0),
        JsonRpcMessage::Response(_) | JsonRpcMessage::Error(_) => true,
        JsonRpcMessage::Notification(_) => false,
    }
}

fn namespace(method: &'static str) -> &'static str {
    method.split_once('/').map_or(method, |(namespace, _)| namespace)
}

fn empty_result() -> Value {
    json!({})
}

/// A subscribe's `resumeFrom`, as the attach reads it.
fn fixed_resume(position: Option<mixdog_app_protocol::v2::feed::FeedPosition>) -> Option<ResumeFrom> {
    position.map(|position| ResumeFrom { position: FeedPosition { epoch: position.epoch, seq: position.seq }, window: Window::Fixed, positioned: None })
}

/// The device a client is shown as: its title, else its name.
fn device_of(client: &v1::ClientInfo) -> String {
    client.title.clone().unwrap_or_else(|| client.name.clone())
}

/// The response of a subscribing request: its `result` with subscription `sub` as `decision` attached it.
fn subscribed_frame(id: &RequestId, mut result: serde_json::Map<String, Value>, sub: &SubscriptionId, decision: &AttachDecision) -> Bytes {
    let subscription = Subscription {
        id: sub.clone(),
        mode: match decision.mode {
            AttachMode::Replay => SubscriptionMode::Replay,
            AttachMode::Snapshot => SubscriptionMode::Snapshot,
        },
        epoch: decision.epoch.clone(),
        start_seq: decision.start_seq,
        live_seq: decision.live_seq,
        replay_tail: decision.replay_tail,
    };
    result.insert("subscription".to_owned(), serde_json::to_value(subscription).expect("subscription serializes"));
    response_frame(id, &Value::Object(result))
}

impl Shared {
    /// Whether the answer entered the connection's outgoing queue: a closing connection no longer needs it.
    fn reject(&self, conn: &Connection, id: &RequestId, data: &ErrorData) -> bool {
        conn.sink.send_control(error_frame(id, data)).is_ok()
    }

    /// Answers `error` unless it is the internal "connection closed" race (never on the wire); whether it was queued.
    fn reject_core(&self, conn: &Connection, id: &RequestId, error: &CoreError) -> bool {
        !matches!(error, CoreError::ConnectionClosed) && self.reject(conn, id, &error_data(error))
    }

    fn on_request(self: &Arc<Self>, conn: &Arc<Connection>, request: JsonRpcRequest) -> Inbound {
        let id = request.id.clone();
        // No origin is no scope to judge the call by: refuse, never assume one.
        let Some(origin) = (self.origin_of)(conn.id) else {
            self.reject_core(conn, &id, &internal("request from a connection without an origin"));
            return Inbound::Continue;
        };
        if conn.session().is_none() && request.method != INITIALIZE {
            self.reject(conn, &id, &ErrorData::NotInitialized);
            return Inbound::Continue;
        }
        #[cfg(feature = "replay-controls")]
        if request.method == REPLAY_STORES_SETTLED {
            self.replay_stores_settled(conn, id, origin);
            return Inbound::Continue;
        }
        let Some(spec) = method_index().get(request.method.as_str()).copied() else {
            self.reject(conn, &id, &ErrorData::MethodNotFound { method: request.method });
            return Inbound::Continue;
        };
        let _poll_label = mixdog_rt::poll_label(spec.method);
        if !spec.allows(origin) {
            let denied = CoreError::PermissionDenied { method: spec.method.into(), origin };
            self.reject_core(conn, &id, &denied);
            return Inbound::Continue;
        }
        if let Some(window) = self.window(conn.id)
            && let Err(denied) = window_gate(&window, spec.method, request.params.as_ref())
        {
            let denied = CoreError::PermissionDenied { method: denied.method.into(), origin };
            self.reject_core(conn, &id, &denied);
            return Inbound::Continue;
        }
        if let Err(error) = self.lifecycle_gate(spec) {
            self.reject_core(conn, &id, &error);
            return Inbound::Continue;
        }
        // The handshake is a control-plane call (Node's `/client/register`): it never enters a lane.
        if request.method == INITIALIZE {
            let guard = self.request_guard(&request);
            return self.admitted(conn, Admitted { request, spec, origin, slot: Slot::new(guard, || {}), ticket: None, accepted: None });
        }
        let (lane, owner) = (lane_of(spec), owner_of(conn, &request));
        // The place is taken here, on the reader's turn and before the lanes (they are fair across owners, and the owner is a raw
        // top-level `threadId` of the params, whatever the method): from here every exit of the job gives the place up, by `release`
        // or by dropping the ticket.
        let ticket = match host_publication_key(&request) {
            Some("visualize") => Some(conn.state_order.reserve()),
            Some("browserDialogApprovalSessions") => Some(conn.browser_dialog_order.reserve()),
            _ => None,
        };
        let accepted =
            self.core.domain_for(spec.method).and_then(|domain| domain.accept_request(Method(spec.method), request.params.as_ref(), conn.id, &conn.cancel));
        let dispatched = lock(&self.lanes).dispatch(&owner, lane, Job { conn: Arc::clone(conn), request, spec, origin, ticket, accepted });
        if let Some((evicted, refusal)) = dispatched.displaced {
            self.refuse(&evicted.conn, &evicted.request.id, &refusal);
        }
        match dispatched.placed {
            Ok(Placed::Start(job)) => self.start(lane, owner, job),
            Ok(Placed::Queued) => {
                self.ensure_checks();
                Inbound::Continue
            }
            Err((job, refusal)) => {
                self.refuse(&job.conn, &job.request.id, &refusal);
                Inbound::Continue
            }
        }
    }

    /// The core is told of the request for as long as the guard is held.
    fn request_guard(&self, request: &JsonRpcRequest) -> mixdog_core_api::handle::RequestGuard {
        let no_params = Value::Null;
        self.core.request_started(&request.method, request.params.as_ref().unwrap_or(&no_params))
    }

    /// A call a lane lets go: it holds its place in the lane until it ends, and the lane is told then.
    fn start(self: &Arc<Self>, lane: Lane, owner: String, job: Job) -> Inbound {
        let _poll_label = mixdog_rt::poll_label(job.spec.method);
        let shared = Arc::clone(self);
        let slot = Slot::new(self.request_guard(&job.request), move || shared.ended(&owner, lane));
        self.admitted(&job.conn, Admitted { request: job.request, spec: job.spec, origin: job.origin, slot, ticket: job.ticket, accepted: job.accepted })
    }

    fn ended(self: &Arc<Self>, owner: &str, lane: Lane) {
        lock(&self.lanes).finished(owner, lane);
        self.ensure_checks();
    }

    /// The lanes' refusal, as the route answers it: `{ error: message }` (the status code is not on the wire).
    fn refuse(&self, conn: &Connection, id: &RequestId, refusal: &Refusal) {
        let refused = CoreError::DomainError { domain: "session".into(), code: None, message: Some(refusal.message.as_str().into()), detail: None };
        self.reject_core(conn, id, &refused);
    }

    /// Starts the task that runs the lanes' check phases (Node's `setImmediate` dispatch) unless one is running.
    fn ensure_checks(self: &Arc<Self>) {
        {
            let lanes = lock(&self.lanes);
            if !lanes.wants_check() || self.checking.swap(true, Ordering::AcqRel) {
                return;
            }
        }
        let shared = Arc::clone(self);
        mixdog_rt::spawn("call-lanes", TaskClass::Work, async move {
            loop {
                mixdog_rt::time::immediate().await;
                let started = lock(&shared.lanes).check_phase();
                for (lane, owner, job) in started {
                    // A queued call's own refusals and answers go to its connection; what a reader would do next is already done.
                    let _ = shared.start(lane, owner, job);
                }
                let more = {
                    let lanes = lock(&shared.lanes);
                    let more = lanes.wants_check();
                    if !more {
                        shared.checking.store(false, Ordering::Release);
                    }
                    more
                };
                if !more {
                    break;
                }
            }
        });
    }

    /// The desktop window `id` is the socket of.
    fn window(&self, id: ConnectionId) -> Option<WindowScope> {
        self.window_of.get().and_then(|window_of| window_of(id))
    }

    /// The context of a call `conn` makes: its origin, its window and whether it is the host claimant.
    fn context(&self, conn: &Connection, origin: Origin) -> CallContext {
        let mut ctx = CallContext::connection(conn.id, origin, conn.cancel.clone()).with_window(self.window(conn.id));
        ctx.host_claimant = self.outgoing.is_host_claimant(conn.id);
        ctx.replay_principal = conn.replay_principal.clone();
        ctx.replay_socket = Some(conn.replay_socket);
        // Read when the request is applied, not now: the claim may change hands while a blob it names is expanding.
        let (outgoing, id) = (Arc::clone(&self.outgoing), conn.id);
        ctx.visualize_claim = mixdog_core_api::call::ClaimProbe::new(move || outgoing.is_visualize_claimant(id));
        ctx
    }

    /// A request that holds its in-flight slot: its blob references are expanded (off the reader's turn, as a blob is read from
    /// disk), then it is checked, decoded and dispatched. A host publication with a `ticket` is handed on only
    /// when every earlier ticket of its connection has been given up, so a later one is never applied before an earlier one.
    fn admitted(self: &Arc<Self>, conn: &Arc<Connection>, call: Admitted) -> Inbound {
        let Admitted { mut request, spec, origin, slot, ticket, accepted } = call;
        if spec.method == INITIALIZE || !request.params.as_ref().is_some_and(has_blob_ref) {
            let Some(ticket) = ticket else {
                return self.checked(conn, request, spec, origin, slot, accepted);
            };
            let (shared, conn) = (Arc::clone(self), Arc::clone(conn));
            ticket.release(Box::new(move || {
                let _ = shared.checked(&conn, request, spec, origin, slot, accepted);
            }));
            return Inbound::Continue;
        }
        let shared = Arc::clone(self);
        let conn = Arc::clone(conn);
        mixdog_rt::spawn("param-refs", TaskClass::Work, async move {
            // The expansion ends when the blobs are read, are missing (refused at once) or the connection's cancellation ends
            // the read; a ticket is given up then, and with it the requests behind it go on.
            let expanded = match request.params.as_mut() {
                Some(params) => shared.expand(spec.method, params, &conn.cancel).await,
                None => Ok(()),
            };
            let run: crate::arrival_order::Release = match expanded {
                Ok(()) => Box::new(move || {
                    let _ = shared.checked(&conn, request, spec, origin, slot, accepted);
                }),
                Err(error) => Box::new(move || {
                    drop(accepted);
                    drop(slot);
                    shared.reject_core(&conn, &request.id, &error);
                }),
            };
            match ticket {
                Some(ticket) => ticket.release(run),
                None => run(),
            }
        });
        Inbound::Continue
    }
    /// A request whose params are final: checked, decoded and dispatched.
    fn checked(
        self: &Arc<Self>,
        conn: &Arc<Connection>,
        mut request: JsonRpcRequest,
        spec: &'static MethodSpec,
        origin: Origin,
        slot: crate::connection::Slot,
        accepted: Option<(mixdog_rt::CancellationToken, mixdog_core_api::handle::RequestGuard)>,
    ) -> Inbound {
        let _poll_label = mixdog_rt::poll_label(spec.method);
        let id = request.id.clone();
        if let Err(data) = frame_refusal(spec, &request) {
            drop(accepted);
            drop(slot);
            self.reject(conn, &id, &data);
            return Inbound::Continue;
        }
        if origin != Origin::Local
            && let Some(params) = &mut request.params
        {
            drop_picked_paths(spec.method, params);
        }
        // The owner decodes its own params from the raw value; the table decode below only
        // validates them and yields the scope and op.
        let params = request.params.clone();
        // A relay client is told the failure without the call's own secrets and without params it may not read.
        let answer = crate::relay_answer::RelayAnswer::of(origin, spec.method, params.as_ref());
        let cleaned = move |outcome: Result<Reply, CoreError>| match &answer {
            Some(answer) => answer.outcome(outcome),
            None => outcome,
        };
        let lone_surrogates = std::mem::take(&mut request.lone_surrogates);
        let typed = match ClientRequest::from_jsonrpc(request) {
            Ok(typed) => typed,
            Err(error) => {
                drop(accepted);
                drop(slot);
                self.reject(conn, &id, &error.into_error_data());
                return Inbound::Continue;
            }
        };
        if let ClientRequest::Initialize { params, .. } = typed {
            drop(accepted);
            drop(slot);
            return self.initialize(conn, &id, origin, params);
        }
        let scope = typed.serialization_scope();
        let params = params.unwrap_or_else(empty_result);
        // What the call keeps until its answer is queued ends right after `finish` queues it, or with the request if it never is.
        let after = AfterAnswer::default();
        // The one place a request's end is told to what it kept: with an answer in the outgoing queue, or without.
        let ended = |after: &AfterAnswer, queued: bool| if queued { after.answered() } else { after.release() };
        let (request_cancel, accepted_guard) = match accepted {
            Some((cancel, guard)) => (Some(cancel), Some(guard)),
            None => (None, None),
        };
        match self.dispatch(conn, (&id, origin), typed, (params, lone_surrogates), DispatchMeta { spec, after: &after, request_cancel }) {
            Dispatch::Ready(outcome) => {
                drop(accepted_guard);
                drop(slot);
                let queued = self.finish(conn, &id, cleaned(outcome));
                ended(&after, queued);
            }
            Dispatch::Later(class, work) => {
                let shared = Arc::clone(self);
                let owner = Arc::clone(conn);
                let run = mixdog_rt::label_future(spec.method, async move {
                    let _accepted = accepted_guard;
                    let outcome = cleaned(work.await);
                    drop(_accepted);
                    drop(slot);
                    let queued = match outcome {
                        // Off the reader's turn an answer waits for the control reserve's room: several large ones asked for
                        // at once (a list page beside a transcript read) follow each other instead of ending the connection.
                        Ok(Reply::Value(result)) => owner.sink.send_answer(response_frame(&id, &result)).await.is_ok(),
                        outcome => shared.finish(&owner, &id, outcome),
                    };
                    ended(&after, queued);
                });
                match scope {
                    Some(scope) => {
                        let (key, access) = QueueKey::resolve(scope, || conn.session().map(|session| session.client.name.clone()).unwrap_or_default());
                        self.queues.enqueue(key, access, conn.cancel.clone(), Box::pin(run));
                    }
                    None => {
                        mixdog_rt::spawn("request", class, run);
                    }
                }
            }
        }
        Inbound::Continue
    }

    /// [`REPLAY_STORES_SETTLED`]: answered by the service the core registers for it, outside the method table (no ordinary build
    /// has it), on the work runtime; a core that registers none answers it unclaimed.
    #[cfg(feature = "replay-controls")]
    fn replay_stores_settled(self: &Arc<Self>, conn: &Arc<Connection>, id: RequestId, origin: Origin) {
        let (shared, owner, core) = (Arc::clone(self), Arc::clone(conn), Arc::clone(&self.core));
        let request = CoreRequest { method: Method(REPLAY_STORES_SETTLED), params: empty_result(), op: None, ctx: self.context(conn, origin) };
        mixdog_rt::spawn("replay-stores-settled", TaskClass::Work, async move {
            let outcome = match core.domain_for(REPLAY_STORES_SETTLED) {
                Some(domain) => domain.call(request).await,
                None => Err(unclaimed(REPLAY_STORES_SETTLED)),
            };
            shared.finish(&owner, &id, outcome);
        });
    }

    /// Refuses what the core's lifecycle does not serve. C0 controls always pass, so a client
    /// can still subscribe, read op status and interrupt (P §11.1, §4.4).
    fn lifecycle_gate(&self, spec: &MethodSpec) -> Result<(), CoreError> {
        let unavailable = |detail: &str| CoreError::CapabilityUnavailable { capability: "core".into(), detail: detail.into() };
        match &*self.lifecycle.borrow() {
            CoreState::Serving => Ok(()),
            CoreState::Migrating(progress) if spec.class != RequestClass::C0 => {
                Err(CoreError::CoreMigrating { kind: progress.kind.clone(), done: progress.done, total: progress.total })
            }
            CoreState::Migrating(_) => Ok(()),
            // New work is refused; reads continue until the connections close.
            CoreState::Draining { reason } => {
                let reads = spec.mutation == Mutation::None && spec.class != RequestClass::C3;
                if spec.class == RequestClass::C0 || reads { Ok(()) } else { Err(CoreError::ServerShuttingDown { drain_reason: *reason }) }
            }
            CoreState::Booting => Err(unavailable("booting")),
            CoreState::Stopped => Err(unavailable("stopped")),
            _ => Err(unavailable("unavailable")),
        }
    }

    fn core_state(&self) -> Result<v1::CoreState, CoreError> {
        match &*self.lifecycle.borrow() {
            CoreState::Serving => Ok(v1::CoreState::Serving),
            CoreState::Migrating(progress) => Ok(v1::CoreState::Migrating { kind: progress.kind.to_string(), done: progress.done, total: progress.total }),
            CoreState::Draining { reason } => Ok(v1::CoreState::Draining { reason: *reason }),
            _ => Err(CoreError::CapabilityUnavailable { capability: "core".into(), detail: "notServing".into() }),
        }
    }

    fn initialize(&self, conn: &Arc<Connection>, id: &RequestId, origin: Origin, params: v1::InitializeParams) -> Inbound {
        let _poll_label = mixdog_rt::poll_label(INITIALIZE);
        if conn.session().is_some() {
            self.reject(conn, id, &ErrorData::AlreadyInitialized);
            return Inbound::Continue;
        }
        let window = self.window(conn.id);
        if window.is_some()
            && let Err(denied) = window_scope::allows_initialize(&params)
        {
            self.reject_core(conn, id, &CoreError::PermissionDenied { method: denied.method.into(), origin });
            return Inbound::Continue;
        }
        let core_state = match self.core_state() {
            Ok(state) => state,
            Err(error) => {
                self.reject_core(conn, id, &error);
                return Inbound::Continue;
            }
        };
        let config = &self.config;
        let refusal = |make: fn(String, String) -> ErrorData| make(config.server_version.clone(), params.client_info.version.clone());
        let refused = match (config.version_gate)(&params.client_info) {
            VersionOrder::Equal => None,
            VersionOrder::ClientOlder => Some(refusal(|server_version, client_version| ErrorData::ClientOutdated { server_version, client_version })),
            VersionOrder::ClientNewer => Some(refusal(|server_version, client_version| ErrorData::ServerOutdated { server_version, client_version })),
        };
        if let Some(data) = refused {
            self.reject(conn, id, &data);
            return Inbound::Close(CloseCode::VersionRefused);
        }
        let capabilities = params.capabilities.unwrap_or_default();
        let feed_ranges = capabilities.feed_ranges == Some(true);
        let section_patches = capabilities.section_patches == Some(true);
        let client = params.client_info;
        let device = device_of(&client);
        let kind = client.kind;
        let session = Session {
            opt_out_notification_methods: capabilities.opt_out_notification_methods.unwrap_or_default().into_iter().collect(),
            approvals_inbox: capabilities.approvals_inbox.unwrap_or(false),
            host: capabilities.host,
            model_proxy: capabilities.model_proxy.unwrap_or(false),
            open_pages: capabilities.open_pages.unwrap_or(false),
            client,
            origin,
            view: window.is_some(),
        };
        if conn.initialize(session).is_err() {
            self.reject(conn, id, &ErrorData::AlreadyInitialized);
            return Inbound::Continue;
        }
        if feed_ranges {
            conn.sink.coalesce_appends();
        }
        if section_patches {
            conn.sink.patch_sections();
        }
        // Before the response: a host sends its first picture only after it read that its media was taken.
        if conn.session().and_then(|session| session.host.as_ref()).is_some_and(|host| host.media) {
            conn.sink.accept_host_media(Arc::new(CoreMedia(Arc::clone(&self.core))));
        }
        if let Some(display) = capabilities.tool_output {
            conn.sink.cut_tool_output(display.chars as usize, display.lines as usize);
        }
        // Before the response: the client sends nothing the registry must know about until it has read it.
        let device = self.core.connection_opened(conn.id, origin, &device, kind);
        let response = v1::InitializeResponse {
            defaults_separation: Some(config.defaults_separation.clone()),
            user_agent: config.user_agent.clone(),
            platform_family: config.platform_family.clone(),
            platform_os: config.platform_os.clone(),
            server_version: config.server_version.clone(),
            server_build: config.server_build.clone(),
            server_instance_id: config.server_instance_id.clone(),
            core_state,
            limits: config.limits.clone(),
            capabilities: {
                let mut capabilities = config.capabilities.clone();
                capabilities.remote = mixdog_app_protocol::remote_flags::remote_capabilities((config.native_push)());
                capabilities
            },
            connection: v1::ConnectionInfo { origin, device, window: window.map(|window| window.id.to_string()) },
        };
        let result = serde_json::to_value(response).expect("initialize response serializes");
        let _ = conn.sink.send_control(response_frame(id, &result));
        // Eligibility starts only now, behind the response; what was published meanwhile is
        // delivered here, and an approvals-inbox connection gets every pending request.
        conn.finish_handshake();
        // One registration per desktop: its own connection. A window's socket is a view of it.
        if let Some(kind) = conn.session().filter(|session| !session.view).map(|session| session.client.kind) {
            self.outgoing.client_registered(kind);
        }
        if conn.session().is_some_and(|session| session.model_proxy) {
            self.outgoing.serve_model_proxy(conn);
        }
        self.outgoing.redeliver(conn);
        Inbound::Continue
    }

    fn dispatch(
        self: &Arc<Self>,
        conn: &Arc<Connection>,
        (id, origin): (&RequestId, Origin),
        request: ClientRequest,
        (params, lone_surrogates): (Value, Vec<mixdog_app_protocol::rpc::LoneAt>),
        meta: DispatchMeta<'_>,
    ) -> Dispatch {
        match request {
            ClientRequest::AppSubscribe { params: app, .. } => Dispatch::Ready(Ok(Reply::Subscribe(Subscribe {
                result: empty_result(),
                feed: self.core.app_feed(),
                window: Window::Fixed,
                resume_from: fixed_resume(app.resume_from),
            }))),
            ClientRequest::FeedSubscribe { params: sub, .. } => {
                Dispatch::Ready(match self.core.scoped_feed(&sub.feed_id) {
                    // The feed's scope may end between this lookup and the attach; the attach
                    // then answers `connectionClosed`, as for any subscription racing a close.
                    Some(feed) => {
                        Ok(Reply::Subscribe(Subscribe { result: empty_result(), feed, window: Window::Fixed, resume_from: fixed_resume(sub.resume_from) }))
                    }
                    None => Err(CoreError::InvalidParams { path: "feedId".into(), expected: "the id of a live scoped feed".into() }),
                })
            }
            ClientRequest::FeedUnsubscribe { params, .. } => Dispatch::Ready(self.unsubscribe(conn, &params.feed_id)),
            ClientRequest::FeedHeads { params, .. } => {
                use mixdog_app_protocol::v2::feed;
                let head = |source: Arc<dyn mixdog_core_api::FeedSource>| {
                    let position = source.position();
                    feed::FeedPosition { epoch: position.epoch, seq: position.seq }
                };
                let (feed_ids, positions) = match params.feed_ids {
                    Some(ids) => (None, ids.iter().map(|id| conn.live_feed(id).map(head)).collect()),
                    None => {
                        let (ids, positions) = conn.live_feeds().into_iter().map(|(id, source)| (id, Some(head(source)))).unzip();
                        (Some(ids), positions)
                    }
                };
                Dispatch::Ready(reply_value(&feed::FeedHeadsResponse { feed_ids, positions }))
            }
            ClientRequest::ThreadUnsubscribe { params, .. } => {
                let feed = FeedId::from(params.thread_id.as_str());
                Dispatch::Ready(self.unsubscribe(conn, &feed))
            }
            ClientRequest::TurnInterrupt { params, .. } => self.interrupt(self.context(conn, origin), params),
            ClientRequest::TurnSteer { params, .. } => Dispatch::Ready(self.steer(conn.id, id, params)),
            ClientRequest::OpStatus { params, .. } => {
                let core = Arc::clone(&self.core);
                let ctx = self.context(conn, origin);
                // A rejection read back carries the text of a call whose secrets are no longer at hand: a relay is not told it.
                let relay = crate::relay_answer::RelayAnswer::stored(Some(origin));
                let remote_access_for_relay = origin == Origin::Relay && params.scope.0 == "remoteAccess";
                Dispatch::Later(
                    TaskClass::Work,
                    Box::pin(async move {
                        let scope = match params.scope.0.strip_prefix("thread:") {
                            Some(thread) => OpScope::Thread(ThreadId::from(thread)),
                            None => OpScope::Domain(params.scope.0.as_str().into()),
                        };
                        let statuses = core.ops().status(&scope, &params.op_ids, params.fence, &ctx).await?;
                        op_status_reply(params.op_ids, statuses, relay.as_ref(), remote_access_for_relay)
                    }),
                )
            }
            ClientRequest::HostClaim { params, .. } => {
                let shared = Arc::clone(self);
                let conn = Arc::clone(conn);
                let spec = meta.spec;
                // A window is never the host: the method table refuses it already, and this is the second line.
                let window = self.window(conn.id).is_some();
                Dispatch::Later(
                    TaskClass::Work,
                    Box::pin(async move {
                        if window {
                            return Err(CoreError::PermissionDenied { method: spec.method.into(), origin });
                        }
                        let declared = conn.session().is_some_and(|session| session.host.is_some());
                        if !declared {
                            return Err(CoreError::CapabilityUnavailable { capability: "host".into(), detail: "notDeclared".into() });
                        }
                        shared.outgoing.claim(params.host_id, &conn, params.serves.map(|listed| listed.into_iter().collect()), params.resources);
                        Ok(Reply::Value(empty_result()))
                    }),
                )
            }
            _ => {
                let op = request.op().map(|(_, op)| op.clone());
                self.route(conn, origin, (params, lone_surrogates), op, meta)
            }
        }
    }

    fn route(
        &self,
        conn: &Connection,
        origin: Origin,
        (params, lone_surrogates): (Value, Vec<mixdog_app_protocol::rpc::LoneAt>),
        op: Option<OpId>,
        meta: DispatchMeta<'_>,
    ) -> Dispatch {
        let DispatchMeta { spec, after, request_cancel } = meta;
        let mut ctx = self.context(conn, origin);
        if let Some(cancel) = request_cancel {
            ctx.cancel = cancel;
        }
        // Raw params may contain blob refs. Check the final target before it can reach an op gate.
        if let Some(window) = &ctx.window
            && let Err(denied) = window_gate(window, spec.method, Some(&params))
        {
            return Dispatch::Ready(Err(CoreError::PermissionDenied { method: denied.method.into(), origin }));
        }
        ctx.after_answer = after.clone();
        ctx.lone_surrogates = lone_surrogates;
        let namespace = namespace(spec.method);
        let thread = THREAD_NAMESPACES.contains(&namespace).then(|| params.get("threadId").and_then(Value::as_str).map(ThreadId::from)).flatten();
        let request = CoreRequest { method: Method(spec.method), params, op, ctx };
        let core = Arc::clone(&self.core);
        if THREAD_NAMESPACES.contains(&namespace) && core.domain_for(spec.method).is_none() {
            // A control that targets a loaded thread stays on RT-C; a cold open awaits the
            // core's load jobs and so runs on RT-W.
            let loaded = thread.as_ref().is_some_and(|id| core.threads().get(id).is_some());
            // A takeover ends the running turn, as a Stop does: on a loaded thread it does not wait behind other work.
            let control = spec.class == RequestClass::C0 || spec.method == "turn/takeover";
            let class = if control && loaded { TaskClass::Control } else { TaskClass::Work };
            return Dispatch::Later(
                class,
                Box::pin(async move {
                    match thread {
                        Some(id) if !STORED_READS.contains(&request.method.0) && !DIRECTORY_SERVED.contains(&request.method.0) => {
                            match core.threads().open(&id, &request.ctx).await {
                                Ok(handle) => handle.request(request).await,
                                Err(CoreError::ThreadNotFound { .. }) if request.method.0 == "thread/read" => core.threads().read_vanished(&id, request).await,
                                Err(error) => Err(error),
                            }
                        }
                        _ => core.threads().request(request).await,
                    }
                }),
            );
        }
        Dispatch::Later(
            TaskClass::Work,
            Box::pin(async move {
                match core.domain_for(spec.method) {
                    Some(domain) => domain.call(request).await,
                    None => Err(unclaimed(spec.method)),
                }
            }),
        )
    }

    fn unsubscribe(&self, conn: &Connection, feed: &FeedId) -> Result<Reply, CoreError> {
        if let Some(sub) = conn.remove_subscription(feed) {
            sub.feed.detach(sub.id);
        }
        Ok(Reply::Value(empty_result()))
    }

    /// `turn/interrupt` (C0, R12): the control plane of a loaded thread, never a load.
    /// A turn that is named must be the running one of a loaded thread; none named stops the thread's active turn, and a
    /// thread with none (or not loaded) is idle: its answer is Node's `aborted: false` (SPEC R12, amended).
    fn interrupt(&self, ctx: CallContext, params: TurnInterruptParams) -> Dispatch {
        let TurnInterruptParams { thread_id, turn_id, restore_prompt, submission_id } = params;
        // A room log's Stop is the room's, loaded log or not (`agentRooms.stop`): it acts on the room's scheduler state.
        // It latches at once; its success waits for every member stop it owes to be durable, else answers that failure.
        if let Some(stopped) = self.core.threads().stop_room(&thread_id) {
            return Dispatch::Later(
                TaskClass::Work,
                Box::pin(async move {
                    stopped.saved.await?;
                    Ok(Reply::Value(stop_reply(None, stopped.stopped)))
                }),
            );
        }
        let thread = match &turn_id {
            Some(turn) => match self.loaded_thread(&thread_id, turn) {
                Ok(thread) => Some(thread),
                Err(error) => return Dispatch::Ready(Err(error)),
            },
            None => self.core.threads().get(&thread_id),
        };
        let Some(thread) = thread else {
            return Dispatch::Ready(Ok(Reply::Value(stop_reply(None, false))));
        };
        let stop = Stop { turn: turn_id, restore_prompt, submission_id, ctx };
        Dispatch::Later(
            TaskClass::Control,
            Box::pin(async move {
                let reply = thread.stop(stop).await?;
                Ok(Reply::Value(reply))
            }),
        )
    }

    /// `turn/steer` (C0, R10, R12).
    fn steer(&self, from: ConnectionId, id: &RequestId, params: TurnSteerParams) -> Result<Reply, CoreError> {
        // A request that names no turn steers the thread's active one, if it has one.
        let thread = match &params.expected_turn_id {
            Some(turn) => self.loaded_thread(&params.thread_id, turn)?,
            None => {
                self.core.threads().get(&params.thread_id).ok_or_else(|| CoreError::TurnNotActive { thread_id: params.thread_id.clone(), turn_id: None })?
            }
        };
        // `RunControl::steer` still takes an input and an op id; the wire carries neither
        // (contract change request), so the entry is named and the call keyed by this request.
        let op = OpId::from(format!("steer:{from}:{id}"));
        thread.steer(params.expected_turn_id.as_ref(), json!({ "queuedId": params.queued_id }), op)?;
        reply_value(&TurnSteerResponse { accepted: true, queued_id: params.queued_id })
    }

    /// A control never loads a thread: one that is not loaded has no active turn.
    fn loaded_thread(&self, thread: &ThreadId, turn: &TurnId) -> Result<Arc<dyn ThreadHandle>, CoreError> {
        self.core.threads().get(thread).ok_or_else(|| CoreError::TurnNotActive { thread_id: thread.clone(), turn_id: Some(turn.clone()) })
    }

    /// Writes the outcome of a request; whether its answer, a result or an error, entered the connection's outgoing queue.
    /// The slot of the request is already free.
    fn finish(&self, conn: &Connection, id: &RequestId, outcome: Result<Reply, CoreError>) -> bool {
        match outcome {
            Ok(Reply::Value(result)) => conn.sink.send_control(response_frame(id, &result)).is_ok(),
            Ok(Reply::Subscribe(sub)) => self.finish_subscribe(conn, id, sub),
            Err(error) => self.reject_core(conn, id, &error),
        }
    }

    /// [`finish`](Self::finish) of a subscribing reply.
    fn finish_subscribe(&self, conn: &Connection, id: &RequestId, sub: Subscribe) -> bool {
        let Subscribe { result, feed, window, resume_from } = sub;
        let Value::Object(result) = result else {
            let error = internal("subscribing reply without an object result");
            return self.reject_core(conn, id, &error);
        };
        let feed_id = feed.feed_id();
        let carried = resume_from.as_ref().and_then(|resume| {
            conn.answer_held_subscription(&feed_id, |held| {
                let decision = feed.carries(held, &window, resume)?;
                Some(conn.sink.send_control(subscribed_frame(id, result.clone(), held, &decision)))
            })
        });
        if let Some(sent) = carried {
            return sent.is_ok();
        }
        let sub_id = conn.next_subscription_id();
        let attached = match subscribe(&feed, sub_id.clone(), window, resume_from, &*conn.sink) {
            Ok(attached) => attached,
            Err(error) => return self.reject_core(conn, id, &error),
        };
        let frame = subscribed_frame(id, result, &sub_id, &attached.decision);
        let registered = conn.register_subscription(feed_id.clone(), Sub { id: sub_id.clone(), feed: Arc::clone(&feed), live: false });
        match registered {
            Registered::ConnectionClosed => {
                feed.detach(sub_id);
                return false;
            }
            Registered::Replaced(Some(old)) => old.feed.detach(old.id),
            Registered::Replaced(None) => {}
        }
        let release = attached.release;
        if conn.send_attach_response(&feed_id, &sub_id, || conn.sink.send_control_release(frame, release)).is_err() {
            return false;
        }
        if feed_id == FeedId::from(mixdog_app_protocol::v2::feed::APP_FEED_ID) {
            if conn.is_desktop_on(&feed_id) {
                self.outgoing.desktop_ready();
            }
            self.outgoing.app_feed_live(conn);
        }
        self.outgoing.redeliver(conn);
        true
    }

    /// A response of a client: the answer to a `host/*` request it serves, or a decision on
    /// a server request (P §8.4 step 1). The first valid decision wins in the owning actor;
    /// a response for a request that is gone or was never delivered here is dropped.
    fn on_response(&self, conn: &Connection, response: JsonRpcResponse) {
        let Some(session) = conn.session() else {
            return;
        };
        let JsonRpcResponse { id, result, lone_surrogates } = response;
        // A `host/*` answer that held a lone surrogate outside its free-text fields ([`free_text`]) fails its request.
        let free = conn.host_request_method(&id).is_some_and(|method| free_text::refused(free_text::Kind::Answer, method.as_str(), &lone_surrogates).is_none());
        let (reply, decision) = if lone_surrogates.is_empty() || free { (Ok(result), None) } else { (Err(lone_answer()), Some(result)) };
        let Err(back) = conn.complete_host_request(&id, reply) else {
            return;
        };
        let Some(result) = decision.or_else(|| back.ok()) else {
            return;
        };
        let request = ServerRequestId(id.to_string());
        let Some((thread, method)) = self.outgoing.owner_for_response(&request, conn.id) else {
            return;
        };
        // A decision holding a lone surrogate outside its free-text fields decides nothing: the request stays open.
        if let Some(at) = free_text::refused(free_text::Kind::Answer, method.as_str(), &lone_surrogates) {
            let _ = conn.sink.send_control(error_notification_frame(&lone_refusal("result", at)));
            return;
        }
        let Some(handle) = self.core.threads().get(&thread) else {
            return;
        };
        // As for a request: no origin is no transport to judge the answer by, so it decides nothing.
        let Some(origin) = (self.origin_of)(conn.id) else {
            return;
        };
        let client = &session.client;
        let decision = Decision { request, connection: conn.id, device: device_of(client), connection_kind: client.kind, origin, result };
        if let Err(error) = handle.decide(decision) {
            // A relay connection is not told what a refused decision's error carries beyond its kind.
            let error = crate::relay_answer::RelayAnswer::stored_error(Some(origin), error);
            let _ = conn.sink.send_control(error_notification_frame(&error_data(&error)));
        }
    }

    /// An error response of a client does not resolve a server request (P §8.4 step 6); for a
    /// `host/*` request it is the request's failure.
    fn on_error_response(&self, conn: &Connection, response: JsonRpcError) {
        // An error answer has no free-text field: one that held a lone surrogate fails its request as a refused answer does,
        // so no consumer reads its U+FFFD-substituted message or data.
        let failed = if response.lone_surrogates.is_empty() {
            HostError::Rpc { code: response.error.code, message: response.error.message.clone(), data: response.error.data.clone() }
        } else {
            lone_answer()
        };
        let _ = conn.complete_host_request(&response.id, Err(failed));
    }

    /// Client notifications take no slot and are never dropped (P §7.3, X11).
    fn on_notification(&self, conn: &Connection, notification: JsonRpcNotification) -> Inbound {
        if conn.session().is_none() {
            return Inbound::Continue;
        }
        let Some(spec) = CLIENT_NOTIFICATIONS.iter().find(|spec| spec.method == notification.method) else {
            return Inbound::Continue;
        };
        if spec.method == "initialized" {
            return Inbound::Continue;
        }
        let _poll_label = mixdog_rt::poll_label(spec.method);
        // A notification holding a lone surrogate outside its free-text fields is dropped: it has no effect.
        if free_text::refused(free_text::Kind::Notification, spec.method, &notification.lone_surrogates).is_some() {
            return Inbound::Continue;
        }
        let Some(domain) = self.core.domain_for(spec.method) else {
            return Inbound::Continue;
        };
        let params = notification.params.unwrap_or(Value::Null);
        match domain.notify(Method(spec.method), params, conn.id) {
            Admit::Accepted => Inbound::Continue,
            Admit::Pause(resume) => Inbound::Pause(resume),
        }
    }
}

/// The refusal of a frame that held a lone surrogate outside its free-text fields ([`free_text`]): no shipped client sends one
/// there, so the frame is refused whole and nothing acts on it (decisions.md "frame-lone-surrogate"). `what` names the payload;
/// a place outside it (the id) keeps its own pointer.
fn lone_refusal(what: &str, at: &str) -> ErrorData {
    let path = at.strip_prefix('#').map_or_else(|| format!("{what}{at}"), str::to_owned);
    // The sentence names the field: it is what a client shows a person (remote-protocol-files.ts `failure`, protocol-client
    // `ClientFailure`), and the person has to know which text to fix.
    let expected = format!("text without unpaired surrogates (a lone \\ud800-\\udfff escape) in {path}");
    ErrorData::InvalidParams { path, expected }
}

/// The failure of a `host/*` request whose answer held a lone surrogate outside its free-text fields.
fn lone_answer() -> HostError {
    HostError::Rpc { code: mixdog_app_protocol::error::INVALID_PARAMS, message: "The answer contains unpaired Unicode surrogates.".into(), data: None }
}

/// The answer for a method no service claims.
fn unclaimed(method: &str) -> CoreError {
    CoreError::CapabilityUnavailable { capability: method.into(), detail: "unclaimed".into() }
}

/// Whether a window-scoped connection may call `method`: refused are the host-role methods, and for a server-role window a
/// `connectionId` that is not its own connection.
fn window_gate(window: &WindowScope, method: &str, params: Option<&Value>) -> Result<(), window_scope::WindowDenial> {
    window_scope::allows(method)?;
    match &window.role {
        WindowRole::Server { connection_id } => {
            let requested = params.and_then(|params| params.get("connectionId")).and_then(Value::as_str);
            window_scope::server_window_allows(connection_id, requested)
        }
        WindowRole::Main => Ok(()),
    }
}

/// Whether a `{"$blobRef": ..}` object is anywhere in `value` (object keys and array entries only: no string is read).
fn has_blob_ref(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.contains_key("$blobRef") || object.values().any(has_blob_ref),
        Value::Array(entries) => entries.iter().any(has_blob_ref),
        _ => false,
    }
}

/// The refusal a request's final params earn before decoding: the shape rules, a lone surrogate outside free text (named by field,
/// before any validator reads the U+FFFD it would refuse with a less precise reason) and the method's validator.
fn frame_refusal(spec: &MethodSpec, request: &JsonRpcRequest) -> Result<(), Box<ErrorData>> {
    precheck(spec, request.params.as_ref())?;
    if let Some(at) = free_text::refused(free_text::Kind::Request, spec.method, &request.lone_surrogates) {
        return Err(Box::new(lone_refusal(&format!("{}.params", spec.method), at)));
    }
    if spec.method != INITIALIZE {
        validate::check(spec.method, request.params.as_ref())?;
    }
    Ok(())
}

/// Request shape rules that hold for every method (P §4.3, §9.1), checked on the raw params
/// so the answer is the specific reason rather than a decode failure.
fn precheck(spec: &MethodSpec, params: Option<&Value>) -> Result<(), Box<ErrorData>> {
    let object = params.and_then(Value::as_object);
    if object.is_some_and(|params| params.contains_key("device")) {
        return Err(Box::new(ErrorData::InvalidParams { path: "device".to_owned(), expected: "absent: the host stamps the device".to_owned() }));
    }
    if matches!(spec.mutation, Mutation::Op(_)) && !object.is_some_and(|params| params.contains_key("opId")) {
        return Err(Box::new(ErrorData::OpIdRequired));
    }
    Ok(())
}

fn reply_value(value: &impl serde::Serialize) -> Result<Reply, CoreError> {
    Ok(Reply::Value(serde_json::to_value(value).expect("fixed reply serializes")))
}

/// `relay`: the cleaner of a relay connection's read, which tells a stored rejection without what a phone must not see.
fn op_status_reply(
    op_ids: Vec<OpId>,
    statuses: Vec<OpStatus>,
    relay: Option<&crate::relay_answer::RelayAnswer>,
    remote_access_for_relay: bool,
) -> Result<Reply, CoreError> {
    if statuses.len() != op_ids.len() {
        return Err(internal("op index answered another number of ids"));
    }
    let ops = op_ids
        .into_iter()
        .zip(statuses)
        .map(|(op_id, status)| OpStatusEntry {
            op_id,
            state: match status {
                OpStatus::Applied { seq, result } => OpState::Applied {
                    seq,
                    // This scope also records host-only provisioning replies. The relay's mutations only return booleans.
                    result: if remote_access_for_relay { result.filter(Value::is_boolean) } else { result },
                },
                OpStatus::Rejected { error } => OpState::Rejected {
                    error: error_body(&match relay {
                        Some(relay) => relay.error(error),
                        None => error,
                    }),
                },
                OpStatus::InProgress => OpState::InProgress,
                OpStatus::ExternalUnknown { effect, target } => OpState::ExternalUnknown { effect: effect.to_string(), target: target.to_string() },
                OpStatus::NotApplied => OpState::NotApplied,
                OpStatus::Expired => OpState::Expired,
            },
        })
        .collect();
    reply_value(&OpStatusResponse { ops })
}
