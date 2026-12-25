//! The `browser/command` domain: UI-originated in-app browser control, forwarded to the desktop
//! host as `host/browser/command{action, input}`. The host's single entry validates every caller's
//! command. A paired phone (relay origin) reaches only what Node's phone table offered
//! (`remote-methods.ts` `browserRemoteControl` / `browserReleasePage`, `remote-browser-methods.ts`):
//! any other action is the name Node's table did not have, and the session of a gesture is
//! `requiredSessionId`, checked before anything is forwarded.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::HostCapability;
use mixdog_core_api::HostChannel;
use mixdog_core_api::Reply;
use mixdog_core_api::browser_action;
use mixdog_core_api::call::Caller;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_protocol::Origin;
use serde_json::Map;
use serde_json::Value;

use crate::browser_input_order::InputOrder;
use crate::browser_input_order::RelayInputOrder;
use crate::browser_input_order::Verdict;
use crate::browser_validate::validate_ui_action;
use crate::host_forward::forward;

/// Node's refusal as the phone read it: an `Error` with no code.
fn refused(message: String) -> CoreError {
    CoreError::DomainError { domain: "browser".into(), code: None, message: Some(message.into()), detail: None }
}

/// A relay call: an action outside the phone's set ([`browser_action::CLIENT`]) is the name Node's table had no entry for (`executeRemoteFrame`:
/// `unknown method: <name>`, `(none)` for an empty one); a gesture's session is `requiredSessionId`, forwarded trimmed as
/// Node forwarded it (`browserRemoteControl`).
fn relay_admit(action: &str, input: &mut Option<Value>) -> Result<(), CoreError> {
    if !browser_action::CLIENT.contains(&action) {
        return Err(refused(format!("unknown method: {}", if action.is_empty() { "(none)" } else { action })));
    }
    if action == "input" {
        let id = crate::domain_visualize::required_session_id(input.as_ref().and_then(|input| input.get("session_id"))).map_err(refused)?;
        if let Some(Value::Object(fields)) = input {
            fields.insert("session_id".into(), Value::String(id));
        }
    }
    Ok(())
}

/// Whether the live view's WebRTC data channel owns a phone's input for a browser session (`relayInputAllowed`,
/// `remote-relay-client-calls.ts:338-350`); the composition binds the live view's relay once it is built.
pub trait RelayInputGate: Send + Sync {
    fn allowed(&self, connection: ConnectionId, session: &str) -> bool;
    /// Whether the connection streams the page of `session` now; [`InputGateSlot::stream_ended`] is told when it no longer does.
    /// Asked with the order's state locked.
    fn streams(&self, connection: ConnectionId, session: &str) -> bool;
}

#[derive(Default)]
pub struct InputGateSlot {
    gate: std::sync::OnceLock<Arc<dyn RelayInputGate>>,
    order: Mutex<RelayInputOrder>,
}

impl InputGateSlot {
    pub fn bind(&self, gate: Arc<dyn RelayInputGate>) {
        let _ = self.gate.set(gate);
    }

    /// The connection no longer streams the page: the order of its input is let go.
    pub fn stream_ended(&self, connection: ConnectionId, session: &str) {
        self.order().forget(connection, session);
    }

    fn order(&self) -> MutexGuard<'_, RelayInputOrder> {
        self.order.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Judges input for a page the connection streams, the only pages an order is kept for; `None` for any other.
    fn admit(&self, connection: ConnectionId, session: &str, order: &InputOrder) -> Option<Verdict> {
        let mut held = self.order();
        self.gate.get().filter(|gate| gate.streams(connection, session))?;
        Some(held.admit(connection, session, order))
    }

    /// Unbound (no live view, as Node's `deps.webrtc` absent): input runs.
    fn allowed(&self, connection: ConnectionId, session: &str) -> bool {
        self.gate.get().is_none_or(|gate| gate.allowed(connection, session))
    }
}

/// What Node refused relay page input with while the data channel owned it.
const WEBRTC_OWNS_INPUT: &str = "Remote Browser Use input belongs to the WebRTC channel; input was not sent.";

/// `isRelayPageInput` (`remote-relay-client-calls.ts:91-99`): the gestures the data channel carries.
fn is_relay_page_input(input: Option<&Value>) -> bool {
    matches!(input.and_then(|input| input.get("type")).and_then(Value::as_str), Some("pointer" | "wheel" | "text" | "key" | "composition" | "composition-end"))
}

pub struct BrowserService {
    channel: Arc<dyn HostChannel>,
    gate: Arc<InputGateSlot>,
}

impl BrowserService {
    /// Commands go to the desktop that claimed the host role and declared `browser`.
    pub fn new(channel: Arc<dyn HostChannel>) -> Self {
        Self { channel, gate: Arc::default() }
    }

    /// A phone's page input is refused while the WebRTC channel owns it.
    pub fn with_input_gate(mut self, gate: Arc<InputGateSlot>) -> Self {
        self.gate = gate;
        self
    }

    /// Input that names its place in its sender's queue: refused behind a failure of its run, and its own failure ends the run. For a
    /// page its sender does not stream (a press let go as the pane closes) it runs as input without a place.
    async fn ordered(&self, req: CoreRequest, order: &Value) -> Result<Reply, CoreError> {
        let order = InputOrder::parse(order).map_err(|malformed| refused(format!("remote webrtc {} is invalid.", malformed.0)))?;
        let page = crate::domain_visualize::required_session_id(req.params.get("input").and_then(|input| input.get("session_id")));
        let (Caller::Connection(connection), Ok(page)) = (req.ctx.caller.clone(), page) else {
            return self.command(req).await;
        };
        match self.gate.admit(connection, &page, &order) {
            None => self.command(req).await,
            Some(Verdict::Refuse(why)) => Err(refused(why.to_owned())),
            Some(Verdict::Dispatch) => {
                let outcome = self.command(req).await;
                if outcome.is_err() {
                    self.gate.order().failed(connection, &page, &order);
                }
                outcome
            }
        }
    }

    async fn command(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let action =
            req.params.get("action").and_then(Value::as_str).ok_or_else(|| CoreError::InvalidParams { path: "action".into(), expected: "a string".into() })?;
        let mut input = req.params.get("input").cloned();
        if req.ctx.origin == Origin::Relay {
            relay_admit(action, &mut input)?;
            // In decode order, before anything is forwarded: while WebRTC owns (or is handing back) this client's input for the
            // session, its relay page input is refused.
            if action == "input"
                && is_relay_page_input(input.as_ref())
                && let Caller::Connection(connection) = &req.ctx.caller
                && let Some(session) = input.as_ref().and_then(|input| input.get("session_id")).and_then(Value::as_str)
                && !self.gate.allowed(*connection, session)
            {
                return Err(refused(WEBRTC_OWNS_INPUT.to_owned()));
            }
        } else if browser_action::is_paired_only(action) {
            return Err(refused(browser_action::unknown(action)));
        }
        // Every origin's arguments are checked here with the desktop's own texts; the host keeps its check.
        validate_ui_action(action, &mut input.clone().unwrap_or(Value::Null))?;
        let mut command = Map::new();
        command.insert("action".into(), Value::String(action.to_owned()));
        if let Some(input) = input {
            command.insert("input".into(), input);
        }
        let result = forward(&*self.channel, HostCapability::Browser, "browser", "host/browser/command", Value::Object(command), &req.ctx.cancel).await?;
        Ok(Reply::Value(result))
    }
}

#[async_trait]
impl DomainService for BrowserService {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        if req.method.as_str() != "browser/command" {
            return Err(CoreError::InvalidParams { path: "method".into(), expected: "browser/command".into() });
        }
        let order = req.params.get("order").filter(|_| req.params.get("action").and_then(Value::as_str) == Some("input")).cloned();
        match order {
            Some(order) => self.ordered(req, &order).await,
            None => self.command(req).await,
        }
    }

    fn methods(&self) -> &'static [&'static str] {
        &["browser/command"]
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::mock::MockHostChannel;
    use serde_json::json;

    use super::*;

    fn request(params: Value) -> CoreRequest {
        CoreRequest { method: Method("browser/command"), params, op: None, ctx: CallContext::internal("test") }
    }

    #[tokio::test]
    async fn a_command_is_forwarded_untouched_and_its_result_returned() {
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({ "text": "done" }));
        let service = BrowserService::new(channel.clone());

        let Reply::Value(value) = service.call(request(json!({ "action": "navigate", "input": { "url": "x", "anything": [1] } }))).await.unwrap() else {
            panic!("a value reply")
        };
        assert_eq!(value, json!({ "text": "done" }));
        let sent = channel.sent();
        assert_eq!(sent[0].1.as_str(), "host/browser/command");
        assert_eq!(sent[0].2, json!({ "action": "navigate", "input": { "url": "x", "anything": [1] } }));

        service.call(request(json!({ "action": "hide" }))).await.unwrap();
        assert_eq!(channel.sent()[1].2, json!({ "action": "hide" }), "no input, no input key");
    }

    struct Owned(bool);

    impl RelayInputGate for Owned {
        fn allowed(&self, _: ConnectionId, session: &str) -> bool {
            self.0 || session != "s1"
        }

        fn streams(&self, _: ConnectionId, session: &str) -> bool {
            matches!(session, "s1" | "s2")
        }
    }

    fn streaming(channel: &Arc<MockHostChannel>) -> (BrowserService, Arc<InputGateSlot>) {
        let slot = Arc::new(InputGateSlot::default());
        slot.bind(Arc::new(Owned(true)));
        (BrowserService::new(channel.clone()).with_input_gate(slot.clone()), slot)
    }

    fn placed(session: &str, input_type: &str, run: u64, seq: u64) -> CoreRequest {
        let mut request = relay_request("input", json!({ "type": input_type, "session_id": session }));
        request.params["order"] = json!({ "v": 1, "stream": "q1", "run": run, "seq": seq });
        request
    }

    /// The order is kept for the pages a phone streams and no other, under one name each, and goes when the stream does; input for
    /// another page still runs, and an invalid id is refused as ever.
    #[tokio::test]
    async fn an_order_is_kept_only_for_the_pages_a_phone_streams_and_as_long() {
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({}));
        let (service, slot) = streaming(&channel);
        for n in 0..200 {
            service.call(placed(&format!("fresh-{n}"), "reload", 1, 1)).await.unwrap();
            let Err(CoreError::DomainError { message, .. }) = service.call(placed(&format!("{}!{n}", "x".repeat(4096)), "reload", 1, 1)).await else {
                panic!("refused")
            };
            assert_eq!(message.as_deref(), Some("session id is invalid."));
        }
        assert_eq!(slot.order().len(), 0);
        service.call(placed("s1", "reload", 1, 1)).await.unwrap();
        assert!(service.call(placed(" s1 ", "no such control", 1, 2)).await.is_err());
        assert!(service.call(placed("s1", "reload", 1, 3)).await.is_err(), "the same page under a padded id");
        assert!(service.call(placed("\ts1", "reload", 1, 4)).await.is_err());
        service.call(placed("s2", "reload", 1, 1)).await.unwrap();
        assert_eq!(slot.order().len(), 2);
        slot.stream_ended(ConnectionId(1), "s1");
        assert_eq!(slot.order().len(), 1);
        service.call(placed("s1", "reload", 1, 5)).await.unwrap();
    }

    /// While the WebRTC channel owns a phone's input for a session, its relay gestures are refused with Node's text and reach no
    /// host (`remote-relay-client-calls.ts:338-350`); another session, a non-gesture control and a window are not held.
    #[tokio::test]
    async fn relay_page_input_is_refused_while_the_data_channel_owns_it() {
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({}));
        let slot = Arc::new(InputGateSlot::default());
        slot.bind(Arc::new(Owned(false)));
        let service = BrowserService::new(channel.clone()).with_input_gate(slot);
        let call = |origin: Origin, input: Value| {
            let ctx = CallContext::connection(ConnectionId(1), origin, tokio_util::sync::CancellationToken::new());
            service.call(CoreRequest { method: Method("browser/command"), params: json!({ "action": "input", "input": input }), op: None, ctx })
        };
        let refused = call(Origin::Relay, json!({ "type": "pointer", "session_id": "s1" })).await.unwrap_err();
        let CoreError::DomainError { message, .. } = refused else { panic!("a refusal") };
        assert_eq!(message.as_deref(), Some("Remote Browser Use input belongs to the WebRTC channel; input was not sent."));
        assert!(channel.sent().is_empty(), "nothing reached the host");
        // A control that is not a gesture, and another session, run.
        call(Origin::Relay, json!({ "type": "reload", "session_id": "s1" })).await.unwrap();
        call(Origin::Relay, json!({ "type": "key", "session_id": "s2" })).await.ok();
        assert!(!channel.sent().is_empty());
    }

    /// Ordered input behind a failure of its run is refused and reaches no page; a newer run, another page and input without an order
    /// run, and the order itself never reaches the host.
    #[tokio::test]
    async fn input_behind_a_failed_one_of_its_run_is_refused() {
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({}));
        let (service, _) = streaming(&channel);
        let send = |session: &str, input_type: &str, order: Option<Value>| {
            let ctx = CallContext::connection(ConnectionId(1), Origin::Relay, tokio_util::sync::CancellationToken::new());
            let mut params = json!({ "action": "input", "input": { "type": input_type, "session_id": session } });
            if let Some(order) = order {
                params["order"] = order;
            }
            service.call(CoreRequest { method: Method("browser/command"), params, op: None, ctx })
        };
        let place = |run: u64, seq: u64| Some(json!({ "v": 1, "stream": "q1", "run": run, "seq": seq }));
        send("s1", "reload", place(1, 1)).await.unwrap();
        assert_eq!(channel.sent()[0].2, json!({ "action": "input", "input": { "type": "reload", "session_id": "s1" } }));
        assert!(send("s1", "no such control", place(1, 2)).await.is_err());
        let CoreError::DomainError { message, .. } = send("s1", "reload", place(1, 3)).await.unwrap_err() else { panic!("a refusal") };
        assert_eq!(message.as_deref(), Some("Remote Browser Use input behind a failed one; input was not sent."));
        assert_eq!(channel.sent().len(), 1);
        send("s2", "reload", place(1, 1)).await.unwrap();
        send("s1", "reload", None).await.unwrap();
        send("s1", "reload", place(2, 4)).await.unwrap();
        assert_eq!(channel.sent().len(), 4);
        assert!(send("s1", "reload", Some(json!({ "v": 2 }))).await.is_err());
    }

    /// A desktop window's socket (loopback, or an SSH forward) is a `Local` / `Ssh` connection, never `Relay`: a window's command
    /// is forwarded with no phone narrowing, which is what main did for the renderer; a phone's is held to the phone table.
    #[tokio::test]
    async fn a_window_is_not_held_to_the_phone_table() {
        use mixdog_core_api::call::WindowRole;
        use mixdog_core_api::call::WindowScope;
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({ "text": "done" }));
        let service = BrowserService::new(channel.clone());
        let from = |origin: Origin, window: Option<WindowScope>| CoreRequest {
            method: Method("browser/command"),
            params: json!({ "action": "hide" }),
            op: None,
            ctx: CallContext::connection(ConnectionId(1), origin, tokio_util::sync::CancellationToken::new()).with_window(window),
        };
        let main = Some(WindowScope { id: "w1".into(), role: WindowRole::Main });
        let server = Some(WindowScope { id: "w1".into(), role: WindowRole::Server { connection_id: "c1".into() } });
        for (origin, window) in [(Origin::Local, main), (Origin::Local, server.clone()), (Origin::Ssh, server)] {
            assert!(service.call(from(origin, window.clone())).await.is_ok(), "{origin:?} {window:?}");
        }
        assert_eq!(channel.sent().len(), 3, "each window command reached the host");
        assert!(service.call(from(Origin::Relay, None)).await.is_err(), "a phone's `hide` is outside its table");
        assert_eq!(channel.sent().len(), 3);
    }

    #[tokio::test]
    async fn no_host_and_a_host_error_are_distinct_failures() {
        let channel = Arc::new(MockHostChannel::default());
        let service = BrowserService::new(channel.clone());
        assert!(matches!(service.call(request(json!({ "action": "click" }))).await, Err(CoreError::CapabilityUnavailable { .. })));

        channel.claim(HostCapability::Browser);
        channel.fail(Method("host/browser/command"), -32000, "Error: bad selector", None);
        let error = service.call(request(json!({ "action": "click" }))).await.unwrap_err();
        let CoreError::DomainError { domain, code, message, detail } = error else { panic!("a coded error") };
        assert_eq!((&*domain, code.as_deref()), ("browser", Some("HOST_COMMAND_FAILED")));
        assert_eq!(message.as_deref(), Some("Error: bad selector"));
        assert_eq!(detail, None);
        assert!(matches!(service.call(request(json!({}))).await, Err(CoreError::InvalidParams { .. })));
    }

    /// Every action of the full table, from every origin a client connects with: the core's own actions and a name in no table are
    /// refused before any host is asked, and the command forwarded never says it is the core's own.
    #[tokio::test]
    async fn no_origin_reaches_an_internal_or_unlisted_action() {
        use mixdog_core_api::call::WindowRole;
        use mixdog_core_api::call::WindowScope;
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({}));
        let service = BrowserService::new(channel.clone());
        let main = Some(WindowScope { id: "w1".into(), role: WindowRole::Main });
        let server = Some(WindowScope { id: "w1".into(), role: WindowRole::Server { connection_id: "c1".into() } });
        let unlisted = ["saved_login_check", "saved_login_type", "secret_input", "teleport", "Secret_Bind", " page_url ", ""];
        for (origin, window) in [(Origin::Local, None), (Origin::Local, main), (Origin::Local, server.clone()), (Origin::Ssh, server), (Origin::Relay, None)] {
            let call = |action: &str, input: Value| {
                let ctx = CallContext::connection(ConnectionId(1), origin, tokio_util::sync::CancellationToken::new()).with_window(window.clone());
                let params = json!({ "action": action, "input": input, "internal": true, "threadId": "t1" });
                service.call(CoreRequest { method: Method("browser/command"), params, op: None, ctx })
            };
            for action in browser_action::INTERNAL.iter().chain(&unlisted) {
                for input in [json!({ "turn_id": 1, "internal": true }), json!([1]), Value::Null] {
                    assert!(matches!(call(action, input).await, Err(CoreError::DomainError { .. })), "{origin:?} {action:?}");
                }
            }
            for action in browser_action::TOOL {
                assert_eq!(call(action, json!({})).await.is_ok(), origin != Origin::Relay, "{origin:?} {action}");
            }
        }
        let sent = channel.sent();
        assert_eq!(sent.len(), 4 * browser_action::TOOL.len());
        assert!(sent.iter().all(|(_, _, params)| params.get("internal").is_none() && params.get("threadId").is_none()));
    }

    fn relay_request(action: &str, input: Value) -> CoreRequest {
        CoreRequest {
            method: Method("browser/command"),
            params: json!({ "action": action, "input": input }),
            op: None,
            ctx: CallContext::connection(ConnectionId(1), Origin::Relay, tokio_util::sync::CancellationToken::new()),
        }
    }

    /// A paired phone reaches only the nine actions of its table; any other action is an unknown method and reaches no host.
    #[tokio::test]
    async fn a_phone_reaches_only_its_table_of_actions() {
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({}));
        let service = BrowserService::new(channel.clone());
        for action in ["navigate", "hide", "click", "importstart"] {
            let Err(CoreError::DomainError { message, .. }) = service.call(relay_request(action, json!({}))).await else { panic!("{action} is refused") };
            assert_eq!(message.as_deref(), Some(format!("unknown method: {action}").as_str()));
        }
        let Err(CoreError::DomainError { message, .. }) = service.call(relay_request("", json!({}))).await else { panic!("refused") };
        assert_eq!(message.as_deref(), Some("unknown method: (none)"));
        assert!(channel.sent().is_empty());
        for (action, input) in [
            ("importSources", json!({})),
            ("history", json!({ "query": "q" })),
            ("release", json!({ "id": "main-browser-1" })),
            ("pageIdentity", json!({ "url": "https://example.com/" })),
        ] {
            service.call(relay_request(action, input)).await.unwrap_or_else(|error| panic!("{action}: {error:?}"));
        }
        assert_eq!(channel.sent().len(), 4);
    }

    /// What the browser saw of a page is answered to a paired device alone: no local, bridge or SSH client reaches the host with it.
    #[tokio::test]
    async fn page_pictures_are_read_by_a_paired_device_alone() {
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({}));
        let service = BrowserService::new(channel.clone());
        let params = json!({ "action": "pageIdentity", "input": { "url": "https://example.com/" } });
        let from = |origin: Origin| CallContext::connection(ConnectionId(1), origin, tokio_util::sync::CancellationToken::new());
        for ctx in [from(Origin::Local), from(Origin::Ssh), CallContext::internal("test")] {
            let call = CoreRequest { method: Method("browser/command"), params: params.clone(), op: None, ctx };
            let Err(CoreError::DomainError { message, .. }) = service.call(call).await else { panic!("refused") };
            assert_eq!(message.as_deref(), Some("unknown browser action \"pageIdentity\""));
        }
        assert!(channel.sent().is_empty());
        service.call(CoreRequest { method: Method("browser/command"), params, op: None, ctx: from(Origin::Relay) }).await.unwrap();
        assert_eq!(channel.sent().len(), 1);
    }

    /// A phone's gesture names its session, which is checked before anything is forwarded and forwarded trimmed.
    #[tokio::test]
    async fn a_phones_gesture_needs_a_valid_session_and_forwards_it_trimmed() {
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({}));
        let service = BrowserService::new(channel.clone());
        for (input, text) in [
            (json!({ "type": "reload" }), "session id must be a string."),
            (json!({ "type": "reload", "session_id": "" }), "session id is invalid."),
            (json!({ "type": "reload", "session_id": "bad id" }), "session id is invalid."),
        ] {
            let Err(CoreError::DomainError { message, .. }) = service.call(relay_request("input", input)).await else { panic!("refused") };
            assert_eq!(message.as_deref(), Some(text));
        }
        assert!(channel.sent().is_empty());
        service.call(relay_request("input", json!({ "type": "reload", "session_id": "  s-1 " }))).await.unwrap();
        assert_eq!(channel.sent()[0].2, json!({ "action": "input", "input": { "type": "reload", "session_id": "s-1" } }));
    }

    /// The arguments of a phone's command are checked before the host is asked, with the desktop's own refusal texts.
    #[tokio::test]
    async fn an_invalid_argument_is_refused_before_the_host_is_asked() {
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Browser);
        channel.reply(Method("host/browser/command"), json!({}));
        let service = BrowserService::new(channel.clone());
        let Err(CoreError::DomainError { message, .. }) = service.call(relay_request("history", json!({ "query": "q".repeat(501) }))).await else {
            panic!("refused")
        };
        assert_eq!(message.as_deref(), Some("Browser history query is invalid."));
        assert!(channel.sent().is_empty());
    }
}
