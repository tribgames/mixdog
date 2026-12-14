//! Zero-`nc` stdio MCP bridge helper and loopback HTTP MCP server with
//! concurrent parallel tool-call parking for the native Antigravity CLI provider.

use std::convert::Infallible;
use std::io::BufRead;
use std::io::Read;
use std::io::Write;
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::RwLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use http_body_util::BodyExt;
use http_body_util::Full;
use hyper::Method;
use hyper::Request;
use hyper::Response;
use hyper::StatusCode;
use hyper::body::Incoming as Body;
use hyper::header;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_rt::time::Instant;
use rand::RngCore;
use serde_json::Value;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::providers::compat::schema::Rule;
use crate::providers::compat::schema::wire_input_schema;

/// Environment variable naming the loopback MCP server TCP port.
pub const PORT_ENV: &str = "MIXDOG_ACP_MCP_PORT";

/// Environment variable carrying the 256-bit Bearer token for the loopback MCP server.
pub const TOKEN_ENV: &str = "MIXDOG_ACP_MCP_TOKEN";

/// CLI subcommand argument used to invoke this process as the stdio-to-HTTP MCP bridge.
pub const SUBCOMMAND: &str = "acp-mcp-bridge";

/// MCP server name announced to the Antigravity CLI agent.
pub const SERVER_NAME: &str = "mixdog";

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_VERSION: &str = "1.0.0";

static NEXT_CALL_ID: AtomicU64 = AtomicU64::new(0);

/// Sends one JSON-RPC message over HTTP/1.1 to the loopback MCP server on `port`.
/// Returns `Ok(Some(body))` for HTTP 200, `Ok(None)` for HTTP 202 (notifications),
/// and `Err` for non-success statuses or transport failures.
pub fn post(port: u16, token: &str, message: &str) -> std::io::Result<Option<String>> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    let head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        message.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(message.as_bytes())?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    let split = answer.windows(4).position(|window| window == b"\r\n\r\n").ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
    let head = String::from_utf8_lossy(&answer[..split]);
    let status = head.split(' ').nth(1).and_then(|code| code.parse::<u16>().ok()).unwrap_or(0);
    let body = String::from_utf8_lossy(&answer[split + 4..]).into_owned();
    match status {
        200 => Ok(Some(body)),
        202 => Ok(None),
        other => Err(std::io::Error::other(format!("the session's tool server answered {other}"))),
    }
}

fn answer_for(port: u16, token: &str, line: &str) -> Option<String> {
    match post(port, token, line) {
        Ok(answer) => answer,
        Err(error) => serde_json::from_str::<Value>(line).ok().and_then(|message| {
            let id = message.get("id").filter(|id| !id.is_null())?.clone();
            Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": error.to_string() } }).to_string())
        }),
    }
}

/// Writes one JSON-RPC response line to `out` and flushes it, propagating any I/O error.
pub(crate) fn write_answer(out: &mut impl Write, answer: &str) -> std::io::Result<()> {
    writeln!(out, "{}", answer.trim_end())?;
    out.flush()
}

/// Bridges newline-delimited JSON-RPC messages from `reader` to `127.0.0.1:port` and writes
/// responses to `writer`. Each message runs on its own scoped thread so parallel tool calls
/// never head-of-line block one another, and any stdout write error (e.g. broken pipe) is
/// propagated back as `Err`.
pub fn run_with<R: BufRead, W: Write + Send>(reader: R, writer: Arc<Mutex<W>>, port: u16, token: &str) -> std::io::Result<()> {
    let broken = AtomicBool::new(false);
    let write_error: Mutex<Option<std::io::Error>> = Mutex::new(None);
    let read_result: std::io::Result<()> = std::thread::scope(|scope| {
        for line in reader.lines() {
            if broken.load(Ordering::SeqCst) {
                break;
            }
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let writer = writer.clone();
            let broken = &broken;
            let write_error = &write_error;
            scope.spawn(move || {
                let Some(answer) = answer_for(port, token, &line) else {
                    return;
                };
                let mut out = writer.lock().unwrap_or_else(PoisonError::into_inner);
                if let Err(error) = write_answer(&mut *out, &answer) {
                    broken.store(true, Ordering::SeqCst);
                    let _ = writeln!(std::io::stderr(), "[acp-mcp-bridge] failed to write MCP response to stdout: {error}");
                    let mut slot = write_error.lock().unwrap_or_else(PoisonError::into_inner);
                    if slot.is_none() {
                        *slot = Some(error);
                    }
                }
            });
        }
        Ok(())
    });
    if let Some(error) = write_error.into_inner().unwrap_or_else(PoisonError::into_inner) {
        return Err(error);
    }
    read_result
}

/// Runs the stdio MCP bridge against the port and token provided in `PORT_ENV` / `TOKEN_ENV`.
pub fn run() -> std::io::Result<()> {
    let missing = |name: &str| std::io::Error::other(format!("{name} is not set"));
    let port: u16 = std::env::var(PORT_ENV).ok().and_then(|port| port.parse().ok()).ok_or_else(|| missing(PORT_ENV))?;
    let token = std::env::var(TOKEN_ENV).map_err(|_| missing(TOKEN_ENV))?;
    let writer = Arc::new(Mutex::new(std::io::stdout()));
    run_with(std::io::stdin().lock(), writer, port, &token)
}

/// Result returned to a parked MCP `tools/call` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpToolReply {
    pub content: Vec<Value>,
    pub is_error: bool,
}

impl McpToolReply {
    pub fn text(text: impl Into<String>) -> Self {
        Self { content: vec![json!({ "type": "text", "text": text.into() })], is_error: false }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self { content: vec![json!({ "type": "text", "text": text.into() })], is_error: true }
    }
}

/// An incoming MCP `tools/call` request parked until the turn driver sends its [`McpToolReply`].
pub struct ParkedToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
    pub reply: oneshot::Sender<McpToolReply>,
    pub arrived_at: Instant,
}

impl ParkedToolCall {
    pub fn new(call_id: String, name: String, arguments: Value, reply: oneshot::Sender<McpToolReply>) -> Self {
        Self { call_id, name, arguments, reply, arrived_at: Instant::now() }
    }
}

impl std::fmt::Debug for ParkedToolCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParkedToolCall")
            .field("call_id", &self.call_id)
            .field("name", &self.name)
            .field("arguments", &self.arguments)
            .field("arrived_at", &self.arrived_at)
            .finish_non_exhaustive()
    }
}

/// Loopback HTTP MCP server that parks incoming `tools/call` requests concurrently over
/// independent HTTP connections without head-of-line blocking.
pub struct McpBridgeServer {
    port: u16,
    token: String,
    tools: Arc<RwLock<Vec<ToolDefinition>>>,
    calls_rx: Mutex<Option<mpsc::UnboundedReceiver<ParkedToolCall>>>,
    stop: CancellationToken,
    accept_task: JoinHandle<()>,
}

impl Drop for McpBridgeServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ServerState {
    token: String,
    tools: Arc<RwLock<Vec<ToolDefinition>>>,
    calls_tx: mpsc::UnboundedSender<ParkedToolCall>,
    stop: CancellationToken,
}

type HttpReply = Response<Full<Bytes>>;

fn empty_response(status: StatusCode) -> HttpReply {
    let mut response = Response::new(Full::new(Bytes::new()));
    *response.status_mut() = status;
    response
}

async fn drain_and_reject(mut body: Body, status: StatusCode) -> HttpReply {
    while let Some(Ok(_)) = body.frame().await {}
    empty_response(status)
}

fn json_response(payload: Value) -> HttpReply {
    let mut response = Response::new(Full::new(Bytes::from(payload.to_string())));
    response.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("application/json"));
    response
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn random_token_hex() -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn build_mcp_tools(definitions: &[ToolDefinition]) -> Vec<Value> {
    let mut listed = Vec::with_capacity(definitions.len());
    for tool in definitions {
        match wire_input_schema(&tool.input_schema, Rule::Gemini) {
            Ok(schema) => {
                listed.push(json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": schema,
                }));
            }
            Err(problem) => {
                tracing::warn!(
                    tool = %tool.name,
                    pointer = %problem.pointer,
                    reason = %problem.reason,
                    "excluding tool with invalid Gemini schema from Antigravity CLI MCP bridge"
                );
            }
        }
    }
    listed
}

impl McpBridgeServer {
    /// Starts the loopback MCP server on an ephemeral `127.0.0.1:0` port with an empty tool list.
    pub async fn start() -> std::io::Result<Self> {
        Self::start_with_tools(Vec::new()).await
    }

    /// Starts the loopback MCP server on an ephemeral `127.0.0.1:0` port with `tools`.
    pub async fn start_with_tools(tools: Vec<ToolDefinition>) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let token = random_token_hex();
        let tools = Arc::new(RwLock::new(tools));
        let (calls_tx, calls_rx) = mpsc::unbounded_channel();
        let stop = CancellationToken::new();

        let state = Arc::new(ServerState { token: token.clone(), tools: tools.clone(), calls_tx, stop: stop.clone() });

        let accept_stop = stop.clone();
        let accept_task = tokio::spawn(async move {
            loop {
                let stream = tokio::select! {
                    biased;
                    () = accept_stop.cancelled() => return,
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => stream,
                        Err(_) => continue,
                    },
                };
                let conn_state = state.clone();
                let conn_stop = accept_stop.clone();
                drop(tokio::spawn(async move {
                    let service = service_fn(move |request| {
                        let req_state = conn_state.clone();
                        async move { Ok::<_, Infallible>(req_state.handle_http(request).await) }
                    });
                    let conn = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), service);
                    tokio::select! {
                        biased;
                        () = conn_stop.cancelled() => {}
                        _ = conn => {}
                    }
                }));
            }
        });

        Ok(Self { port, token, tools, calls_rx: Mutex::new(Some(calls_rx)), stop, accept_task })
    }

    /// Loopback TCP port bound by this server.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Bearer token required in the `Authorization` header for every request.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Replaces the tool surface exposed by `tools/list`.
    pub fn set_tools(&self, tools: Vec<ToolDefinition>) {
        let mut guard = self.tools.write().unwrap_or_else(PoisonError::into_inner);
        *guard = tools;
    }

    /// Takes ownership of the receiver yielding parked `tools/call` requests (returns `Some` once).
    pub fn take_calls_rx(&self) -> Option<mpsc::UnboundedReceiver<ParkedToolCall>> {
        self.calls_rx.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Produces the ACP `session/new` `mcpServers` entry that launches `exe acp-mcp-bridge`.
    pub fn mcp_server_entry(&self, exe: &Path) -> Value {
        json!({
            "name": SERVER_NAME,
            "command": exe.to_string_lossy(),
            "args": [SUBCOMMAND],
            "env": [
                { "name": PORT_ENV, "value": self.port.to_string() },
                { "name": TOKEN_ENV, "value": self.token },
            ],
        })
    }

    /// Cancels active connections and aborts the TCP accept loop.
    pub fn shutdown(&self) {
        self.stop.cancel();
        self.accept_task.abort();
    }
}

impl ServerState {
    async fn handle_http(self: &Arc<Self>, request: Request<Body>) -> HttpReply {
        let authorized = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .is_some_and(|presented| constant_time_eq(presented.as_bytes(), self.token.as_bytes()));

        // Reject browser-originated requests to the loopback listener alongside bad tokens.
        let refusal = if !authorized || request.headers().contains_key(header::ORIGIN) {
            Some(StatusCode::UNAUTHORIZED)
        } else if request.uri().path() != "/mcp" {
            Some(StatusCode::NOT_FOUND)
        } else if request.method() != Method::POST {
            Some(StatusCode::METHOD_NOT_ALLOWED)
        } else {
            None
        };
        if let Some(status) = refusal {
            return drain_and_reject(request.into_body(), status).await;
        }

        let Ok(collected) = request.into_body().collect().await else {
            return empty_response(StatusCode::BAD_REQUEST);
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&collected.to_bytes()) else {
            return json_response(json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": "Invalid JSON" },
            }));
        };

        match payload {
            Value::Array(batch) => {
                let mut tasks = tokio::task::JoinSet::new();
                for (index, item) in batch.into_iter().enumerate() {
                    let state = self.clone();
                    tasks.spawn(async move { (index, state.handle_rpc(&item).await) });
                }
                let mut replies = Vec::new();
                while let Some(joined) = tasks.join_next().await {
                    if let Ok((index, Some(reply))) = joined {
                        replies.push((index, reply));
                    }
                }
                replies.sort_by_key(|(index, _)| *index);
                if replies.is_empty() {
                    empty_response(StatusCode::ACCEPTED)
                } else {
                    json_response(Value::Array(replies.into_iter().map(|(_, reply)| reply).collect()))
                }
            }
            single => match self.handle_rpc(&single).await {
                Some(reply) => json_response(reply),
                None => empty_response(StatusCode::ACCEPTED),
            },
        }
    }

    async fn handle_rpc(&self, message: &Value) -> Option<Value> {
        let id = message.get("id").filter(|id| !id.is_null())?.clone();
        let method = message.get("method").and_then(Value::as_str)?;
        let params = message.get("params").unwrap_or(&Value::Null);

        let result = match method {
            "initialize" => json!({
                "protocolVersion": PROTOCOL_VERSION,
                "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
                "capabilities": { "tools": { "listChanged": true } },
            }),
            "ping" => json!({}),
            "tools/list" => {
                let tools = {
                    let guard = self.tools.read().unwrap_or_else(PoisonError::into_inner);
                    build_mcp_tools(&guard)
                };
                json!({ "tools": tools })
            }
            "tools/call" => {
                let raw_name = params.get("name").and_then(Value::as_str).unwrap_or_default();
                let prefix = format!("mcp_{SERVER_NAME}_");
                let name = raw_name.strip_prefix(&prefix).unwrap_or(raw_name).to_owned();
                let arguments = params.get("arguments").cloned().filter(|v| !v.is_null()).unwrap_or_else(|| json!({}));
                let call_id = format!("mcp-call-{}", NEXT_CALL_ID.fetch_add(1, Ordering::Relaxed) + 1);
                let (reply_tx, reply_rx) = oneshot::channel::<McpToolReply>();
                let parked = ParkedToolCall::new(call_id, name, arguments, reply_tx);

                if self.calls_tx.send(parked).is_err() {
                    json!({
                        "content": [{ "type": "text", "text": "Tool call cancelled" }],
                        "isError": true,
                    })
                } else {
                    let reply = tokio::select! {
                        biased;
                        () = self.stop.cancelled() => None,
                        res = reply_rx => res.ok(),
                    };
                    match reply {
                        Some(reply) => json!({
                            "content": reply.content,
                            "isError": reply.is_error,
                        }),
                        None => json!({
                            "content": [{ "type": "text", "text": "Tool call cancelled" }],
                            "isError": true,
                        }),
                    }
                }
            }
            other => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("Method not found: {other}") },
                }));
            }
        };

        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stdout pipe closed"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn sample_tool(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.to_owned(),
            description: format!("Tool {name}"),
            input_schema: json!({
                "type": "object",
                "properties": { "q": { "type": "string" } },
                "required": ["q"]
            }),
            defer_loading: false,
            freeform: None,
        }
    }

    async fn rpc_post(client: &reqwest::Client, port: u16, token: &str, body: Value) -> reqwest::Response {
        client
            .post(format!("http://127.0.0.1:{port}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .expect("http post")
    }

    fn test_http_client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().expect("test http client")
    }

    #[tokio::test]
    async fn initialize_ping_notifications_and_tools_list() {
        let server = McpBridgeServer::start().await.expect("start server");
        let client = test_http_client();

        // Check mcp_server_entry structure.
        let entry = server.mcp_server_entry(Path::new("/usr/local/bin/mixdog"));
        assert_eq!(entry["name"], SERVER_NAME);
        assert_eq!(entry["args"], json!([SUBCOMMAND]));
        assert_eq!(entry["env"][0]["name"], PORT_ENV);
        assert_eq!(entry["env"][0]["value"], server.port().to_string());
        assert_eq!(entry["env"][1]["name"], TOKEN_ENV);
        assert_eq!(entry["env"][1]["value"], server.token());

        // initialize
        let init_resp = rpc_post(&client, server.port(), server.token(), json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} })).await;
        assert_eq!(init_resp.status(), 200);
        let init_json: Value = serde_json::from_str(&init_resp.text().await.unwrap()).unwrap();
        assert_eq!(init_json["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(init_json["result"]["serverInfo"]["name"], "mixdog");
        assert_eq!(init_json["result"]["capabilities"]["tools"]["listChanged"], true);

        // notification -> 202 Accepted
        let notif_resp = rpc_post(&client, server.port(), server.token(), json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
        assert_eq!(notif_resp.status(), 202);

        // ping
        let ping_resp = rpc_post(&client, server.port(), server.token(), json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" })).await;
        assert_eq!(ping_resp.status(), 200);
        let ping_json: Value = serde_json::from_str(&ping_resp.text().await.unwrap()).unwrap();
        assert_eq!(ping_json["result"], json!({}));

        // tools/list updates dynamically via set_tools
        server.set_tools(vec![sample_tool("read"), sample_tool("grep")]);
        let list_resp = rpc_post(&client, server.port(), server.token(), json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" })).await;
        assert_eq!(list_resp.status(), 200);
        let list_json: Value = serde_json::from_str(&list_resp.text().await.unwrap()).unwrap();
        let tools = list_json["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "read");
        assert_eq!(tools[1]["name"], "grep");
        assert_eq!(tools[0]["inputSchema"]["type"], "object");

        server.shutdown();
    }

    #[tokio::test]
    async fn parallel_tool_calls_park_concurrently_and_complete_out_of_order() {
        let server = McpBridgeServer::start().await.expect("start server");
        let mut calls_rx = server.take_calls_rx().expect("calls_rx");
        assert!(server.take_calls_rx().is_none(), "calls_rx is taken once");

        let client = test_http_client();
        let port = server.port();
        let token = server.token().to_owned();

        // Launch 3 concurrent tools/call HTTP requests.
        let mut handles = Vec::new();
        for idx in 1..=3u64 {
            let c = client.clone();
            let tok = token.clone();
            handles.push(tokio::spawn(async move {
                let resp = rpc_post(
                    &c,
                    port,
                    &tok,
                    json!({
                        "jsonrpc": "2.0",
                        "id": idx,
                        "method": "tools/call",
                        "params": { "name": format!("tool_{idx}"), "arguments": { "idx": idx } }
                    }),
                )
                .await;
                assert_eq!(resp.status(), 200);
                serde_json::from_str::<Value>(&resp.text().await.unwrap()).unwrap()
            }));
        }

        // All 3 must arrive and park BEFORE any reply is sent (zero head-of-line blocking).
        let mut parked = Vec::new();
        for _ in 0..3 {
            let call =
                mixdog_rt::time::timeout(std::time::Duration::from_secs(5), calls_rx.recv()).await.expect("call parked without timeout").expect("call present");
            parked.push(call);
        }
        assert_eq!(parked.len(), 3);

        // Complete in reverse arrival order.
        for call in parked.into_iter().rev() {
            let idx = call.arguments["idx"].as_u64().unwrap();
            let _ = call.reply.send(McpToolReply::text(format!("done-{idx}")));
        }

        for (i, handle) in handles.into_iter().enumerate() {
            let idx = (i + 1) as u64;
            let body = handle.await.expect("task joined");
            assert_eq!(body["id"], idx);
            assert_eq!(body["result"]["isError"], false);
            assert_eq!(body["result"]["content"][0]["text"], format!("done-{idx}"));
        }

        server.shutdown();
    }

    #[tokio::test]
    async fn unauthorized_requests_are_rejected_with_401() {
        let server = McpBridgeServer::start().await.expect("start server");
        let client = test_http_client();
        let url = format!("http://127.0.0.1:{}/mcp", server.port());

        // Missing Authorization header.
        let missing = client.post(&url).body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).send().await.unwrap();
        assert_eq!(missing.status(), 401);

        // Wrong Bearer token.
        let wrong = rpc_post(&client, server.port(), "wrong-token", json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await;
        assert_eq!(wrong.status(), 401);

        // Browser Origin header rejected even with valid token.
        let with_origin = client
            .post(&url)
            .header("Authorization", format!("Bearer {}", server.token()))
            .header("Origin", "https://evil.example")
            .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(with_origin.status(), 401);

        server.shutdown();
    }

    #[tokio::test]
    async fn dropped_reply_sender_returns_cancelled_tool_error() {
        let server = McpBridgeServer::start().await.expect("start server");
        let mut calls_rx = server.take_calls_rx().expect("calls_rx");
        let client = test_http_client();
        let port = server.port();
        let token = server.token().to_owned();

        let req_task = tokio::spawn(async move {
            let resp = rpc_post(
                &client,
                port,
                &token,
                json!({
                    "jsonrpc": "2.0",
                    "id": 99,
                    "method": "tools/call",
                    "params": { "name": "read", "arguments": {} }
                }),
            )
            .await;
            assert_eq!(resp.status(), 200);
            serde_json::from_str::<Value>(&resp.text().await.unwrap()).unwrap()
        });

        let parked = calls_rx.recv().await.expect("parked call");
        assert_eq!(parked.name, "read");
        // Drop the reply sender without answering.
        drop(parked.reply);

        let body = req_task.await.expect("request completed");
        assert_eq!(body["id"], 99);
        assert_eq!(body["result"]["isError"], true);
        assert_eq!(body["result"]["content"][0]["text"], "Tool call cancelled");

        server.shutdown();
    }

    #[tokio::test]
    async fn parked_tool_call_records_arrival_time_when_received() {
        let server = McpBridgeServer::start().await.expect("start server");
        let mut calls_rx = server.take_calls_rx().expect("calls_rx");
        let client = test_http_client();
        let port = server.port();
        let token = server.token().to_owned();

        let before_send = Instant::now();
        let req_task = tokio::spawn(async move {
            let resp = rpc_post(
                &client,
                port,
                &token,
                json!({
                    "jsonrpc": "2.0",
                    "id": 7,
                    "method": "tools/call",
                    "params": { "name": "read", "arguments": { "q": "a" } }
                }),
            )
            .await;
            assert_eq!(resp.status(), 200);
            serde_json::from_str::<Value>(&resp.text().await.unwrap()).unwrap()
        });

        let wait_deadline = Instant::now() + std::time::Duration::from_secs(5);
        while calls_rx.is_empty() {
            assert!(Instant::now() < wait_deadline, "tools/call did not enqueue within timeout");
            mixdog_rt::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        let after_enqueued = Instant::now();

        mixdog_rt::time::sleep(std::time::Duration::from_millis(25)).await;
        let before_recv = Instant::now();

        let parked = calls_rx.recv().await.expect("parked call");
        assert!(parked.arrived_at >= before_send, "arrived_at must not precede request send");
        assert!(parked.arrived_at <= after_enqueued, "arrived_at must be stamped on HTTP arrival, not on recv()");
        assert!(parked.arrived_at < before_recv, "arrived_at must reflect queue wait before recv()");

        let _ = parked.reply.send(McpToolReply::text("ok"));
        let body = req_task.await.expect("request completed");
        assert_eq!(body["result"]["isError"], false);

        server.shutdown();
    }

    #[test]
    fn stdio_bridge_propagates_broken_pipe_write_error() {
        let err = write_answer(&mut FailingWriter, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).expect_err("write failure must surface");
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);

        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("ephemeral port");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let input = std::io::Cursor::new(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{}}\n".to_vec());
        let err = run_with(input, Arc::new(Mutex::new(FailingWriter)), port, "tok").expect_err("bridge must return stdout write error");
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    }
}
