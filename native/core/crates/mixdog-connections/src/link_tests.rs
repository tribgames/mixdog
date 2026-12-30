//! The link and its pool with fakes: the ssh transport (scripted bootstrap and tunnels, a loopback `/health`), the server's core
//! (the client library's mock transport, scripted frame by frame), this PC's core (a fake local model proxy) and the port forward
//! tunnels. No ssh runs and nothing but a loopback listener for `/health` is bound.

use std::future::Future;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_app_protocol::v2::connections::SshHostKeyCheck;
use mixdog_app_protocol::v2::model_proxy::{ProxyAnswer, ProxyCall};
use mixdog_app_server_client::api::TransportHalves;
use mixdog_app_server_client::mock::{MockConn, MockNetwork};
use mixdog_core_api::error::CoreError;
use mixdog_rt::DurabilityIo;
use mixdog_ssh::bootstrap::{BootstrapPhase, RemoteDiscovery, RemoteReport};
use mixdog_ssh::command::parse_ssh_target;
use mixdog_ssh::host_key::HostKeyInspection;
use mixdog_ssh::session::{Transport, TunnelHandle};
use mixdog_ssh::tunnel::{TunnelSpec, TunnelState};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::model_proxy_relay::ProxyEventSink;
use crate::paths::ConnectionsPaths;
use crate::port_forwards::{ForwardTunnel, LocalPorts, TunnelFactory};

const OPTIONS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../packages/protocol-client/conformance/options.json"));
const PID: u32 = 4242;
const INSTANCE: &str = "run-a";

// the server's ssh side

/// A core's `/health` on a loopback port.
async fn serve_health() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let body = format!(r#"{{"status":"ok","pid":{PID},"instanceId":"{INSTANCE}","busy":0}}"#);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let body = body.clone();
            tokio::spawn(async move {
                let mut request = [0_u8; 1024];
                let _ = stream.read(&mut request).await;
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    port
}

struct FakeTunnel {
    companion: u16,
    state: watch::Sender<TunnelState>,
    stops: AtomicUsize,
}

#[async_trait]
impl TunnelHandle for FakeTunnel {
    fn local_port(&self) -> u16 {
        50_001
    }

    fn companion_port(&self) -> u16 {
        self.companion
    }

    fn state(&self) -> watch::Receiver<TunnelState> {
        self.state.subscribe()
    }

    fn restart(&self) {}

    fn revive(&self) {}

    async fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.state.send_replace(TunnelState::Stopped { failure: None });
    }
}

struct FakeTransport {
    companion: u16,
    bootstraps: AtomicUsize,
    logins: Mutex<Vec<Option<SshModelLogin>>>,
    forces: Mutex<Vec<bool>>,
    tunnels: Mutex<Vec<Arc<FakeTunnel>>>,
    /// The server cannot be dialed.
    refusing: AtomicBool,
}

fn report() -> RemoteReport {
    RemoteReport {
        home: "/home/me".to_owned(),
        uid: 1000,
        runtime_root: "/home/me/.mixdog".to_owned(),
        version_dir: "/home/me/.mixdog/v".to_owned(),
        installed: true,
        discovery: Some(RemoteDiscovery {
            rpc_port: Some(46_001),
            ssh_rpc_port: Some(41_001),
            control_port: 41_002,
            token: "secret-token".to_owned(),
            pid: PID,
            instance_id: INSTANCE.to_owned(),
            process_start_time: "t".to_owned(),
            state: "serving".to_owned(),
            version: "1.2.3".to_owned(),
            build: "b".to_owned(),
        }),
        healthy: true,
        core_current: true,
        started: false,
        replaced: None,
        gc_removed: Vec::new(),
    }
}

#[async_trait]
impl Transport for FakeTransport {
    async fn bootstrap(
        &self,
        model_login: Option<SshModelLogin>,
        force_restart: bool,
        _progress: &(dyn Fn(BootstrapPhase) + Sync),
    ) -> Result<RemoteReport, ConnectError> {
        self.bootstraps.fetch_add(1, Ordering::SeqCst);
        self.logins.lock().unwrap_or_else(PoisonError::into_inner).push(model_login);
        self.forces.lock().unwrap_or_else(PoisonError::into_inner).push(force_restart);
        tokio::task::yield_now().await;
        if self.refusing.load(Ordering::SeqCst) {
            return Err(SshError::new("The server does not answer.", FailureClass::Transient).into());
        }
        Ok(report())
    }

    fn open_tunnel(&self, _spec: TunnelSpec) -> Arc<dyn TunnelHandle> {
        let tunnel = Arc::new(FakeTunnel { companion: self.companion, state: watch::channel(TunnelState::Up).0, stops: AtomicUsize::new(0) });
        self.tunnels.lock().unwrap_or_else(PoisonError::into_inner).push(tunnel.clone());
        tunnel
    }
}

// the Ports panel's forwards

struct ForwardFake {
    state: watch::Sender<TunnelState>,
}

#[async_trait]
impl ForwardTunnel for ForwardFake {
    fn local_port(&self) -> u16 {
        50_100
    }

    fn state(&self) -> watch::Receiver<TunnelState> {
        self.state.subscribe()
    }

    fn revive(&self) {}

    async fn stop(&self) {
        self.state.send_replace(TunnelState::Stopped { failure: None });
    }
}

#[derive(Default)]
struct ForwardTunnels(Mutex<Vec<Arc<ForwardFake>>>);

impl TunnelFactory for ForwardTunnels {
    fn start(&self, _local: u16, _remote: u16) -> Arc<dyn ForwardTunnel> {
        let tunnel = Arc::new(ForwardFake { state: watch::channel(TunnelState::Up).0 });
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(tunnel.clone());
        tunnel
    }
}

struct FreePorts(AtomicU16);

#[async_trait]
impl LocalPorts for FreePorts {
    async fn is_free(&self, _port: u16) -> bool {
        true
    }

    fn free_port(&self) -> io::Result<u16> {
        Ok(self.0.fetch_add(1, Ordering::SeqCst))
    }
}

// the dialer

/// Asks the resolver for the endpoint at every open, as the WebSocket connector does, then opens the scripted server.
struct Resolving {
    resolver: Arc<dyn EndpointResolver>,
    net: Arc<MockNetwork>,
    seen: Arc<Mutex<Vec<WsEndpoint>>>,
}

#[async_trait]
impl Connector for Resolving {
    async fn open(&self, target: &Target) -> Result<TransportHalves, String> {
        let endpoint = self.resolver.resolve(target).await?;
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).push(endpoint);
        self.net.open(target).await
    }
}

struct FakeDialer {
    transport: Arc<FakeTransport>,
    net: Arc<MockNetwork>,
    seen: Arc<Mutex<Vec<WsEndpoint>>>,
    forwards: Arc<ForwardTunnels>,
    /// The context of every session the link opened.
    contexts: Arc<Mutex<Vec<AttemptContext>>>,
    diagnostics: Arc<Diagnostics>,
}

impl LinkDialer for FakeDialer {
    fn session(&self, config: RemoteSessionConfig, context: AttemptContext) -> Arc<RemoteSession> {
        self.contexts.lock().unwrap_or_else(PoisonError::into_inner).push(context);
        Arc::new(RemoteSession::new(config, self.transport.clone()))
    }

    fn connector(&self, resolver: Arc<dyn EndpointResolver>) -> Arc<dyn Connector> {
        Arc::new(Resolving { resolver, net: self.net.clone(), seen: self.seen.clone() })
    }

    fn forwards(&self, host_id: &str, _context: ContextSource, store: Arc<PortForwardStore>) -> ServerPortForwards {
        ServerPortForwards::with_parts(
            host_id.to_owned(),
            store,
            self.forwards.clone(),
            Arc::new(FreePorts(AtomicU16::new(50_200))),
            Duration::from_millis(200),
        )
    }

    fn diagnostics(&self) -> Arc<Diagnostics> {
        self.diagnostics.clone()
    }
}

// this PC's desktop host

/// This PC's core as the host channel: records what the link relays to the desktop and answers every request with `{ "ran": method }`.
#[derive(Default)]
struct FakeHost {
    requests: Mutex<Vec<(HostCapability, String, Value)>>,
    notifications: Mutex<Vec<(HostCapability, String, Value)>>,
    /// Refuses every request as no desktop having claimed the host role.
    unclaimed: AtomicBool,
}

#[async_trait]
impl HostChannel for FakeHost {
    async fn request(&self, capability: HostCapability, method: Method, params: Value) -> Result<Value, HostError> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner).push((capability, method.as_str().to_owned(), params));
        if self.unclaimed.load(Ordering::SeqCst) {
            return Err(CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: "noClaimant".into() }.into());
        }
        Ok(json!({ "ran": method.as_str() }))
    }

    fn notify(&self, capability: HostCapability, method: Method, params: Value) -> Result<(), CoreError> {
        self.notifications.lock().unwrap_or_else(PoisonError::into_inner).push((capability, method.as_str().to_owned(), params));
        Ok(())
    }
}

// this PC's core

/// A call that runs until the server gives it up.
struct FakeLocal(mpsc::UnboundedSender<()>);

#[async_trait]
impl LocalModelProxy for FakeLocal {
    async fn run(
        &self,
        _call: ProxyCall,
        _allowed: Option<Vec<String>>,
        _events: Arc<dyn ProxyEventSink>,
        cancel: CancellationToken,
    ) -> Result<ProxyAnswer, String> {
        let _ = self.0.send(());
        cancel.cancelled().await;
        Err("stopped".to_owned())
    }
}

pub(crate) struct Rig {
    pub(crate) pool: LinkPool,
    host: Arc<FakeHost>,
    diagnostics: Arc<Diagnostics>,
    contexts: Arc<Mutex<Vec<AttemptContext>>>,
    transport: Arc<FakeTransport>,
    net: Arc<MockNetwork>,
    seen: Arc<Mutex<Vec<WsEndpoint>>>,
    forwards: Arc<ForwardTunnels>,
    local_calls: mpsc::UnboundedReceiver<()>,
    _dir: tempfile::TempDir,
}

fn spec() -> LinkSpec {
    LinkSpec { id: "box".to_owned(), name: "Box".to_owned(), target: parse_ssh_target("me@server").unwrap() }
}

fn count(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::SeqCst)
}

// the user's reconnect

pub(crate) async fn within<T>(work: impl Future<Output = T>) -> T {
    mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, work).await.expect("timed out")
}
pub(crate) fn trusted() -> HostKeyInspection {
    HostKeyInspection {
        hops: Vec::new(),
        check: SshHostKeyCheck::Trusted { authority: None, hops: None },
        pin: None,
        replace: None,
        summary: None,
        reviewed: None,
    }
}
fn io_lane() -> DurabilityIo {
    mixdog_rt::testing::tokens().durability_io
}
pub(crate) async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let paths = ConnectionsPaths::new(Path::new(dir.path()));
    let hosts = Arc::new(SshHostStore::load(&paths, io_lane()).await);
    let store = Arc::new(PortForwardStore::new(&paths, io_lane()));
    let transport = Arc::new(FakeTransport {
        companion: serve_health().await,
        bootstraps: AtomicUsize::new(0),
        logins: Mutex::new(Vec::new()),
        forces: Mutex::new(Vec::new()),
        tunnels: Mutex::new(Vec::new()),
        refusing: AtomicBool::new(false),
    });
    let net = Arc::new(MockNetwork::default());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let forwards = Arc::new(ForwardTunnels::default());
    let contexts = Arc::new(Mutex::new(Vec::new()));
    let diagnostics = Arc::new(Diagnostics::new());
    let dialer = Arc::new(FakeDialer {
        transport: transport.clone(),
        net: net.clone(),
        seen: seen.clone(),
        forwards: forwards.clone(),
        contexts: contexts.clone(),
        diagnostics: diagnostics.clone(),
    });
    let (started, local_calls) = mpsc::unbounded_channel();
    let host = Arc::new(FakeHost::default());
    let pool = LinkPool::with_dialer(dialer, Platform::Linux, None, hosts.clone(), store, Arc::new(FakeLocal(started)), host.clone());
    Rig { pool, host, diagnostics, contexts, transport, net, seen, forwards, local_calls, _dir: dir }
}
/// The server's side of `initialize`: the request's params, and the open connection.
async fn handshake(net: &MockNetwork, instance: &str) -> (MockConn, Value) {
    let options: Value = serde_json::from_str(OPTIONS).unwrap();
    let conn = within(net.accept()).await;
    let init: Value = serde_json::from_str(&within(conn.next_sent()).await).unwrap();
    let mut result = options["initializeResult"].clone();
    result["serverInstanceId"] = json!(instance);
    conn.server_send(&json!({ "id": init["id"], "result": result }));
    within(conn.next_sent()).await; // initialized
    (conn, init["params"].clone())
}
pub(crate) async fn open_link(rig: &Rig) -> (Arc<ServerLink>, MockConn, Value) {
    let (link, (conn, params)) = within(async { tokio::join!(rig.pool.open(spec(), AttemptContext::default(), None), handshake(&rig.net, "s1")) }).await;
    (link.unwrap(), conn, params)
}
async fn view_until(link: &ServerLink, wanted: impl Fn(&LinkState) -> bool) {
    let mut view = link.view();
    within(async {
        loop {
            let reached = wanted(&view.borrow().state);
            if reached {
                return;
            }
            view.changed().await.unwrap();
        }
    })
    .await;
}
/// The next frame the client sent that is a call or notification of `method`.
async fn frame_of(conn: &MockConn, method: &str) -> Value {
    within(async {
        loop {
            let frame: Value = serde_json::from_str(&conn.next_sent().await).unwrap();
            if frame["method"] == method {
                return frame;
            }
        }
    })
    .await
}
// cases

#[tokio::test]
async fn a_link_opens_names_the_desktop_core_and_reports_its_view() {
    let rig = rig().await;
    let mut attached = rig.pool.on_attach();
    let (link, _conn, init) = open_link(&rig).await;
    assert_eq!(init["clientInfo"]["name"], "mixdog-desktop-core");
    assert_eq!(init["clientInfo"]["kind"], "desktop");
    assert_eq!(init["clientInfo"]["version"], mixdog_rt::app_version());
    assert_eq!(init["capabilities"]["approvalsInbox"], true);
    assert_eq!(init["capabilities"]["modelProxy"], true);
    // This PC's desktop answers the server's `host/*` requests through this PC's core.
    assert_eq!(init["capabilities"]["host"]["notifications"], true);
    assert_eq!(init["capabilities"]["host"]["windows"], true);
    assert_eq!((link.id(), link.name(), link.target().display.as_str()), ("box", "Box", "me@server"));
    assert_eq!(link.view().borrow().state, LinkState::Connected);
    assert_eq!(link.view().borrow().model_login, ModelLogin::Pc);
    assert_eq!(within(attached.recv()).await.unwrap(), "box");
    let endpoint = link.endpoint().unwrap();
    assert_eq!((endpoint.url.as_str(), endpoint.token.as_str(), endpoint.cwd.as_str()), ("ws://127.0.0.1:50001/rpc", "secret-token", "/home/me"));
    assert!(Arc::ptr_eq(&rig.pool.get("box").unwrap(), &link));
    assert_eq!(rig.pool.list().len(), 1);
}
#[tokio::test]
async fn a_version_refusal_at_open_stops_the_link_with_its_code_and_lets_go_of_the_tunnel() {
    for (reason, code) in [("clientOutdated", "client-outdated"), ("serverOutdated", "protocol-mismatch")] {
        let rig = rig().await;
        let refusing = async {
            let conn = within(rig.net.accept()).await;
            let init: Value = serde_json::from_str(&within(conn.next_sent()).await).unwrap();
            conn.server_send(&json!({ "id": init["id"], "error": { "code": -32600, "message": "v", "data": { "reason": reason, "serverVersion": "2.0.0", "clientVersion": "1.4.6" } } }));
            conn.server_close(4002, "version");
        };
        let (opened, ()) = within(async { tokio::join!(rig.pool.open(spec(), AttemptContext::default(), None), refusing) }).await;
        let Err(ConnectError::Bootstrap(error)) = opened else { panic!("expected a bootstrap refusal") };
        assert_eq!(error.code, code);
        assert!(rig.pool.get("box").is_none());
        assert_eq!(rig.transport.tunnels.lock().unwrap()[0].stops.load(Ordering::SeqCst), 1);
    }
}
#[tokio::test]
async fn a_dropped_connection_shows_reconnecting_and_attaches_again_through_a_re_read_server() {
    let rig = rig().await;
    let mut attached = rig.pool.on_attach();
    let (link, conn, _) = open_link(&rig).await;
    within(attached.recv()).await.unwrap();
    assert_eq!(count(&rig.transport.bootstraps), 1);
    conn.server_close(1006, "gone");
    view_until(&link, |state| matches!(state, LinkState::Reconnecting { attempt: 1, .. })).await;
    let (_again, params) = handshake(&rig.net, "s2").await;
    assert_eq!(params["clientInfo"]["name"], "mixdog-desktop-core");
    view_until(&link, |state| *state == LinkState::Connected).await;
    assert_eq!(within(attached.recv()).await.unwrap(), "box");
    // The second dial re-read the server and used the tunnel's local end with the core's token.
    assert_eq!(count(&rig.transport.bootstraps), 2);
    let seen = rig.seen.lock().unwrap().clone();
    assert_eq!(seen, vec![WsEndpoint { port: 50_001, token: "secret-token".to_owned() }; 2]);
}
#[tokio::test]
async fn model_login_switch_revokes() {
    let mut rig = rig().await;
    let (link, conn, _) = open_link(&rig).await;
    let mut calls = link.model_calls();
    conn.server_send(&json!({ "id": "r1", "method": "model/proxy/execute", "params": { "call": { "method": "providerConfig" } } }));
    within(rig.local_calls.recv()).await.unwrap();
    assert_eq!(link.relay.running(), 1);
    // The claim: this PC took the request up.
    assert_eq!(frame_of(&conn, "model/proxy/heartbeat").await["params"]["requestIds"], json!(["r1"]));

    link.apply_model_login(ModelLogin::Server).await.unwrap();

    let settled = within(calls.recv()).await.unwrap();
    assert_eq!(settled.outcome, CallOutcome::Abandoned);
    assert_eq!(link.relay.running(), 0);
    assert_eq!(link.model_login(), ModelLogin::Server);
    assert_eq!(link.view().borrow().model_login, ModelLogin::Server);
    // The new session stops the older daemon even while it is busy, and starts it in the new mode.
    assert_eq!(rig.transport.logins.lock().unwrap().clone(), vec![None, Some(SshModelLogin::Server)]);
    assert_eq!(rig.transport.forces.lock().unwrap().clone(), vec![false, true]);
    assert_eq!(rig.transport.tunnels.lock().unwrap()[0].stops.load(Ordering::SeqCst), 1);
    // A server on its own logins takes nothing of this PC's.
    conn.server_send(&json!({ "id": "r2", "method": "model/proxy/execute", "params": { "call": { "method": "providerConfig" } } }));
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!(link.relay.running(), 0);
    assert!(rig.local_calls.try_recv().is_err());
    // Saying the login it already has is nothing to do.
    link.apply_model_login(ModelLogin::Server).await.unwrap();
    assert_eq!(count(&rig.transport.bootstraps), 2);
}
#[tokio::test]
async fn close_stops_tunnel_and_forwards() {
    let rig = rig().await;
    let (link, conn, _) = open_link(&rig).await;
    let forwarded = within(link.ports().forward(8080, None)).await.unwrap();
    assert_eq!(forwarded.remote_port, 8080);
    assert_eq!(rig.forwards.0.lock().unwrap().len(), 1);

    rig.pool.close("box").await;

    assert!(rig.pool.get("box").is_none());
    assert_eq!(rig.transport.tunnels.lock().unwrap()[0].stops.load(Ordering::SeqCst), 1);
    assert!(matches!(*rig.forwards.0.lock().unwrap()[0].state.borrow(), TunnelState::Stopped { .. }));
    assert_eq!(conn.client_close(), Some(1000));
    assert!(link.ports().forward(8081, None).await.is_err(), "a closed window refuses new forwards");
    // Closing again, or an unknown id, is nothing to do.
    rig.pool.close("box").await;
    rig.pool.close("other").await;
    assert_eq!(rig.transport.tunnels.lock().unwrap()[0].stops.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn a_close_while_opening_cancels_the_attempt() {
    let rig = rig().await;
    let closing = async {
        // The attempt is waiting for the server to answer `initialize`.
        let _conn = within(rig.net.accept()).await;
        rig.pool.close("box").await;
    };
    let (opened, ()) = within(async { tokio::join!(rig.pool.open(spec(), AttemptContext::default(), None), closing) }).await;
    let Err(ConnectError::Ssh(error)) = opened else { panic!("expected the closed error") };
    assert_eq!(error.message, "The connection to Box was closed.");
    assert!(rig.pool.get("box").is_none());
}
#[tokio::test]
async fn a_failed_ssh_dial_is_reported_as_it_is_and_nothing_stays_open() {
    let rig = rig().await;
    // Nothing answers /health through the tunnel: a transient failure of the dial itself. Nothing can listen on port 0, so the
    // connect fails at once, where Windows takes 2 s to refuse any other closed port.
    let lonely = Arc::new(FakeTransport {
        companion: 0,
        bootstraps: AtomicUsize::new(0),
        logins: Mutex::new(Vec::new()),
        forces: Mutex::new(Vec::new()),
        tunnels: Mutex::new(Vec::new()),
        refusing: AtomicBool::new(false),
    });
    let dialer = Arc::new(FakeDialer {
        transport: lonely.clone(),
        net: rig.net.clone(),
        seen: rig.seen.clone(),
        forwards: rig.forwards.clone(),
        contexts: rig.contexts.clone(),
        diagnostics: rig.diagnostics.clone(),
    });
    let paths = ConnectionsPaths::new(rig._dir.path());
    let hosts = Arc::new(SshHostStore::load(&paths, io_lane()).await);
    let pool = LinkPool::with_dialer(
        dialer,
        Platform::Linux,
        None,
        hosts,
        Arc::new(PortForwardStore::new(&paths, io_lane())),
        Arc::new(FakeLocal(mpsc::unbounded_channel().0)),
        Arc::new(FakeHost::default()),
    );
    let Err(ConnectError::Ssh(error)) = within(pool.open(spec(), AttemptContext::default(), None)).await else { panic!("expected an ssh failure") };
    assert!(error.message.contains("did not respond over SSH"), "{}", error.message);
    assert!(pool.list().is_empty());
    assert_eq!(rig.net.opened(), 0);
    assert_eq!(lonely.tunnels.lock().unwrap()[0].stops.load(Ordering::SeqCst), 1);
}
// the server's pushes

// the server's host requests

/// The frame the client sent that answers request `id`.
async fn answer_of(conn: &MockConn, id: &str) -> Value {
    within(async {
        loop {
            let frame: Value = serde_json::from_str(&conn.next_sent().await).unwrap();
            if frame["id"] == id && frame.get("method").is_none() {
                return frame;
            }
        }
    })
    .await
}
#[tokio::test]
async fn a_host_request_of_the_server_is_answered_by_this_pcs_desktop() {
    let rig = rig().await;
    let (_link, conn, _) = open_link(&rig).await;
    conn.server_send(&json!({ "id": "h1", "method": "host/window/focus", "params": { "connectionId": "local" } }));
    let answer = answer_of(&conn, "h1").await;
    assert_eq!(answer["result"], json!({ "ran": "host/window/focus" }));
    let requests = rig.host.requests.lock().unwrap().clone();
    assert_eq!(requests, vec![(HostCapability::Windows, "host/window/focus".to_owned(), json!({ "connectionId": "local" }))]);
}
/// The full action table through an SSH server's link: its core cannot ask this PC's desktop for what only this PC's core may.
#[tokio::test]
async fn a_servers_browser_command_reaches_no_internal_or_unlisted_action() {
    let rig = rig().await;
    let (_link, conn, _) = open_link(&rig).await;
    let ask = |action: &str| {
        conn.server_send(
            &json!({ "id": action, "method": "host/browser/command", "params": { "action": action, "threadId": "t1", "input": {}, "internal": true } }),
        )
    };
    for action in browser_action::INTERNAL.iter().chain(&["saved_login_type", "secret_input", "teleport", "pageIdentity"]) {
        ask(action);
        let answer = answer_of(&conn, action).await;
        assert_eq!(answer["error"]["message"], browser_action::unknown(action));
    }
    assert!(rig.host.requests.lock().unwrap().is_empty(), "nothing reached this PC's desktop");
    for action in browser_action::TOOL.iter().chain(&browser_action::CLIENT).filter(|action| !browser_action::is_paired_only(action)) {
        ask(action);
        assert!(answer_of(&conn, action).await["result"].is_object(), "{action}");
    }
    let requests = rig.host.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), browser_action::TOOL.len() + browser_action::CLIENT.len() - 1);
    assert!(requests.iter().all(|(_, _, params)| params.get("internal").is_none()));
}

#[tokio::test]
async fn a_host_notification_of_the_server_is_delivered_to_this_pcs_desktop() {
    let rig = rig().await;
    let (link, conn, _) = open_link(&rig).await;
    let toast = json!({ "title": "Done", "body": "A turn ended" });
    conn.server_send(&json!({ "method": "host/notification/show", "params": toast }));
    conn.server_send(&json!({ "method": "host/notification/show", "params": { "title": "Asks", "body": "", "waitId": "w1" } }));
    conn.server_send(&json!({ "method": "host/notification/close", "params": { "waitId": "w1" } }));
    within(async {
        while rig.host.notifications.lock().unwrap().len() < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    // A wait is named by its server, so it is never one of this PC's own.
    let wait = format!("link:{}:w1", link.id());
    let told = |method: &str, params: Value| (HostCapability::Notifications, method.to_owned(), params);
    assert_eq!(
        rig.host.notifications.lock().unwrap().clone(),
        vec![
            told("host/notification/show", toast),
            told("host/notification/show", json!({ "title": "Asks", "body": "", "waitId": wait })),
            told("host/notification/close", json!({ "waitId": wait })),
        ]
    );
}

// the diagnostics ring

// the logins of the server's own

/// A watch whose work records the order it ran in, and what the transport had been asked by then.
fn recording_watch(link: &ServerLink, rig: &Rig, login: ModelLogin, label: &'static str, log: &Arc<Mutex<Vec<(&'static str, usize)>>>) -> ModelLoginWatch {
    let (log, transport) = (log.clone(), rig.transport.clone());
    link.on_model_login_end(
        login,
        Box::new(move || {
            Box::pin(async move {
                tokio::task::yield_now().await;
                log.lock().unwrap().push((label, count(&transport.bootstraps)));
            })
        }),
    )
}
#[tokio::test]
async fn a_watch_of_the_servers_own_logins_ends_before_the_session_is_replaced_once() {
    let rig = rig().await;
    let (link, _conn, _) = open_link(&rig).await;
    let ended = Arc::new(Mutex::new(Vec::new()));
    let _own = recording_watch(&link, &rig, ModelLogin::Pc, "mode", &ended);
    let kept = recording_watch(&link, &rig, ModelLogin::Pc, "unsubscribed", &ended);
    drop(kept);

    link.apply_model_login(ModelLogin::Server).await.unwrap();

    // The live watch of the old login had finished its work before the server restarted (one bootstrap so far); the one taken
    // back never runs.
    assert_eq!(ended.lock().unwrap().clone(), vec![("mode", 1)]);
    // A watch taken under a login that is no longer current ends at once.
    let _stale = recording_watch(&link, &rig, ModelLogin::Pc, "stale", &ended);
    within(async {
        while ended.lock().unwrap().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    // Nothing ended runs again.
    link.apply_model_login(ModelLogin::Server).await.unwrap();
    assert_eq!(ended.lock().unwrap().len(), 2);
}
