//! Zero-`nc` stdio MCP bridge helper and loopback HTTP MCP server with
//! concurrent parallel tool-call parking for the native Antigravity CLI provider.

use std::collections::HashSet;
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
    pub conversation_id: Option<String>,
    pub reply: oneshot::Sender<McpToolReply>,
    pub arrived_at: Instant,
}

impl ParkedToolCall {
    pub fn new(call_id: String, name: String, arguments: Value, reply: oneshot::Sender<McpToolReply>) -> Self {
        Self { call_id, name, arguments, conversation_id: None, reply, arrived_at: Instant::now() }
    }

    pub fn with_conversation_id(mut self, conversation_id: Option<String>) -> Self {
        self.conversation_id = conversation_id;
        self
    }
}

impl std::fmt::Debug for ParkedToolCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParkedToolCall")
            .field("call_id", &self.call_id)
            .field("name", &self.name)
            .field("arguments", &self.arguments)
            .field("conversation_id", &self.conversation_id)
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum RpcRequestId {
    Str(String),
    Int(i64),
    Uint(u64),
    Raw(String),
}

impl RpcRequestId {
    fn from_value(id: &Value) -> Option<Self> {
        match id {
            Value::String(s) => Some(Self::Str(s.clone())),
            Value::Number(n) => {
                if let Some(u) = n.as_u64() {
                    Some(Self::Uint(u))
                } else if let Some(i) = n.as_i64() {
                    Some(Self::Int(i))
                } else {
                    Some(Self::Raw(n.to_string()))
                }
            }
            _ => None,
        }
    }
}

struct InFlightIdGuard<'a> {
    set: &'a Mutex<HashSet<RpcRequestId>>,
    key: RpcRequestId,
}

impl Drop for InFlightIdGuard<'_> {
    fn drop(&mut self) {
        self.set.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.key);
    }
}

struct ServerState {
    token: String,
    tools: Arc<RwLock<Vec<ToolDefinition>>>,
    calls_tx: mpsc::UnboundedSender<ParkedToolCall>,
    in_flight_ids: Mutex<HashSet<RpcRequestId>>,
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

pub(super) fn advertised_tool_schema(definitions: &[ToolDefinition], name: &str) -> Option<Value> {
    definitions.iter().find(|tool| tool.name == name).and_then(|tool| wire_input_schema(&tool.input_schema, Rule::Gemini).ok())
}

fn is_advertised_tool(definitions: &[ToolDefinition], name: &str) -> bool {
    advertised_tool_schema(definitions, name).is_some()
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message.into() },
    })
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

        let state =
            Arc::new(ServerState { token: token.clone(), tools: tools.clone(), calls_tx, in_flight_ids: Mutex::new(HashSet::new()), stop: stop.clone() });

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
                let prefix = format!("mcp_{SERVER_NAME}_");
                let name = params.get("name").and_then(Value::as_str).map(|raw| raw.strip_prefix(&prefix).unwrap_or(raw)).filter(|n| !n.is_empty());
                let Some(name) = name else {
                    return Some(rpc_error(id, -32602, "Unknown tool"));
                };
                let allowed = {
                    let guard = self.tools.read().unwrap_or_else(PoisonError::into_inner);
                    is_advertised_tool(&guard, name)
                };
                if !allowed {
                    let shown: String = name.chars().take(128).collect();
                    return Some(rpc_error(id, -32602, format!("Unknown tool: {shown}")));
                }
                let arguments = match params.get("arguments") {
                    None | Some(Value::Null) => json!({}),
                    Some(obj @ Value::Object(_)) => obj.clone(),
                    Some(_) => return Some(rpc_error(id, -32602, "Invalid arguments: expected object")),
                };
                let conversation_id = match params.get("_meta").and_then(Value::as_object).and_then(|meta| meta.get("antigravity.google/conversation_id")) {
                    None => None,
                    Some(Value::String(cid)) => Some(cid.clone()),
                    Some(_) => return Some(rpc_error(id, -32602, "Invalid conversation id")),
                };
                let Some(req_id_key) = RpcRequestId::from_value(&id) else {
                    return Some(rpc_error(id, -32600, "Invalid request id"));
                };
                if !self.in_flight_ids.lock().unwrap_or_else(PoisonError::into_inner).insert(req_id_key.clone()) {
                    return Some(rpc_error(id, -32600, "Duplicate request id"));
                }
                let _in_flight_guard = InFlightIdGuard { set: &self.in_flight_ids, key: req_id_key };
                let call_id = format!("mcp-call-{}", NEXT_CALL_ID.fetch_add(1, Ordering::Relaxed) + 1);
                let (reply_tx, reply_rx) = oneshot::channel::<McpToolReply>();
                let parked = ParkedToolCall::new(call_id, name.to_owned(), arguments, reply_tx).with_conversation_id(conversation_id);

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
                return Some(rpc_error(id, -32601, format!("Method not found: {other}")));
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
        let server = McpBridgeServer::start_with_tools((1..=3).map(|idx| sample_tool(&format!("tool_{idx}"))).collect()).await.expect("start server");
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
        let server = McpBridgeServer::start_with_tools(vec![sample_tool("read")]).await.expect("start server");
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
        let server = McpBridgeServer::start_with_tools(vec![sample_tool("read")]).await.expect("start server");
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

    #[tokio::test]
    async fn tools_call_rejects_unlisted_tools_invalid_arguments_and_invalid_conversation_id() {
        let ping_tool = ToolDefinition {
            name: "ping_tool".to_owned(),
            description: "No-arg tool".to_owned(),
            input_schema: json!({ "type": "object", "properties": {} }),
            defer_loading: false,
            freeform: None,
        };
        let excluded_tool = ToolDefinition {
            name: "broken_schema".to_owned(),
            description: "Excluded from Gemini tools/list".to_owned(),
            input_schema: json!({ "type": "not-a-json-schema-type" }),
            defer_loading: false,
            freeform: None,
        };
        let server = McpBridgeServer::start_with_tools(vec![sample_tool("read"), ping_tool, excluded_tool]).await.expect("start server");
        let mut calls_rx = server.take_calls_rx().expect("calls_rx");
        let empty_server = McpBridgeServer::start_with_tools(Vec::new()).await.expect("start empty server");
        let mut empty_rx = empty_server.take_calls_rx().expect("empty calls_rx");

        let client = test_http_client();
        let list_resp = rpc_post(&client, server.port(), server.token(), json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).await;
        let list_json: Value = serde_json::from_str(&list_resp.text().await.unwrap()).unwrap();
        let listed_names: Vec<&str> =
            list_json["result"]["tools"].as_array().expect("tools array").iter().filter_map(|t| t.get("name").and_then(Value::as_str)).collect();
        assert_eq!(listed_names, vec!["read", "ping_tool"]);

        async fn assert_rejected(
            client: &reqwest::Client,
            port: u16,
            token: &str,
            rx: &mut mpsc::UnboundedReceiver<ParkedToolCall>,
            payload: Value,
            label: &str,
        ) {
            mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::select! {
                    resp = rpc_post(client, port, token, payload) => {
                        assert_eq!(resp.status(), 200, "{label}: expected HTTP 200");
                        let body: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
                        assert_eq!(body["error"]["code"], -32602, "{label}: expected JSON-RPC -32602, got {body}");
                    }
                    parked = rx.recv() => {
                        if let Some(call) = parked {
                            let _ = call.reply.send(McpToolReply::error("unexpectedly parked"));
                        }
                        panic!("{label}: rejected tools/call must not park");
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{label}: timed out waiting for rejection"));
            assert!(rx.try_recv().is_err(), "{label}: rejected call must not enqueue");
        }

        assert_rejected(
            &client,
            server.port(),
            server.token(),
            &mut calls_rx,
            json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": { "name": "evil", "arguments": {} } }),
            "unlisted tool",
        )
        .await;
        assert_rejected(
            &client,
            server.port(),
            server.token(),
            &mut calls_rx,
            json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": "", "arguments": {} } }),
            "empty tool name",
        )
        .await;
        assert_rejected(
            &client,
            server.port(),
            server.token(),
            &mut calls_rx,
            json!({ "jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": { "name": "broken_schema", "arguments": {} } }),
            "schema-excluded tool",
        )
        .await;
        assert_rejected(
            &client,
            empty_server.port(),
            empty_server.token(),
            &mut empty_rx,
            json!({ "jsonrpc": "2.0", "id": 13, "method": "tools/call", "params": { "name": "read", "arguments": { "q": "a" } } }),
            "empty tool allowlist",
        )
        .await;
        assert_rejected(
            &client,
            server.port(),
            server.token(),
            &mut calls_rx,
            json!({ "jsonrpc": "2.0", "id": 14, "method": "tools/call", "params": { "name": "read", "arguments": ["not-an-object"] } }),
            "array arguments",
        )
        .await;
        assert_rejected(
            &client,
            server.port(),
            server.token(),
            &mut calls_rx,
            json!({ "jsonrpc": "2.0", "id": 15, "method": "tools/call", "params": { "name": "read", "arguments": "not-an-object" } }),
            "string arguments",
        )
        .await;
        assert_rejected(
            &client,
            server.port(),
            server.token(),
            &mut calls_rx,
            json!({
                "jsonrpc": "2.0",
                "id": 16,
                "method": "tools/call",
                "params": {
                    "name": "read",
                    "arguments": { "q": "ok" },
                    "_meta": { "antigravity.google/conversation_id": 123 }
                }
            }),
            "non-string conversation_id",
        )
        .await;

        // Valid call without _meta (omitted conversation_id) must still park and complete.
        let c1 = client.clone();
        let port = server.port();
        let tok = server.token().to_owned();
        let plain_req = tokio::spawn(async move {
            let resp = rpc_post(
                &c1,
                port,
                &tok,
                json!({ "jsonrpc": "2.0", "id": 20, "method": "tools/call", "params": { "name": "read", "arguments": { "q": "ok" } } }),
            )
            .await;
            assert_eq!(resp.status(), 200);
            serde_json::from_str::<Value>(&resp.text().await.unwrap()).unwrap()
        });
        let parked_plain = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), calls_rx.recv()).await.expect("plain call parked").expect("plain call");
        assert_eq!(parked_plain.name, "read");
        assert_eq!(parked_plain.arguments, json!({ "q": "ok" }));
        let _ = parked_plain.reply.send(McpToolReply::text("ok-plain"));
        let plain_body = plain_req.await.expect("plain task");
        assert_eq!(plain_body["result"]["isError"], false);
        assert_eq!(plain_body["result"]["content"][0]["text"], "ok-plain");

        // Prefixed tool name with null arguments and valid string conversation_id must still park and normalize args to {}.
        let c2 = client.clone();
        let tok2 = server.token().to_owned();
        let prefixed_req = tokio::spawn(async move {
            let resp = rpc_post(
                &c2,
                port,
                &tok2,
                json!({
                    "jsonrpc": "2.0",
                    "id": 21,
                    "method": "tools/call",
                    "params": {
                        "name": "mcp_mixdog_ping_tool",
                        "arguments": null,
                        "_meta": { "antigravity.google/conversation_id": "conv-1" }
                    }
                }),
            )
            .await;
            assert_eq!(resp.status(), 200);
            serde_json::from_str::<Value>(&resp.text().await.unwrap()).unwrap()
        });
        let parked_prefixed =
            mixdog_rt::time::timeout(std::time::Duration::from_secs(5), calls_rx.recv()).await.expect("prefixed call parked").expect("prefixed call");
        assert_eq!(parked_prefixed.name, "ping_tool");
        assert_eq!(parked_prefixed.arguments, json!({}));
        let _ = parked_prefixed.reply.send(McpToolReply::text("ok-prefixed"));
        let prefixed_body = prefixed_req.await.expect("prefixed task");
        assert_eq!(prefixed_body["result"]["isError"], false);
        assert_eq!(prefixed_body["result"]["content"][0]["text"], "ok-prefixed");

        empty_server.shutdown();
        server.shutdown();
    }

    #[tokio::test]
    async fn tools_call_rejects_duplicate_in_flight_request_id_and_allows_reuse_after_completion() {
        let server = McpBridgeServer::start_with_tools(vec![sample_tool("read")]).await.expect("start server");
        let mut calls_rx = server.take_calls_rx().expect("calls_rx");
        let client = test_http_client();
        let port = server.port();
        let token = server.token().to_owned();

        let first_req = {
            let client = client.clone();
            let token = token.clone();
            tokio::spawn(async move {
                let resp = rpc_post(
                    &client,
                    port,
                    &token,
                    json!({ "jsonrpc": "2.0", "id": 42, "method": "tools/call", "params": { "name": "read", "arguments": { "q": "first" } } }),
                )
                .await;
                assert_eq!(resp.status(), 200);
                serde_json::from_str::<Value>(&resp.text().await.unwrap()).unwrap()
            })
        };

        let first_call = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), calls_rx.recv()).await.expect("first call parked").expect("first call");
        assert_eq!(first_call.arguments, json!({ "q": "first" }));

        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::select! {
                resp = rpc_post(
                    &client,
                    port,
                    &token,
                    json!({ "jsonrpc": "2.0", "id": 42, "method": "tools/call", "params": { "name": "read", "arguments": { "q": "dup" } } }),
                ) => {
                    assert_eq!(resp.status(), 200);
                    let body: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
                    assert_eq!(body["id"], 42);
                    assert_eq!(body["error"]["code"], -32600, "duplicate in-flight id must return -32600, got {body}");
                }
                parked = calls_rx.recv() => {
                    if let Some(call) = parked {
                        let _ = call.reply.send(McpToolReply::error("unexpected duplicate"));
                    }
                    panic!("duplicate in-flight request id must not park a second call");
                }
            }
        })
        .await
        .expect("duplicate rejection timed out");
        assert!(calls_rx.try_recv().is_err(), "duplicate in-flight id must not enqueue");

        let _ = first_call.reply.send(McpToolReply::text("first-ok"));
        let first_body = first_req.await.expect("first request");
        assert_eq!(first_body["result"]["isError"], false);
        assert_eq!(first_body["result"]["content"][0]["text"], "first-ok");

        // Reusing request id 42 after completion must succeed.
        let reused_req = {
            let client = client.clone();
            let token = token.clone();
            tokio::spawn(async move {
                let resp = rpc_post(
                    &client,
                    port,
                    &token,
                    json!({ "jsonrpc": "2.0", "id": 42, "method": "tools/call", "params": { "name": "read", "arguments": { "q": "reused" } } }),
                )
                .await;
                assert_eq!(resp.status(), 200);
                serde_json::from_str::<Value>(&resp.text().await.unwrap()).unwrap()
            })
        };
        let reused_call =
            mixdog_rt::time::timeout(std::time::Duration::from_secs(5), calls_rx.recv()).await.expect("reused id call parked").expect("reused call");
        let _ = reused_call.reply.send(McpToolReply::text("reused-ok"));
        let reused_body = reused_req.await.expect("reused request");
        assert_eq!(reused_body["result"]["isError"], false);
        assert_eq!(reused_body["result"]["content"][0]["text"], "reused-ok");

        server.shutdown();
    }
}
